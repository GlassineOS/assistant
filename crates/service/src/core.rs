// SPDX-License-Identifier: GPL-2.0-or-later
//! The core: one thread that owns every piece of state (connections, requests,
//! conversations, the engine) and decides, one engine step at a time, whose request runs
//! next (FR-019). Reader threads and the engine's reader thread feed it through one channel;
//! each client has a writer queue of its own so a client that stops reading cannot stall the
//! others.
//!
//! The engine contract (docs/engine.md) is lock-step: one message out, one reply in. A
//! request's work is cut into steps, so the front can interleave requests, pause background
//! work behind foreground work, and stop a request within one step.

use crate::config::Config;
use crate::engine::{EngineLine, EngineProc};
use crate::ident;
use crate::install::Installer;
use crate::mem;
use crate::perms::{Perms, State};
use crate::proto::{response, ConnTx, Fail, Reply, BACKLOG, VERSION};
use crate::tools::{self, Outcome, Provider};
use crate::usage::Usage;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const CAPABILITIES: [&str; 5] = ["answer", "transform", "transcribe", "speak", "describe"];

/// What the connection threads and the engine's reader send to the core.
pub enum Msg {
    /// a client is connected: who it is (resolved once, at accept)
    Open {
        conn: u64,
        app: String,
        sandboxed: bool,
        tx: ConnTx,
    },
    /// a request line; `front` is the caller's cgroup rule read for this request (FR-003)
    Request {
        conn: u64,
        front: bool,
        bytes: usize,
        msg: Value,
    },
    /// a line that could not be read as a request
    Bad {
        conn: u64,
        id: Value,
        fail: Fail,
    },
    Close(u64),
    Engine(u64, EngineLine),
    /// a tool's program ended: the request, which of its runs, what it came to
    Tool(String, u64, Outcome),
    /// the installed model changed (installed, removed, or an installation ended): what was
    /// learned from the old one is stale (FR-033)
    ModelChanged,
    Shutdown,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Prio {
    Foreground = 0,
    Background = 1,
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum RState {
    /// accepted, not yet started in the engine
    Queued,
    /// `begin` sent
    Beginning,
    Begun,
    /// the model called a tool: its program runs, or the person is asked; the engine has let go
    Tool,
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum CallState {
    Preparing,
    /// the person is asked
    Asking,
    Running,
}

/// The tool call a request waits for (spec 003).
struct Call {
    id: String,
    provider: usize,
    tool: String,
    args: Value,
    summary: String,
    state: CallState,
    /// tells the answer of this run from one that is no longer waited for
    run: u64,
    since: Instant,
}

struct Conn {
    app: String,
    sandboxed: bool,
    tx: ConnTx,
    requests: HashSet<String>,
    convs: HashSet<String>,
}

struct Req {
    conn: u64,
    app: String,
    capability: String,
    private: bool,
    prio: Prio,
    conv: Option<String>,
    input: Value,
    options: Value,
    bounds: Bounds,
    stream: bool,
    last_input: bool,
    queued_input: usize,
    state: RState,
    started_unix: u64,
    compute: Duration,
    chars_out: usize,
    audio_secs: f64,
    index: u64,
    starved: bool,
    /// the app has been told the model is loading
    loading_told: bool,
    /// set when the request is being ended (stop, bound, disconnect): why
    ending: Option<&'static str>,
    seq: u64,
    last_step: u64,
    /// the providers the request may use
    tools: Vec<Provider>,
    /// what the person said, for the providers (FR-007)
    said: String,
    calls: u32,
    call: Option<Call>,
    /// the engine's conversation for a request with tools that belongs to none of the app's
    own_conv: Option<String>,
}

#[derive(Clone, Default)]
struct Bounds {
    max_chars: Option<usize>,
    max_seconds: Option<f64>,
    languages: Vec<String>,
    style: Option<String>,
}

struct Conv {
    app: String,
    conn: u64,
    instruction: Option<String>,
    /// the engine has been told of it
    touched: bool,
    busy: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Hello,
    Unloaded,
    Loading,
    Ready,
}

enum Kind {
    Hello,
    Load,
    Begin(String),
    Input(String),
    Step(String),
    Stop(String),
    Drop,
}

struct Inflight {
    id: u64,
    kind: Kind,
    sent: Instant,
    deadline: Instant,
}

enum Op {
    Stop(String),
    Input { req: String, audio: String, last: bool },
    Drop(String),
}

struct Eng {
    proc: EngineProc,
    gen: u64,
    phase: Phase,
    inflight: Option<Inflight>,
    held: HashSet<String>,
    max_parallel: usize,
    max_step: Duration,
}

pub struct Core {
    cfg: Config,
    perms: Perms,
    usage: Usage,
    installer: Installer,
    rx: Receiver<Msg>,
    tx: Sender<Msg>,
    conns: HashMap<u64, Conn>,
    reqs: HashMap<String, Req>,
    convs: HashMap<String, Conv>,
    next_id: u64,
    next_msg: u64,
    engine: Option<Eng>,
    /// the engine's own `hello` answer, kept after it leaves
    hello: Option<Value>,
    hello_waiters: Vec<(u64, Value)>,
    ops: VecDeque<Op>,
    asked: HashSet<(String, String)>,
    starts: u64,
    loads: u64,
    /// the service had a client, a request or an engine to look after
    last_activity: Instant,
    /// the model was last used (a request, a conversation, hello): the idle time counts from here
    last_use: Instant,
    last_poll: Instant,
    sched: u64,
    last_app: [Option<String>; 2],
    backpressured: bool,
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// What a client is told about an engine error: fixed words, never the engine's own (they
/// could name the model, FR-011).
fn engine_fail(code: &str) -> Fail {
    match code {
        "bad-request" => Fail::bad("the request is not one the engine can take"),
        "unsupported" => Fail::new("unsupported", "the installed model doesn't offer this"),
        "no-model" => Fail::new("no-model", "no usable model is installed"),
        "out-of-memory" => Fail::new("not-enough-memory", "the assistant ran out of memory"),
        "busy" => Fail::new("busy", "the engine is busy"),
        _ => Fail::new("failed", "the engine failed"),
    }
}

impl Core {
    pub fn new(cfg: Config, rx: Receiver<Msg>, tx: Sender<Msg>) -> Core {
        let perms = Perms::new(cfg.permissions_file.clone(), cfg.system_apps_file.clone());
        let usage = Usage::new(cfg.usage_file.clone());
        let installer = Installer::new(&cfg, tx.clone());
        let now = Instant::now();
        Core {
            cfg,
            perms,
            usage,
            installer,
            rx,
            tx,
            conns: HashMap::new(),
            reqs: HashMap::new(),
            convs: HashMap::new(),
            next_id: 1,
            next_msg: 1,
            engine: None,
            hello: None,
            hello_waiters: Vec::new(),
            ops: VecDeque::new(),
            asked: HashSet::new(),
            starts: 0,
            loads: 0,
            last_activity: now,
            last_use: now,
            last_poll: now,
            sched: 0,
            last_app: [None, None],
            backpressured: false,
        }
    }

    /// Runs until told to stop, or until nobody has asked for `service_idle` (FR-025).
    pub fn run(mut self) {
        loop {
            let wait = self.next_wait();
            match self.rx.recv_timeout(wait) {
                Ok(Msg::Shutdown) => break,
                Ok(m) => self.handle(m),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.tick();
            if self.conns.is_empty() && self.engine.is_none() && self.last_activity.elapsed() >= self.cfg.service_idle {
                break;
            }
        }
        if let Some(e) = self.engine.take() {
            e.proc.release(Duration::from_secs(2));
        }
    }

    fn next_wait(&self) -> Duration {
        let now = Instant::now();
        let mut wait = Duration::from_secs(3600);
        let mut upto = |d: Duration| {
            if d < wait {
                wait = d;
            }
        };
        if self.backpressured {
            upto(Duration::from_millis(20));
        }
        for q in self.reqs.values() {
            if let Some(c) = q.call.as_ref().filter(|c| c.state == CallState::Asking) {
                upto((c.since + tools::ASK_TIME).saturating_duration_since(now));
            }
        }
        match &self.engine {
            Some(e) => {
                if let Some(f) = &e.inflight {
                    upto(f.deadline.saturating_duration_since(now));
                } else if self.reqs.is_empty() {
                    let idle_end = self.last_use + self.cfg.idle;
                    upto(idle_end.saturating_duration_since(now));
                    upto(self.cfg.poll);
                }
            }
            None => {
                if self.conns.is_empty() {
                    upto((self.last_activity + self.cfg.service_idle).saturating_duration_since(now));
                }
            }
        }
        wait.max(Duration::from_millis(1))
    }

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Open { conn, app, sandboxed, tx } => {
                self.conns.insert(conn, Conn { app, sandboxed, tx, requests: HashSet::new(), convs: HashSet::new() });
            }
            Msg::Request { conn, front, bytes, msg } => self.request(conn, front, bytes, msg),
            Msg::Bad { conn, id, fail } => self.send(conn, &response(&id, &Err(fail))),
            Msg::Close(conn) => self.close(conn),
            Msg::Engine(gen, line) => self.on_engine(gen, line),
            Msg::Tool(r, run, o) => self.tool_ended(&r, run, o),
            Msg::ModelChanged => self.model_changed(),
            Msg::Shutdown => {}
        }
        self.pump();
    }

    fn send(&self, conn: u64, v: &Value) {
        if let Some(c) = self.conns.get(&conn) {
            c.tx.send(v);
        }
    }

    /// A model was installed or removed: the engine that was started for the old state (or for
    /// none) goes, and its `hello` is asked again with the next request (FR-021, FR-033).
    fn model_changed(&mut self) {
        self.last_activity = Instant::now();
        if self.reqs.is_empty() {
            self.release_engine();
            self.hello = None;
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        // an installation going on keeps the service up, with nobody connected (FR-030)
        if self.installer.active() {
            self.last_activity = now;
        }
        // an engine that overran its time is gone (docs/engine.md, Time)
        let overrun = self.engine.as_ref().and_then(|e| e.inflight.as_ref()).is_some_and(|f| now >= f.deadline);
        if overrun {
            self.engine_failed("the engine did not answer in time");
            return;
        }
        // no answer is a no (spec 003 FR-006)
        let late: Vec<String> = self
            .reqs
            .iter()
            .filter(|(_, q)| {
                q.call.as_ref().is_some_and(|c| c.state == CallState::Asking && c.since.elapsed() >= tools::ASK_TIME)
            })
            .map(|(r, _)| r.clone())
            .collect();
        for r in late {
            self.refused(&r);
        }
        // memory: give the model back when nothing is computing (FR-021)
        let idle = self.reqs.is_empty() && self.hello_waiters.is_empty() && self.ops.is_empty();
        let free = self.engine.as_ref().is_some_and(|e| e.inflight.is_none());
        if idle && free {
            if now.duration_since(self.last_use) >= self.cfg.idle {
                self.release_engine();
            } else if now.duration_since(self.last_poll) >= self.cfg.poll {
                self.last_poll = now;
                if self.low_on_memory() {
                    self.release_engine();
                }
            }
        }
        self.pump();
    }

    fn low_on_memory(&self) -> bool {
        if let Some(a) = mem::available(&self.cfg.meminfo) {
            if a < self.cfg.low_memory {
                return true;
            }
        }
        matches!(mem::psi(&self.cfg.psi), Some(p) if p > self.cfg.low_memory_psi)
    }

    // ---- requests from clients ------------------------------------------------------

    fn request(&mut self, conn: u64, front: bool, bytes: usize, msg: Value) {
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("").to_string();
        let empty = json!({});
        let params = msg.get("params").unwrap_or(&empty);
        // asking what the service is doing, or the person's settings, is not use of the model
        // and does not keep it in memory (FR-021, FR-025)
        if !matches!(
            method.as_str(),
            "status"
                | "permission.get"
                | "permission.set"
                | "permission.list"
                | "tools.list"
                | "usage.list"
                | "usage.clear"
                | "model.state"
                | "model.catalog"
                | "model.install"
                | "model.cancel"
                | "model.remove"
        ) {
            self.last_activity = Instant::now();
            self.last_use = self.last_activity;
        }
        let r = if !params.is_object() {
            Some(Err(Fail::bad("params: an object")))
        } else {
            self.dispatch(conn, front, bytes, &id, &method, params)
        };
        // `None`: answered later (hello waits for the engine)
        if let Some(r) = r {
            self.send(conn, &response(&id, &r));
        }
    }

    fn dispatch(&mut self, conn: u64, front: bool, bytes: usize, id: &Value, method: &str, p: &Value) -> Option<Reply> {
        let (app, sandboxed) = {
            let c = self.conns.get(&conn)?;
            (c.app.clone(), c.sandboxed)
        };
        let unsandboxed_only = |what: &str| -> Result<(), Fail> {
            if sandboxed {
                Err(Fail::new("not-allowed", format!("only the person's own tools {what}")))
            } else {
                Ok(())
            }
        };
        Some(match method {
            "hello" => {
                if self.hello.is_none() {
                    self.hello_waiters.push((conn, id.clone()));
                    return None;
                }
                Ok(self.hello_result(&app, sandboxed))
            }
            "status" => Ok(self.status()),
            "permission.get" => Ok(self.perms.all_states(&app)),
            "permission.set" => unsandboxed_only("change permissions").and_then(|_| self.permission_set(p)),
            "permission.list" => unsandboxed_only("list permissions").map(|_| json!({"apps": self.perms.list()})),
            "usage.list" => unsandboxed_only("see the usage list").map(|_| {
                let app = p.get("app").and_then(|a| a.as_str());
                json!({"entries": self.usage.list(app)})
            }),
            "usage.clear" => unsandboxed_only("clear the usage list").map(|_| {
                self.usage.clear(p.get("app").and_then(|a| a.as_str()));
                json!({})
            }),
            "model.state" => Ok(self.installer.state()),
            "model.catalog" => Ok(self.installer.catalog()),
            "model.install" => unsandboxed_only("install a model").and_then(|_| {
                let accept = match p.get("accept_license") {
                    None => false,
                    Some(v) => v.as_bool().ok_or_else(|| Fail::bad("accept_license: true or false"))?,
                };
                let text = |k: &str| -> Result<Option<&str>, Fail> {
                    match p.get(k) {
                        None | Some(Value::Null) => Ok(None),
                        Some(v) => v.as_str().map(Some).ok_or_else(|| Fail::bad(format!("{k}: a text"))),
                    }
                };
                self.installer.start(text("model")?, accept, text("license_url")?)
            }),
            "model.cancel" => unsandboxed_only("stop an installation").map(|_| self.installer.cancel()),
            "model.remove" => unsandboxed_only("remove the model").and_then(|_| {
                if !self.reqs.is_empty() {
                    return Err(Fail::new("busy", "the assistant is working; try again when it has finished"));
                }
                self.installer.remove()
            }),
            "tools.list" => Ok(tools::list(&tools::load(&self.cfg.tools_dir))),
            "tool.answer" => self.tool_answer(&app, p),
            "request.start" => self.start(conn, &app, front, bytes, p, None),
            "request.input" => self.input(conn, &app, p),
            "request.stop" => self.stop(conn, &app, p),
            "conversation.open" => self.conv_open(conn, &app, front, p),
            "conversation.turn" => match p.get("conversation").and_then(|c| c.as_str()) {
                Some(c) => {
                    let c = c.to_string();
                    self.start(conn, &app, front, bytes, p, Some(c))
                }
                None => Err(Fail::bad("conversation: the id from conversation.open")),
            },
            "conversation.close" => self.conv_close(&app, p),
            _ => Err(Fail::new("unknown-method", format!("no method {method}"))),
        })
    }

    fn status(&self) -> Value {
        json!({"engine": {
            "running": self.engine.is_some(),
            "pid": self.engine.as_ref().map(|e| e.proc.pid),
            "starts": self.starts,
            "loaded": self.engine.as_ref().is_some_and(|e| e.phase == Phase::Ready),
            "loads": self.loads,
        }})
    }

    fn hello_result(&self, app: &str, sandboxed: bool) -> Value {
        let h = self.hello.clone().unwrap_or(Value::Null);
        let max = h
            .get("max_request_bytes")
            .and_then(|v| v.as_u64())
            .map_or(self.cfg.max_request_bytes as u64, |v| v.min(self.cfg.max_request_bytes as u64));
        json!({
            "version": VERSION,
            "app": app,
            "sandboxed": sandboxed,
            "permissions": self.perms.all_states(app),
            "capabilities": h.get("capabilities").cloned().unwrap_or(json!([])),
            "languages": h.get("languages").cloned().unwrap_or(json!([])),
            "voices": h.get("voices").cloned().unwrap_or(json!([])),
            "max_request_bytes": max,
            "max_result_chars": self.cfg.max_result_chars,
            "tools": h.get("tools").and_then(|t| t.as_bool()).unwrap_or(false),
        })
    }

    fn permission_set(&mut self, p: &Value) -> Reply {
        let app = p.get("app").and_then(|a| a.as_str()).ok_or_else(|| Fail::bad("app: an application id"))?;
        if !ident::is_app_id(app) {
            return Err(Fail::bad("app: a reverse-DNS application id"));
        }
        for k in crate::perms::KINDS {
            if let Some(v) = p.get(k) {
                let val = match v.as_str() {
                    Some("allowed") => Some("allowed"),
                    Some("refused") => Some("refused"),
                    Some("unasked") => None,
                    _ => return Err(Fail::bad(format!("{k}: allowed, refused or unasked"))),
                };
                self.perms.set(app, k, val).map_err(|_| Fail::new("failed", "the permissions could not be saved"))?;
            }
        }
        Ok(self.perms.all_states(app))
    }

    /// FR-003, FR-004: may this app ask now, and at what priority? `claim_bg`: the app says
    /// the work is background work; it can lower its priority, never raise it.
    fn authorize(&mut self, app: &str, front: bool, claim_bg: bool, with_tools: bool) -> Result<Prio, Fail> {
        match self.perms.state(app, "use") {
            State::Allowed => {}
            State::Refused => {
                return Err(Fail {
                    permission: Some("use"),
                    state: Some("refused"),
                    ..Fail::new("not-allowed", "the person doesn't let this app use the assistant")
                })
            }
            State::Unasked => {
                self.ask(app, "use");
                return Err(Fail {
                    permission: Some("use"),
                    state: Some("unasked"),
                    ..Fail::new("permission-needed", "the person hasn't said whether this app may use the assistant")
                });
            }
        }
        if !front {
            match self.perms.state(app, "background") {
                State::Allowed => {}
                State::Refused => {
                    return Err(Fail {
                        permission: Some("background"),
                        state: Some("refused"),
                        ..Fail::new(
                            "not-allowed",
                            "the person doesn't let this app use the assistant in the background",
                        )
                    })
                }
                // never asked by a prompt: the person turns it on in Settings
                State::Unasked => {
                    return Err(Fail {
                        permission: Some("background"),
                        state: Some("unasked"),
                        ..Fail::new(
                            "permission-needed",
                            "this app may not use the assistant in the background unless the person turns it on",
                        )
                    })
                }
            }
        }
        if with_tools {
            let state = self.perms.state(app, "tools");
            if state != State::Allowed {
                let asked = state == State::Refused;
                if !asked {
                    self.ask(app, "tools");
                }
                return Err(Fail {
                    permission: Some("tools"),
                    state: Some(state.as_str()),
                    ..Fail::new(
                        if asked { "not-allowed" } else { "permission-needed" },
                        "the person hasn't let this app use tools of the system",
                    )
                });
            }
        }
        Ok(if !front || claim_bg { Prio::Background } else { Prio::Foreground })
    }

    /// The first request of a non-system app asks the person, once while the service runs
    /// (FR-003): the prompt is another program's; this only starts it. The answer to the
    /// request is not held back.
    fn ask(&mut self, app: &str, kind: &str) {
        let cmd = match &self.cfg.ask_command {
            Some(c) if !c.is_empty() => c.clone(),
            _ => return,
        };
        if !self.asked.insert((app.to_string(), kind.to_string())) {
            return;
        }
        let mut c = std::process::Command::new(&cmd[0]);
        c.args(&cmd[1..]).arg(app).arg(kind);
        c.stdin(std::process::Stdio::null());
        if let Ok(mut child) = c.spawn() {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }

    fn app_counts(&self, app: &str) -> (usize, usize) {
        (self.reqs.values().filter(|r| r.app == app).count(), self.convs.values().filter(|c| c.app == app).count())
    }

    fn start(&mut self, conn: u64, app: &str, front: bool, bytes: usize, p: &Value, conv: Option<String>) -> Reply {
        let capability = if conv.is_some() {
            "answer".to_string()
        } else {
            p.get("capability").and_then(|c| c.as_str()).ok_or_else(|| Fail::bad("capability: a name"))?.to_string()
        };
        let spec = parse_start(&capability, p, self.cfg.max_result_chars)?;
        let claim_bg = match p.get("priority").and_then(|v| v.as_str()) {
            None | Some("foreground") => false,
            Some("background") => true,
            Some(_) => return Err(Fail::bad("priority: foreground or background")),
        };
        let prio = self.authorize(app, front, claim_bg, !spec.tools.is_empty())?;
        if conv.is_some() && spec.private {
            return Err(Fail::bad("a conversation turn can't be private: the conversation is kept while it is open"));
        }
        if let Some(h) = &self.hello {
            let cap = h
                .get("capabilities")
                .and_then(|c| c.as_array())
                .and_then(|a| a.iter().find(|c| c["name"] == capability.as_str()));
            match cap {
                None => return Err(Fail::new("unsupported", "the installed model doesn't offer this capability")),
                Some(c) => spec.check_kinds(c)?,
            }
            if !spec.tools.is_empty() && h.get("tools").and_then(|t| t.as_bool()) != Some(true) {
                return Err(Fail::new("unsupported", "the installed model can't use tools"));
            }
            let max = h.get("max_request_bytes").and_then(|v| v.as_u64()).unwrap_or(u64::MAX);
            if bytes as u64 > max {
                return Err(Fail::new("too-large", "the request is larger than the system takes"));
            }
        }
        let (nreq, _) = self.app_counts(app);
        if nreq >= self.cfg.max_requests_per_app {
            return Err(Fail::new("busy", "too many requests of this app are running"));
        }
        if let Some(c) = &conv {
            let cv = match self.convs.get(c) {
                Some(cv) if cv.app == app => cv,
                _ => return Err(not_yours("conversation")),
            };
            if cv.busy.is_some() {
                return Err(Fail::new("busy", "the previous turn of this conversation is still running"));
            }
        }
        // FR-022: the model is loaded only when the system can hold it
        let loaded_or_loading = self.engine.as_ref().is_some_and(|e| matches!(e.phase, Phase::Ready | Phase::Loading));
        if !loaded_or_loading {
            self.memory_check()?;
        }
        // a provider that isn't installed (any more) is left out: an app may name what it once saw
        let providers: Vec<Provider> = if spec.tools.is_empty() {
            Vec::new()
        } else {
            tools::load(&self.cfg.tools_dir).into_iter().filter(|p| spec.tools.contains(&p.id)).collect()
        };
        let said = spec.input.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
        let id = format!("r{}", self.next_id);
        self.next_id += 1;
        let own_conv = (conv.is_none() && !providers.is_empty()).then(|| format!("t{id}"));
        let seq = self.next_id;
        let stream = spec.stream;
        if let Some(c) = &conv {
            if let Some(cv) = self.convs.get_mut(c) {
                cv.busy = Some(id.clone());
            }
        }
        self.reqs.insert(
            id.clone(),
            Req {
                conn,
                app: app.to_string(),
                capability,
                private: spec.private,
                prio,
                conv,
                input: spec.input,
                options: spec.options,
                bounds: spec.bounds,
                stream,
                last_input: false,
                queued_input: 0,
                state: RState::Queued,
                started_unix: now_unix(),
                compute: Duration::ZERO,
                chars_out: 0,
                audio_secs: 0.0,
                index: 0,
                starved: false,
                loading_told: false,
                ending: None,
                seq,
                last_step: 0,
                tools: providers,
                said,
                calls: 0,
                call: None,
                own_conv,
            },
        );
        if let Some(c) = self.conns.get_mut(&conn) {
            c.requests.insert(id.clone());
        }
        Ok(json!({"request": id, "priority": if prio == Prio::Foreground { "foreground" } else { "background" }}))
    }

    /// FR-022: the model's stated need (the manifest) and a margin against what is available.
    fn memory_check(&self) -> Result<(), Fail> {
        let manifest = std::fs::read_to_string(self.cfg.manifest_path())
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .ok_or_else(|| Fail::new("no-model", "no usable model is installed"))?;
        let need = manifest
            .get("memory_bytes")
            .and_then(|v| v.as_u64())
            .or_else(|| self.hello.as_ref().and_then(|h| h.get("memory_bytes")).and_then(|v| v.as_u64()))
            .unwrap_or(0);
        match mem::available(&self.cfg.meminfo) {
            Some(avail) if avail < need.saturating_add(self.cfg.memory_margin) => {
                Err(Fail::new("not-enough-memory", "the assistant can't start now: there is not enough free memory"))
            }
            _ => Ok(()),
        }
    }

    fn owned_request(&self, app: &str, p: &Value) -> Result<String, Fail> {
        let r = p.get("request").and_then(|r| r.as_str()).ok_or_else(|| Fail::bad("request: an id"))?;
        match self.reqs.get(r) {
            Some(q) if q.app == app && q.ending.is_none() => Ok(r.to_string()),
            // an unknown id and another app's id look the same (FR-008)
            _ => Err(not_yours("request")),
        }
    }

    fn input(&mut self, _conn: u64, app: &str, p: &Value) -> Reply {
        let r = self.owned_request(app, p)?;
        let audio = p.get("audio").and_then(|a| a.as_str()).ok_or_else(|| Fail::bad("audio: base64 data"))?;
        let last = p.get("last").and_then(|l| l.as_bool()).unwrap_or(false);
        let req = self.reqs.get_mut(&r).ok_or_else(|| not_yours("request"))?;
        if !req.stream || req.last_input {
            return Err(Fail::bad("this request takes no more streamed audio"));
        }
        if req.queued_input + audio.len() > (64 << 20) {
            return Err(Fail::new("busy", "too much audio is waiting to be worked on"));
        }
        req.queued_input += audio.len();
        req.last_input = last;
        self.ops.push_back(Op::Input { req: r, audio: audio.to_string(), last });
        Ok(json!({}))
    }

    fn stop(&mut self, _conn: u64, app: &str, p: &Value) -> Reply {
        let r = self.owned_request(app, p)?;
        self.begin_stop(&r, "stopped");
        Ok(json!({}))
    }

    /// FR-014: end a request now. A request the engine never heard of ends at once; one it
    /// holds ends when the engine has let go of it (at most one step later).
    fn begin_stop(&mut self, r: &str, reason: &'static str) {
        let (state, conn) = match self.reqs.get_mut(r) {
            Some(q) if q.ending.is_none() => {
                q.ending = Some(reason);
                (q.state, q.conn)
            }
            _ => return,
        };
        match state {
            RState::Queued | RState::Tool => {
                self.emit_end(r, conn, reason);
                self.finalize(r);
            }
            RState::Beginning => {}
            RState::Begun => self.ops.push_front(Op::Stop(r.to_string())),
        }
    }

    fn emit_end(&self, r: &str, conn: u64, reason: &str) {
        let ms = self.reqs.get(r).map_or(0, |q| q.compute.as_millis() as u64);
        self.send(conn, &json!({"event": "end", "request": r, "reason": reason, "compute_ms": ms}));
    }

    fn emit_error(&self, r: &str, conn: u64, f: &Fail) {
        self.send(conn, &json!({"event": "error", "request": r, "error": f.to_json()}));
    }

    /// Forget a request: the usage entry (unless private, FR-007), the conversation's turn.
    fn finalize(&mut self, r: &str) {
        let q = match self.reqs.remove(r) {
            Some(q) => q,
            None => return,
        };
        if let Some(c) = self.conns.get_mut(&q.conn) {
            c.requests.remove(r);
        }
        if let Some(cv) = q.conv.as_ref().and_then(|c| self.convs.get_mut(c)) {
            cv.busy = None;
        }
        if let Some(c) = q.own_conv {
            if self.engine.as_ref().is_some_and(|e| e.phase == Phase::Ready) {
                self.ops.push_back(Op::Drop(c));
            }
        }
        if !q.private {
            self.usage.add(&q.app, &q.capability, q.started_unix, q.compute.as_millis() as u64);
        }
        self.last_activity = Instant::now();
        self.last_use = self.last_activity;
    }

    fn conv_open(&mut self, conn: u64, app: &str, front: bool, p: &Value) -> Reply {
        self.authorize(app, front, false, false)?;
        let (_, nconv) = self.app_counts(app);
        if nconv >= self.cfg.max_conversations_per_app {
            return Err(Fail::new("busy", "too many conversations of this app are open"));
        }
        let instruction = match p.get("instruction") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.len() <= 4000 => Some(s.clone()),
            Some(_) => return Err(Fail::bad("instruction: text of at most 4000 bytes")),
        };
        let id = format!("c{}", self.next_id);
        self.next_id += 1;
        self.convs.insert(id.clone(), Conv { app: app.to_string(), conn, instruction, touched: false, busy: None });
        if let Some(c) = self.conns.get_mut(&conn) {
            c.convs.insert(id.clone());
        }
        Ok(json!({"conversation": id}))
    }

    fn conv_close(&mut self, app: &str, p: &Value) -> Reply {
        let c = p.get("conversation").and_then(|c| c.as_str()).ok_or_else(|| Fail::bad("conversation: an id"))?;
        match self.convs.get(c) {
            Some(cv) if cv.app == app => {}
            _ => return Err(not_yours("conversation")),
        }
        self.remove_conv(c);
        Ok(json!({}))
    }

    fn remove_conv(&mut self, c: &str) {
        if let Some(cv) = self.convs.remove(c) {
            if let Some(conn) = self.conns.get_mut(&cv.conn) {
                conn.convs.remove(c);
            }
            if let Some(r) = cv.busy {
                self.begin_stop(&r, "stopped");
            }
            if cv.touched && self.engine.as_ref().is_some_and(|e| e.phase == Phase::Ready) {
                self.ops.push_back(Op::Drop(c.to_string()));
            }
        }
    }

    fn close(&mut self, conn: u64) {
        let c = match self.conns.get(&conn) {
            Some(c) => (c.requests.iter().cloned().collect::<Vec<_>>(), c.convs.iter().cloned().collect::<Vec<_>>()),
            None => return,
        };
        // FR-014: a request whose app went away is stopped
        for r in c.0 {
            self.begin_stop(&r, "stopped");
        }
        for cv in c.1 {
            self.remove_conv(&cv);
        }
        self.conns.remove(&conn);
        self.hello_waiters.retain(|(c, _)| *c != conn);
        self.last_activity = Instant::now();
    }

    // ---- the engine -----------------------------------------------------------------

    fn msg_id(&mut self) -> u64 {
        let i = self.next_msg;
        self.next_msg += 1;
        i
    }

    fn engine_busy_with_work(&self) -> bool {
        !self.reqs.is_empty() || !self.hello_waiters.is_empty()
    }

    fn spawn_engine(&mut self) -> bool {
        self.starts += 1;
        let gen = self.starts;
        match EngineProc::spawn(&self.cfg.engine_command, &self.cfg.manifest_path(), gen, self.tx.clone()) {
            Ok(proc) => {
                self.engine = Some(Eng {
                    proc,
                    gen,
                    phase: Phase::Hello,
                    inflight: None,
                    held: HashSet::new(),
                    max_parallel: 1,
                    max_step: Duration::from_millis(500),
                });
                self.send_engine(Kind::Hello, json!({"op": "hello", "version": 1}), self.cfg.load_timeout);
                true
            }
            Err(_) => {
                self.fail_everything(Fail::new("unavailable", "the assistant's engine can't be started"));
                false
            }
        }
    }

    fn send_engine(&mut self, kind: Kind, mut msg: Value, timeout: Duration) {
        let id = self.msg_id();
        msg["id"] = json!(id);
        let ok = match self.engine.as_mut() {
            Some(e) => {
                let now = Instant::now();
                e.inflight = Some(Inflight { id, kind, sent: now, deadline: now + timeout });
                e.proc.send(&msg).is_ok()
            }
            None => return,
        };
        if !ok {
            self.engine_failed("the engine's input is closed");
        }
    }

    fn release_engine(&mut self) {
        if let Some(e) = self.engine.take() {
            e.proc.release(Duration::from_secs(3));
        }
        self.ops.clear();
        self.drop_all_conversations();
    }

    fn drop_all_conversations(&mut self) {
        let ids: Vec<String> = self.convs.keys().cloned().collect();
        for c in ids {
            if let Some(cv) = self.convs.remove(&c) {
                if let Some(conn) = self.conns.get_mut(&cv.conn) {
                    conn.convs.remove(&c);
                }
                self.send(cv.conn, &json!({"event": "conversation.dropped", "conversation": c}));
            }
        }
    }

    /// The engine died, hung or sent nonsense: every request ends with an error and every
    /// conversation is reported dropped (FR-017).
    fn engine_failed(&mut self, _why: &str) {
        if let Some(e) = self.engine.take() {
            e.proc.kill();
        }
        self.fail_everything(Fail::new("unavailable", "the assistant's engine stopped"));
    }

    fn fail_everything(&mut self, f: Fail) {
        self.ops.clear();
        let ids: Vec<String> = self.reqs.keys().cloned().collect();
        for r in ids {
            let conn = self.reqs.get(&r).map(|q| q.conn);
            if let Some(conn) = conn {
                self.emit_error(&r, conn, &f);
            }
            self.finalize(&r);
        }
        for (conn, id) in std::mem::take(&mut self.hello_waiters) {
            self.send(conn, &response(&id, &Err(f.clone())));
        }
        self.drop_all_conversations();
    }

    /// FR-021: every request that waits for the model to load is told so, also one that
    /// arrives while it loads (its answer to `request.start` was sent before this runs).
    fn tell_loading(&mut self) {
        if self.engine.as_ref().map(|e| e.phase) != Some(Phase::Loading) {
            return;
        }
        let ids: Vec<String> = self.reqs.iter().filter(|(_, q)| !q.loading_told).map(|(r, _)| r.clone()).collect();
        for r in ids {
            if let Some(q) = self.reqs.get_mut(&r) {
                q.loading_told = true;
                let conn = q.conn;
                self.send(conn, &json!({"event": "state", "request": r, "state": "loading"}));
            }
        }
    }

    fn pump(&mut self) {
        self.tell_loading();
        loop {
            if self.engine.is_none() {
                if !self.engine_busy_with_work() {
                    return;
                }
                if !self.spawn_engine() {
                    return;
                }
                continue;
            }
            let (phase, busy) = match &self.engine {
                Some(e) => (e.phase, e.inflight.is_some()),
                None => return,
            };
            if busy {
                return;
            }
            match phase {
                Phase::Hello | Phase::Loading => return,
                Phase::Unloaded => {
                    let queued: Vec<String> =
                        self.reqs.iter().filter(|(_, q)| q.state == RState::Queued).map(|(r, _)| r.clone()).collect();
                    if queued.is_empty() {
                        return;
                    }
                    if let Err(f) = self.memory_check() {
                        for r in queued {
                            if let Some(conn) = self.reqs.get(&r).map(|q| q.conn) {
                                self.emit_error(&r, conn, &f);
                            }
                            self.finalize(&r);
                        }
                        continue;
                    }
                    if let Some(e) = self.engine.as_mut() {
                        e.phase = Phase::Loading;
                    }
                    self.tell_loading();
                    self.loads += 1;
                    let t = self.cfg.load_timeout;
                    self.send_engine(Kind::Load, json!({"op": "load"}), t);
                    return;
                }
                Phase::Ready => {
                    if self.pump_ready() {
                        continue;
                    }
                    return;
                }
            }
        }
    }

    /// Sends the next message to a loaded engine. Returns true when it did nothing and
    /// something may have changed (so the caller looks again).
    fn pump_ready(&mut self) -> bool {
        let timeout = |e: &Eng, g: Duration| e.max_step + g;
        let grace = self.cfg.step_grace;
        // 1. control: stops first, then input and drops in order
        while let Some(op) = self.ops.pop_front() {
            match op {
                Op::Stop(r) => {
                    let t = self.engine.as_ref().map_or(grace, |e| timeout(e, grace));
                    self.send_engine(Kind::Stop(r.clone()), json!({"op": "stop", "request": r}), t);
                    return false;
                }
                Op::Input { req, audio, last } => {
                    let live = match self.reqs.get_mut(&req) {
                        Some(q) if q.ending.is_none() && q.state == RState::Begun => {
                            q.queued_input = q.queued_input.saturating_sub(audio.len());
                            true
                        }
                        // not begun yet: keep it for after `begin`
                        Some(q) if q.ending.is_none() => {
                            self.ops.push_front(Op::Input { req, audio, last });
                            break;
                        }
                        _ => false,
                    };
                    if live {
                        let t = self.engine.as_ref().map_or(grace, |e| timeout(e, grace));
                        self.send_engine(
                            Kind::Input(req.clone()),
                            json!({"op": "input", "request": req, "audio": audio, "last": last}),
                            t,
                        );
                        return false;
                    }
                }
                Op::Drop(c) => {
                    let t = self.engine.as_ref().map_or(grace, |e| timeout(e, grace));
                    self.send_engine(Kind::Drop, json!({"op": "drop", "conversation": c}), t);
                    return false;
                }
            }
        }
        // 2. begin a queued request (foreground first) while the engine has room
        let (held, cap) = self.engine.as_ref().map_or((0, 1), |e| (e.held.len(), e.max_parallel));
        let beginning = self.reqs.values().filter(|q| q.state == RState::Beginning).count();
        if held + beginning < cap {
            let next = self
                .reqs
                .iter()
                .filter(|(_, q)| q.state == RState::Queued && q.ending.is_none())
                .min_by_key(|(_, q)| (q.prio, q.seq))
                .map(|(r, _)| r.clone());
            if let Some(r) = next {
                let msg = {
                    let q = match self.reqs.get_mut(&r) {
                        Some(q) => q,
                        None => return true,
                    };
                    q.state = RState::Beginning;
                    let instruction =
                        q.conv.as_ref().and_then(|c| self.convs.get(c)).and_then(|c| c.instruction.clone());
                    let mut bounds = Map::new();
                    if let Some(n) = q.bounds.max_chars {
                        bounds.insert("max_chars".into(), json!(n));
                    }
                    if let Some(s) = q.bounds.max_seconds {
                        bounds.insert("max_seconds".into(), json!(s));
                    }
                    if !q.bounds.languages.is_empty() {
                        bounds.insert("languages".into(), json!(q.bounds.languages));
                    }
                    if let Some(s) = &q.bounds.style {
                        bounds.insert("style".into(), json!(s));
                    }
                    let mut m = json!({
                        "op": "begin", "request": r, "capability": q.capability,
                        "input": q.input, "options": q.options, "bounds": bounds,
                        "stream": q.stream,
                    });
                    if !q.tools.is_empty() {
                        m["tools"] = tools::offer(&q.tools);
                        // the last answer is one in words
                        m["call"] = json!(q.calls < tools::MAX_CALLS);
                    }
                    if let Some(c) = q.conv.as_ref().or(q.own_conv.as_ref()) {
                        m["conversation"] = json!(c);
                    }
                    if let Some(i) = instruction {
                        m["instruction"] = json!(i);
                    }
                    q.input = Value::Null; // the engine has it now
                    m
                };
                if let Some(c) = self.reqs.get(&r).and_then(|q| q.conv.clone()) {
                    if let Some(cv) = self.convs.get_mut(&c) {
                        cv.touched = true;
                    }
                }
                let t = self.engine.as_ref().map_or(grace, |e| timeout(e, grace));
                self.send_engine(Kind::Begin(r), msg, t);
                return false;
            }
        }
        // 3. one step of the request whose turn it is (FR-019)
        match self.pick() {
            Some(r) => {
                self.sched += 1;
                let s = self.sched;
                if let Some(q) = self.reqs.get_mut(&r) {
                    q.last_step = s;
                }
                let t = self.engine.as_ref().map_or(grace, |e| timeout(e, grace));
                self.send_engine(Kind::Step(r.clone()), json!({"op": "step", "request": r}), t);
                false
            }
            None => false,
        }
    }

    /// Foreground before background; within one priority the apps take turns (FR-019), and
    /// one app's requests take turns among themselves.
    fn pick(&mut self) -> Option<String> {
        self.backpressured = false;
        let mut ready: Vec<(Prio, &String, &Req)> = Vec::new();
        for (r, q) in &self.reqs {
            if q.state != RState::Begun || q.ending.is_some() || q.starved {
                continue;
            }
            let backlog = self.conns.get(&q.conn).map_or(0, |c| c.tx.backlog());
            if backlog >= BACKLOG {
                self.backpressured = true;
                continue;
            }
            ready.push((q.prio, r, q));
        }
        for prio in [Prio::Foreground, Prio::Background] {
            let mut apps: Vec<&str> =
                ready.iter().filter(|(p, _, _)| *p == prio).map(|(_, _, q)| q.app.as_str()).collect();
            if apps.is_empty() {
                continue;
            }
            apps.sort_unstable();
            apps.dedup();
            let last = self.last_app[prio as usize].clone();
            let app = match &last {
                Some(l) => apps.iter().find(|a| **a > l.as_str()).unwrap_or(&apps[0]).to_string(),
                None => apps[0].to_string(),
            };
            let r = ready
                .iter()
                .filter(|(p, _, q)| *p == prio && q.app == app)
                .min_by_key(|(_, _, q)| (q.last_step, q.seq))
                .map(|(_, r, _)| (*r).clone());
            self.last_app[prio as usize] = Some(app);
            return r;
        }
        None
    }

    fn on_engine(&mut self, gen: u64, line: EngineLine) {
        if self.engine.as_ref().map_or(true, |e| e.gen != gen) {
            return;
        }
        let v = match line {
            EngineLine::Eof => return self.engine_failed("the engine ended"),
            EngineLine::Line(v) => v,
        };
        let infl = match self.engine.as_mut().and_then(|e| e.inflight.take()) {
            Some(i) if v.get("id").and_then(|i| i.as_u64()) == Some(i.id) => i,
            _ => return self.engine_failed("an answer nobody asked for"),
        };
        let failure = v.get("error").map(|e| {
            let code = e.get("code").and_then(|c| c.as_str()).unwrap_or("failed");
            engine_fail(code)
        });
        if failure.is_none() && v.get("ok").and_then(|o| o.as_bool()) != Some(true) {
            return self.engine_failed("an answer that is neither ok nor an error");
        }
        // a conversation the engine let go of (FR-017)
        if let Some(d) = v.get("dropped").and_then(|d| d.as_array()) {
            for c in d.iter().filter_map(|c| c.as_str()) {
                if let Some(cv) = self.convs.remove(c) {
                    if let Some(conn) = self.conns.get_mut(&cv.conn) {
                        conn.convs.remove(c);
                    }
                    self.send(cv.conn, &json!({"event": "conversation.dropped", "conversation": c}));
                }
                // what a tool came to can't be told without the question before it
                let lost: Vec<(String, u64)> = self
                    .reqs
                    .iter()
                    .filter(|(_, q)| {
                        q.calls > 0
                            && matches!(q.state, RState::Tool | RState::Queued)
                            && q.conv.as_deref().or(q.own_conv.as_deref()) == Some(c)
                    })
                    .map(|(r, q)| (r.clone(), q.conn))
                    .collect();
                for (r, conn) in lost {
                    self.emit_error(&r, conn, &Fail::new("failed", "the assistant had to stop working on this"));
                    self.finalize(&r);
                }
            }
        }
        let elapsed = infl.sent.elapsed();
        match infl.kind {
            Kind::Hello => match failure {
                Some(_) => self.engine_failed("hello failed"),
                None => {
                    if let Some(e) = self.engine.as_mut() {
                        e.phase = Phase::Unloaded;
                        e.max_parallel = v.get("max_parallel").and_then(|n| n.as_u64()).unwrap_or(1).max(1) as usize;
                        e.max_step =
                            Duration::from_millis(v.get("max_step_ms").and_then(|n| n.as_u64()).unwrap_or(500));
                    }
                    self.hello = Some(v);
                    for (conn, id) in std::mem::take(&mut self.hello_waiters) {
                        if let Some(c) = self.conns.get(&conn) {
                            let r = Ok(self.hello_result(&c.app, c.sandboxed));
                            self.send(conn, &response(&id, &r));
                        }
                    }
                }
            },
            Kind::Load => match failure {
                Some(f) => {
                    let queued: Vec<String> =
                        self.reqs.iter().filter(|(_, q)| q.state == RState::Queued).map(|(r, _)| r.clone()).collect();
                    for r in queued {
                        if let Some(conn) = self.reqs.get(&r).map(|q| q.conn) {
                            self.emit_error(&r, conn, &f);
                        }
                        self.finalize(&r);
                    }
                    self.release_engine();
                }
                None => {
                    if let Some(e) = self.engine.as_mut() {
                        e.phase = Phase::Ready;
                    }
                    let ids: Vec<String> =
                        self.reqs.iter().filter(|(_, q)| q.loading_told).map(|(r, _)| r.clone()).collect();
                    for r in ids {
                        if let Some(q) = self.reqs.get(&r) {
                            self.send(q.conn, &json!({"event": "state", "request": r, "state": "running"}));
                        }
                    }
                }
            },
            Kind::Begin(r) => {
                let gone = self.reqs.get(&r).map_or(true, |q| q.ending.is_some());
                match failure {
                    Some(f) => {
                        if let Some(conn) = self.reqs.get(&r).map(|q| q.conn) {
                            let ending = self.reqs.get(&r).and_then(|q| q.ending);
                            match ending {
                                Some(reason) => self.emit_end(&r, conn, reason),
                                None => self.emit_error(&r, conn, &f),
                            }
                        }
                        self.finalize(&r);
                    }
                    None => {
                        if let Some(e) = self.engine.as_mut() {
                            e.held.insert(r.clone());
                        }
                        if gone {
                            // stopped or disconnected while it was starting
                            self.ops.push_front(Op::Stop(r.clone()));
                        }
                        if let Some(q) = self.reqs.get_mut(&r) {
                            q.state = RState::Begun;
                            q.compute += elapsed;
                        }
                    }
                }
            }
            Kind::Input(r) => {
                if let Some(f) = failure {
                    if let Some(conn) = self.reqs.get(&r).map(|q| q.conn) {
                        self.emit_error(&r, conn, &f);
                    }
                    self.ops.push_front(Op::Stop(r.clone()));
                    if let Some(q) = self.reqs.get_mut(&r) {
                        q.ending = Some("stopped");
                        q.conn = u64::MAX; // already told
                    }
                } else if let Some(q) = self.reqs.get_mut(&r) {
                    q.starved = false;
                    q.compute += elapsed;
                }
            }
            Kind::Step(r) => self.stepped(&r, &v, failure, elapsed),
            Kind::Stop(r) => {
                if let Some(e) = self.engine.as_mut() {
                    e.held.remove(&r);
                }
                if let Some(q) = self.reqs.get(&r) {
                    let reason = q.ending.unwrap_or("stopped");
                    let conn = q.conn;
                    self.emit_end(&r, conn, reason);
                    self.finalize(&r);
                }
            }
            Kind::Drop => {}
        }
    }

    /// The reply to a `step`: pieces, and whether to go on (docs/engine.md, Steps).
    fn stepped(&mut self, r: &str, v: &Value, failure: Option<Fail>, elapsed: Duration) {
        let (conn, ending) = match self.reqs.get_mut(r) {
            Some(q) => {
                q.compute += elapsed;
                (q.conn, q.ending)
            }
            None => return,
        };
        if let Some(f) = failure {
            if ending.is_none() {
                self.emit_error(r, conn, &f);
                if let Some(e) = self.engine.as_mut() {
                    e.held.remove(r);
                }
                self.finalize(r);
            }
            return;
        }
        let done = v.get("state").and_then(|s| s.as_str()) == Some("done");
        if ending.is_some() {
            // stopped meanwhile: what this step made is not delivered (FR-014)
            if done {
                if let Some(e) = self.engine.as_mut() {
                    e.held.remove(r);
                }
            }
            return;
        }
        let mut length_hit = false;
        let pieces = v.get("pieces").and_then(|p| p.as_array()).cloned().unwrap_or_default();
        let mut call = None;
        for pc in pieces {
            if length_hit {
                break;
            }
            if pc["kind"] == "tool_call" {
                call = Some((pc["name"].as_str().unwrap_or("").to_string(), pc["arguments"].clone()));
                continue;
            }
            if let Some(out) = self.piece(r, pc, &mut length_hit) {
                self.send(conn, &out);
            }
        }
        match v.get("state").and_then(|s| s.as_str()) {
            _ if length_hit => {
                // FR-015: the service never exceeds the bound
                if !done {
                    self.begin_stop(r, "length");
                } else {
                    self.finish(r, conn, "length");
                }
            }
            Some("done") if call.is_some() && v["reason"] == "tool" => {
                if let Some(e) = self.engine.as_mut() {
                    e.held.remove(r);
                }
                if let Some((name, args)) = call {
                    self.called(r, &name, args);
                }
            }
            Some("done") => {
                let reason = match v.get("reason").and_then(|s| s.as_str()) {
                    Some("length") => "length",
                    Some("refused") => "refused",
                    _ => "finished",
                };
                self.finish(r, conn, reason);
            }
            Some("input") => {
                if let Some(q) = self.reqs.get_mut(r) {
                    q.starved = true;
                }
            }
            _ => {}
        }
    }

    // ---- tools (spec 003) -------------------------------------------------------------

    /// The model called a tool. Nothing runs that wasn't offered or doesn't fit its declaration
    /// (FR-005); what changes something is worked out first, then the person is asked (FR-006).
    fn called(&mut self, r: &str, name: &str, args: Value) {
        self.next_id += 1;
        let run = self.next_id;
        let Some(q) = self.reqs.get_mut(r) else { return };
        q.calls += 1;
        q.state = RState::Tool;
        let found = q.tools.iter().position(|p| p.tools.iter().any(|t| t.name == name));
        let (Some(provider), true) = (found, q.calls <= tools::MAX_CALLS) else {
            return self.give_result(r, name, "This tool can't be used.");
        };
        let tool = q.tools[provider].tools.iter().find(|t| t.name == name).cloned();
        let Some(tool) = tool else { return };
        q.call = Some(Call {
            id: format!("t{}", q.calls),
            provider,
            tool: name.to_string(),
            args: args.clone(),
            summary: String::new(),
            state: if tool.changes { CallState::Preparing } else { CallState::Running },
            run,
            since: Instant::now(),
        });
        if let Err(why) = tools::check(&tool, &args) {
            return self.tool_failed(r, &format!("The call was wrong: {why}."));
        }
        self.tool_event(r, "running", None);
        self.tool_run(r);
    }

    /// Starts the provider's program for the call as it stands.
    fn tool_run(&mut self, r: &str) {
        let Some(q) = self.reqs.get(r) else { return };
        let Some(c) = &q.call else { return };
        let op = if c.state == CallState::Preparing { "prepare" } else { "run" };
        let (command, tool, args) = (q.tools[c.provider].command.clone(), c.tool.clone(), c.args.clone());
        let (said, run, time) = (q.said.clone(), c.run, self.cfg.tool_timeout);
        let (tx, r) = (self.tx.clone(), r.to_string());
        std::thread::spawn(move || {
            let o = tools::run(&command, op, &tool, &args, &said, time);
            let _ = tx.send(Msg::Tool(r, run, o));
        });
    }

    fn tool_event(&self, r: &str, state: &str, summary: Option<&str>) {
        let Some(q) = self.reqs.get(r) else { return };
        let Some(c) = &q.call else { return };
        let p = &q.tools[c.provider];
        let title = p.tools.iter().find(|t| t.name == c.tool).map_or("", |t| t.title.as_str());
        let mut e = json!({"event": "tool", "request": r, "call": c.id, "provider": p.id, "name": p.name,
            "tool": c.tool, "title": title, "state": state});
        if let Some(s) = summary.filter(|s| !s.is_empty()) {
            e["summary"] = json!(s);
        }
        self.send(q.conn, &e);
    }

    /// A provider's program ended (or was ended).
    fn tool_ended(&mut self, r: &str, run: u64, o: Outcome) {
        let Some(c) = self.reqs.get_mut(r).and_then(|q| q.call.as_mut()).filter(|c| c.run == run) else { return };
        match (o, c.state) {
            (Err(why), _) => {
                let why = if why.is_empty() { "The tool didn't work.".to_string() } else { why };
                self.tool_failed(r, &why);
            }
            (Ok(d), CallState::Preparing) => {
                if let Some(a) = d.arguments {
                    c.args = a;
                }
                c.summary = d.summary.clone();
                c.state = CallState::Asking;
                c.since = Instant::now();
                self.tool_event(r, "ask", Some(&d.summary));
            }
            (Ok(d), _) => {
                let (tool, summary) = (c.tool.clone(), c.summary.clone());
                self.tool_event(r, "done", Some(&summary));
                self.give_result(r, &tool, &d.result);
            }
        }
    }

    fn tool_failed(&mut self, r: &str, why: &str) {
        let Some(tool) = self.reqs.get(r).and_then(|q| q.call.as_ref()).map(|c| c.tool.clone()) else { return };
        self.tool_event(r, "failed", Some(why));
        self.no_more_calls(r);
        self.give_result(
            r,
            &tool,
            &format!("Error: nothing was done or changed. {why} Tell the user that it was not done."),
        );
    }

    /// After a failure or a no the model only says so: a small one otherwise tries the next tool,
    /// even the one that does the opposite.
    fn no_more_calls(&mut self, r: &str) {
        if let Some(q) = self.reqs.get_mut(r) {
            q.calls = tools::MAX_CALLS;
        }
    }

    fn refused(&mut self, r: &str) {
        let Some(c) = self.reqs.get(r).and_then(|q| q.call.as_ref()) else { return };
        let (tool, summary) = (c.tool.clone(), c.summary.clone());
        self.tool_event(r, "refused", Some(&summary));
        self.no_more_calls(r);
        self.give_result(
            r,
            &tool,
            "The user said no, so nothing was done or changed. Tell the user that it was not done.",
        );
    }

    /// The person's answer, brought by the app that asked them.
    fn tool_answer(&mut self, app: &str, p: &Value) -> Reply {
        let r = self.owned_request(app, p)?;
        let allow = p.get("allow").and_then(|a| a.as_bool()).ok_or_else(|| Fail::bad("allow: true or false"))?;
        let id = p.get("call").and_then(|c| c.as_str()).ok_or_else(|| Fail::bad("call: an id"))?;
        let asking = self
            .reqs
            .get_mut(&r)
            .and_then(|q| q.call.as_mut())
            .filter(|c| c.id == id && c.state == CallState::Asking)
            .ok_or_else(|| not_yours("question"))?;
        if allow {
            asking.state = CallState::Running;
            self.tool_event(&r, "running", None);
            self.tool_run(&r);
        } else {
            self.refused(&r);
        }
        Ok(json!({}))
    }

    /// The request goes back to the model with what the tool came to.
    fn give_result(&mut self, r: &str, tool: &str, text: &str) {
        if let Some(q) = self.reqs.get_mut(r) {
            q.call = None;
            q.input = json!({"tool_result": {"name": tool, "text": text}});
            q.state = RState::Queued;
        }
    }

    fn finish(&mut self, r: &str, conn: u64, reason: &str) {
        if let Some(e) = self.engine.as_mut() {
            e.held.remove(r);
        }
        self.emit_end(r, conn, reason);
        self.finalize(r);
    }

    /// One piece from the engine, as the client gets it, kept inside the request's bounds.
    fn piece(&mut self, r: &str, pc: Value, length_hit: &mut bool) -> Option<Value> {
        let hard = self.cfg.max_result_chars;
        let q = self.reqs.get_mut(r)?;
        let kind = pc.get("kind").and_then(|k| k.as_str())?.to_string();
        let mut out = pc.as_object()?.clone();
        match kind.as_str() {
            "text" => {
                let text = pc.get("text").and_then(|t| t.as_str())?;
                let limit = q.bounds.max_chars.unwrap_or(hard).min(hard);
                let room = limit.saturating_sub(q.chars_out);
                let n = text.chars().count();
                if n >= room {
                    let cut: String = text.chars().take(room).collect();
                    q.chars_out += room;
                    *length_hit = true;
                    out.insert("text".into(), json!(cut));
                } else {
                    q.chars_out += n;
                }
            }
            "audio" => {
                let rate = pc.get("rate").and_then(|n| n.as_f64()).unwrap_or(0.0);
                let ch = pc.get("channels").and_then(|n| n.as_f64()).unwrap_or(1.0);
                let bytes = pc.get("data").and_then(|d| d.as_str()).map_or(0, |d| d.len() / 4 * 3);
                if rate > 0.0 {
                    q.audio_secs += bytes as f64 / (2.0 * ch.max(1.0) * rate);
                }
                if let Some(max) = q.bounds.max_seconds {
                    if q.audio_secs >= max {
                        *length_hit = true;
                    }
                }
            }
            "partial" | "played" => {}
            _ => return None,
        }
        out.insert("event".into(), json!("piece"));
        out.insert("request".into(), json!(r));
        out.insert("index".into(), json!(q.index));
        q.index += 1;
        Some(Value::Object(out))
    }
}

fn not_yours(what: &str) -> Fail {
    Fail::new("not-yours", format!("no {what} of yours with that id"))
}

// ---- parsing a start request -----------------------------------------------------------

struct Spec {
    input: Value,
    options: Value,
    bounds: Bounds,
    private: bool,
    stream: bool,
    /// the ids of the providers whose tools it may use
    tools: Vec<String>,
}

impl Spec {
    /// The input kinds the request uses and the output it asks for must be ones the
    /// capability offers (the engine's `hello`, FR-010).
    fn check_kinds(&self, cap: &Value) -> Result<(), Fail> {
        let list = |k: &str| -> Vec<String> {
            cap.get(k)
                .and_then(|a| a.as_array())
                .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect())
                .unwrap_or_default()
        };
        let (ins, outs) = (list("inputs"), list("outputs"));
        for (field, kind) in [("text", "text"), ("images", "image"), ("image", "image"), ("audio", "audio")] {
            if self.input.get(field).is_some() && !ins.iter().any(|i| i == kind) {
                return Err(Fail::new("unsupported", format!("this capability takes no {kind} input")));
            }
        }
        if self.options.get("speak").and_then(|s| s.as_bool()) == Some(true) && !outs.iter().any(|o| o == "audio") {
            return Err(Fail::new("unsupported", "this capability can't answer with speech"));
        }
        if let Some(o) = self.options.get("output").and_then(|o| o.as_str()) {
            if o != "pieces" && !outs.iter().any(|x| x == o) {
                return Err(Fail::new("unsupported", format!("output {o} is not offered")));
            }
        }
        Ok(())
    }
}

const TRANSFORMS: [&str; 7] = ["summarize", "shorten", "bullets", "fix", "rewrite", "translate", "free"];

fn text_of<'a>(v: &'a Value, what: &str) -> Result<&'a str, Fail> {
    v.as_str().ok_or_else(|| Fail::bad(format!("{what}: text")))
}

fn parse_start(capability: &str, p: &Value, max_chars: usize) -> Result<Spec, Fail> {
    if !CAPABILITIES.contains(&capability) {
        return Err(Fail::bad("capability: answer, transform, transcribe, speak or describe"));
    }
    let input = p.get("input").cloned().unwrap_or(json!({}));
    let options = p.get("options").cloned().unwrap_or(json!({}));
    if !input.is_object() || !options.is_object() {
        return Err(Fail::bad("input and options: objects"));
    }
    let mut stream = false;
    match capability {
        "answer" => {
            let any = ["text", "images", "audio"].iter().any(|k| input.get(k).is_some());
            if !any {
                return Err(Fail::bad("input: text, images or audio"));
            }
        }
        "transform" => {
            text_of(&input["text"], "input.text")?;
            let t = options.get("transformation").and_then(|t| t.as_str());
            match t {
                Some(t) if TRANSFORMS.contains(&t) => {
                    if t == "translate" && options.get("language").and_then(|l| l.as_str()).is_none() {
                        return Err(Fail::bad("options.language: the language to translate into"));
                    }
                    if t == "free" && options.get("instruction").and_then(|l| l.as_str()).is_none() {
                        return Err(Fail::bad("options.instruction: what to do with the text"));
                    }
                }
                _ => {
                    return Err(Fail::bad(
                        "options.transformation: summarize, shorten, bullets, fix, rewrite, translate or free",
                    ))
                }
            }
        }
        "transcribe" => {
            let a = input.get("audio").ok_or_else(|| Fail::bad("input.audio: recorded or streamed audio"))?;
            stream = a.get("stream").and_then(|s| s.as_bool()).unwrap_or(false);
            if !stream && a.get("data").and_then(|d| d.as_str()).is_none() {
                return Err(Fail::bad("input.audio.data: base64 audio, or stream: true"));
            }
        }
        "speak" => {
            text_of(&input["text"], "input.text")?;
        }
        "describe" => {
            let img = input.get("image").ok_or_else(|| Fail::bad("input.image: an image"))?;
            if img.get("data").and_then(|d| d.as_str()).is_none() {
                return Err(Fail::bad("input.image.data: base64 image data"));
            }
        }
        _ => {}
    }
    let mut bounds = Bounds::default();
    if let Some(b) = p.get("bounds") {
        let b = b.as_object().ok_or_else(|| Fail::bad("bounds: an object"))?;
        for (k, v) in b {
            match k.as_str() {
                "max_chars" => {
                    let n = v.as_u64().filter(|n| *n >= 1).ok_or_else(|| Fail::bad("bounds.max_chars: 1 or more"))?;
                    bounds.max_chars = Some((n as usize).min(max_chars));
                }
                "max_seconds" => {
                    let s = v.as_f64().filter(|s| *s > 0.0).ok_or_else(|| Fail::bad("bounds.max_seconds: above 0"))?;
                    bounds.max_seconds = Some(s);
                }
                "languages" => {
                    bounds.languages = v
                        .as_array()
                        .and_then(|a| a.iter().map(|s| s.as_str().map(str::to_string)).collect::<Option<Vec<_>>>())
                        .ok_or_else(|| Fail::bad("bounds.languages: a list of language codes"))?;
                }
                "style" => {
                    let s = v
                        .as_str()
                        .filter(|s| s.len() <= 4000)
                        .ok_or_else(|| Fail::bad("bounds.style: text of at most 4000 bytes"))?;
                    bounds.style = Some(s.to_string());
                }
                other => return Err(Fail::bad(format!("bounds.{other}: unknown"))),
            }
        }
    }
    let private = match p.get("private") {
        None => false,
        Some(v) => v.as_bool().ok_or_else(|| Fail::bad("private: true or false"))?,
    };
    let tools: Vec<String> = match p.get("tools") {
        None | Some(Value::Null) => Vec::new(),
        Some(t) => t
            .as_array()
            .and_then(|a| a.iter().map(|s| s.as_str().map(str::to_string)).collect::<Option<_>>())
            .ok_or_else(|| Fail::bad("tools: a list of provider ids"))?,
    };
    if !tools.is_empty() && capability != "answer" {
        return Err(Fail::bad("tools: only answer uses them"));
    }
    if !tools.is_empty() && options.get("speak").and_then(|s| s.as_bool()) == Some(true) {
        return Err(Fail::new("unsupported", "an answer with tools can't be spoken as it is written; use speak on it"));
    }
    if input.get("tool_result").is_some() {
        return Err(Fail::bad("input.tool_result: only the service says what a tool returned"));
    }
    Ok(Spec { input, options, bounds, private, stream, tools })
}
