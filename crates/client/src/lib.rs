// SPDX-License-Identifier: MIT OR LGPL-2.1-or-later
//! Client library for the GlassineOS assistant service (spec 001 FR-011).
//!
//! ```no_run
//! use glassine_assistant_client::Client;
//! let mut c = Client::connect()?;
//! let hello = c.hello()?;
//! println!("languages: {}", hello["languages"]);
//! let out = c.transform("summarize", "A long text ...", &Default::default())?;
//! println!("{} ({})", out.text, out.reason);
//! # Ok::<(), glassine_assistant_client::Error>(())
//! ```
//!
//! The library is synchronous. One [`Client`] is one connection; a request's pieces are read
//! with [`Client::pieces`] or collected by the convenience calls. The service identifies the
//! app itself (the operating system says who is calling); nothing in this library names the
//! app. See `docs/service.md` for the interface and `docs/service.schema.json` for its schema.

pub mod b64;

use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The session bus name that starts the service.
pub const BUS_NAME: &str = "org.glassine.Assistant1";

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// the service answered with an error (`code` as in docs/service.md)
    Service {
        code: String,
        message: String,
        permission: Option<String>,
        state: Option<String>,
    },
    /// the service could not be reached or started
    NotRunning(String),
    /// the service said something this library does not understand
    Protocol(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Service { code, message, .. } => write!(f, "{code}: {message}"),
            Error::NotRunning(m) => write!(f, "the assistant service is not running: {m}"),
            Error::Protocol(m) => write!(f, "unexpected answer: {m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}

impl Error {
    /// The error code of a service error (`permission-needed`, `not-enough-memory`, ...).
    pub fn code(&self) -> Option<&str> {
        match self {
            Error::Service { code, .. } => Some(code),
            _ => None,
        }
    }

    fn from_json(e: &Value) -> Error {
        let s = |k: &str| e.get(k).and_then(|v| v.as_str()).map(str::to_string);
        Error::Service {
            code: s("code").unwrap_or_else(|| "failed".into()),
            message: s("message").unwrap_or_default(),
            permission: s("permission"),
            state: s("state"),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Options of a request, all optional: `options` (what the capability takes: the
/// transformation, the language, the voice, ...), `bounds` (FR-015), `private` (FR-007),
/// `background` (the app says this is background work, FR-003), `tools` (the ids of the tool
/// providers an `answer` may use, spec 003; the app then answers `ask` events, [`Client::tool_answer`]).
#[derive(Default, Clone)]
pub struct Options {
    pub options: Map<String, Value>,
    pub bounds: Map<String, Value>,
    pub private: bool,
    pub background: bool,
    pub tools: Vec<String>,
}

impl Options {
    pub fn option(mut self, k: &str, v: impl Into<Value>) -> Options {
        self.options.insert(k.into(), v.into());
        self
    }
    pub fn max_chars(mut self, n: u64) -> Options {
        self.bounds.insert("max_chars".into(), json!(n));
        self
    }
    pub fn private(mut self) -> Options {
        self.private = true;
        self
    }
    pub fn background(mut self) -> Options {
        self.background = true;
        self
    }
    pub fn tools(mut self, providers: &[&str]) -> Options {
        self.tools = providers.iter().map(|p| p.to_string()).collect();
        self
    }
}

/// An event of the service: `kind` is its `event` field (`piece`, `end`, `error`, `state`, `tool`,
/// `conversation.dropped`); `body` is the whole object.
#[derive(Debug, Clone)]
pub struct Event {
    pub kind: String,
    pub request: Option<String>,
    pub body: Value,
}

/// A request that was started.
#[derive(Debug, Clone)]
pub struct Request {
    pub id: String,
}

/// What a finished request came to.
#[derive(Debug, Default, Clone)]
pub struct Outcome {
    /// the text pieces, joined
    pub text: String,
    /// every audio piece, in order: (sentence text, raw data)
    pub audio: Vec<(String, Vec<u8>)>,
    /// why it ended: `finished`, `length`, `stopped` or `refused`
    pub reason: String,
}

/// Where the service's socket is.
pub fn socket_path() -> Option<PathBuf> {
    let run = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(run).join("glassine-assistant/service"))
}

/// Asks the session bus to start the service. Needs `dbus-send`; a sandboxed app needs the
/// permission to talk to `org.glassine.Assistant1` for this (docs/service.md).
pub fn activate() -> io::Result<()> {
    let st = std::process::Command::new("dbus-send")
        .args([
            "--session",
            "--dest=org.freedesktop.DBus",
            "--type=method_call",
            "--print-reply",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus.StartServiceByName",
        ])
        .arg(format!("string:{BUS_NAME}"))
        .arg("uint32:0")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if st.success() {
        Ok(())
    } else {
        Err(io::Error::other("the bus could not start the service"))
    }
}

/// Stops a request from another thread (the connection's other half).
pub struct Canceller {
    w: UnixStream,
}

impl Canceller {
    pub fn stop(&mut self, req: &Request) -> io::Result<()> {
        writeln!(self.w, "{}", json!({"id": "cancel", "method": "request.stop", "params": {"request": req.id}}))
    }

    /// The person's answer to a `tool` event of state `ask`, while another thread reads the events.
    pub fn tool_answer(&mut self, request: &str, call: &str, allow: bool) -> io::Result<()> {
        let p = json!({"request": request, "call": call, "allow": allow});
        writeln!(self.w, "{}", json!({"id": "answer", "method": "tool.answer", "params": p}))
    }
}

pub struct Client {
    r: BufReader<UnixStream>,
    w: UnixStream,
    next: u64,
    events: VecDeque<Event>,
}

impl Client {
    /// Connects to the service, asking the session bus to start it when it is not running.
    pub fn connect() -> Result<Client> {
        let path = socket_path().ok_or_else(|| Error::NotRunning("no XDG_RUNTIME_DIR".into()))?;
        if let Ok(c) = Client::connect_to(&path) {
            return Ok(c);
        }
        activate().map_err(|e| Error::NotRunning(e.to_string()))?;
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            match Client::connect_to(&path) {
                Ok(c) => return Ok(c),
                Err(e) if Instant::now() >= end => return Err(Error::NotRunning(e.to_string())),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    /// Connects to a socket, without starting anything.
    pub fn connect_to(path: &Path) -> Result<Client> {
        let s = UnixStream::connect(path)?;
        Ok(Client { r: BufReader::new(s.try_clone()?), w: s, next: 1, events: VecDeque::new() })
    }

    /// The longest a read waits for the service (`None`: for ever, the default). A read that
    /// times out is an [`Error::Io`] of kind `WouldBlock` or `TimedOut`.
    pub fn set_timeout(&self, d: Option<Duration>) -> io::Result<()> {
        self.w.set_read_timeout(d)
    }

    pub fn canceller(&self) -> io::Result<Canceller> {
        Ok(Canceller { w: self.w.try_clone()? })
    }

    fn read_line(&mut self) -> Result<Value> {
        let mut l = String::new();
        if self.r.read_line(&mut l)? == 0 {
            return Err(Error::NotRunning("the service closed the connection".into()));
        }
        serde_json::from_str(&l).map_err(|e| Error::Protocol(e.to_string()))
    }

    fn take(&mut self, v: Value) -> Option<Value> {
        // returns the value when it is a response
        if let Some(ev) = v.get("event").and_then(|e| e.as_str()) {
            self.events.push_back(Event {
                kind: ev.to_string(),
                request: v.get("request").and_then(|r| r.as_str()).map(str::to_string),
                body: v,
            });
            None
        } else {
            Some(v)
        }
    }

    /// One call: the result of `method`, or the service's error. Events that arrive meanwhile
    /// are kept for [`Client::next_event`].
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next;
        self.next += 1;
        writeln!(self.w, "{}", json!({"id": id, "method": method, "params": params}))?;
        loop {
            let v = self.read_line()?;
            if let Some(resp) = self.take(v) {
                if resp.get("id") != Some(&json!(id)) {
                    continue; // the answer to what a Canceller sent
                }
                return match resp.get("error") {
                    Some(e) => Err(Error::from_json(e)),
                    None => Ok(resp.get("result").cloned().unwrap_or(json!({}))),
                };
            }
        }
    }

    /// The next event of any request.
    pub fn next_event(&mut self) -> Result<Event> {
        loop {
            if let Some(e) = self.events.pop_front() {
                return Ok(e);
            }
            let v = self.read_line()?;
            let _ = self.take(v);
        }
    }

    /// What the running system offers: version, capabilities, languages, voices, the largest
    /// request, and the caller's own permissions (FR-010).
    pub fn hello(&mut self) -> Result<Value> {
        self.call("hello", json!({}))
    }

    /// Starts a request (`capability`, `input` as in docs/service.md).
    pub fn start(&mut self, capability: &str, input: Value, o: &Options) -> Result<Request> {
        let mut p = json!({"capability": capability, "input": input, "options": o.options, "bounds": o.bounds});
        if o.private {
            p["private"] = json!(true);
        }
        if o.background {
            p["priority"] = json!("background");
        }
        if !o.tools.is_empty() {
            p["tools"] = json!(o.tools);
        }
        let r = self.call("request.start", p)?;
        Ok(Request { id: r["request"].as_str().ok_or_else(|| Error::Protocol("no request id".into()))?.to_string() })
    }

    /// Streamed audio for a `transcribe` request started with `stream: true`.
    pub fn send_audio(&mut self, req: &Request, data: &[u8], last: bool) -> Result<()> {
        self.call("request.input", json!({"request": req.id, "audio": b64::encode(data), "last": last}))?;
        Ok(())
    }

    /// Stops a request (FR-014); its `end` event, reason `stopped`, still arrives.
    pub fn stop(&mut self, req: &Request) -> Result<()> {
        self.call("request.stop", json!({"request": req.id}))?;
        Ok(())
    }

    /// The pieces of a request as they arrive, until its end.
    pub fn pieces<'a>(&'a mut self, req: &Request) -> Pieces<'a> {
        Pieces { c: self, id: req.id.clone(), done: false, reason: None }
    }

    /// Reads a request to its end and collects it.
    pub fn collect(&mut self, req: &Request) -> Result<Outcome> {
        let mut out = Outcome::default();
        let mut it = self.pieces(req);
        for ev in it.by_ref() {
            let ev = ev?;
            match ev.get("kind").and_then(|k| k.as_str()) {
                Some("text") => out.text.push_str(ev["text"].as_str().unwrap_or("")),
                Some("audio") => out.audio.push((
                    ev["text"].as_str().unwrap_or("").to_string(),
                    b64::decode(ev["data"].as_str().unwrap_or("")).unwrap_or_default(),
                )),
                _ => {}
            }
        }
        out.reason = it.reason().unwrap_or("finished").to_string();
        Ok(out)
    }

    /// FR-012 answer: a reply to `text`.
    pub fn answer(&mut self, text: &str, o: &Options) -> Result<Outcome> {
        let r = self.start("answer", json!({"text": text}), o)?;
        self.collect(&r)
    }

    /// FR-012 transform: `kind` is summarize, shorten, bullets, fix, rewrite, translate or free.
    pub fn transform(&mut self, kind: &str, text: &str, o: &Options) -> Result<Outcome> {
        let mut o = o.clone();
        o.options.insert("transformation".into(), json!(kind));
        let r = self.start("transform", json!({"text": text}), &o)?;
        self.collect(&r)
    }

    /// FR-012 transcribe, recorded audio.
    pub fn transcribe(&mut self, format: &str, audio: &[u8], o: &Options) -> Result<Outcome> {
        let r = self.start("transcribe", json!({"audio": {"format": format, "data": b64::encode(audio)}}), o)?;
        self.collect(&r)
    }

    /// FR-012 speak: the audio, sentence by sentence.
    pub fn speak(&mut self, text: &str, o: &Options) -> Result<Outcome> {
        let r = self.start("speak", json!({"text": text}), o)?;
        self.collect(&r)
    }

    /// FR-012 describe: an image to text.
    pub fn describe(&mut self, format: &str, image: &[u8], o: &Options) -> Result<Outcome> {
        let r = self.start("describe", json!({"image": {"format": format, "data": b64::encode(image)}}), o)?;
        self.collect(&r)
    }

    /// FR-017: a conversation. Turns are requests; read them like any other.
    pub fn conversation_open(&mut self, instruction: Option<&str>) -> Result<String> {
        let r = self.call("conversation.open", json!({"instruction": instruction}))?;
        Ok(r["conversation"].as_str().ok_or_else(|| Error::Protocol("no conversation id".into()))?.to_string())
    }

    pub fn conversation_turn(&mut self, conversation: &str, text: &str, o: &Options) -> Result<Request> {
        self.conversation_turn_input(conversation, json!({"text": text}), o)
    }

    /// A turn with a full `input` (`text`, `images`, `audio` as in docs/service.md).
    pub fn conversation_turn_input(&mut self, conversation: &str, input: Value, o: &Options) -> Result<Request> {
        let mut p = json!({"conversation": conversation, "input": input, "options": o.options, "bounds": o.bounds});
        if !o.tools.is_empty() {
            p["tools"] = json!(o.tools);
        }
        let r = self.call("conversation.turn", p)?;
        Ok(Request { id: r["request"].as_str().ok_or_else(|| Error::Protocol("no request id".into()))?.to_string() })
    }

    /// Spec 003: the tool providers of the system, `providers` with `id`, `name`, `description`, `tools`.
    pub fn tools_list(&mut self) -> Result<Value> {
        self.call("tools.list", json!({}))
    }

    /// The person's answer to a `tool` event of state `ask`.
    pub fn tool_answer(&mut self, req: &Request, call: &str, allow: bool) -> Result<()> {
        self.call("tool.answer", json!({"request": req.id, "call": call, "allow": allow}))?;
        Ok(())
    }

    pub fn conversation_close(&mut self, conversation: &str) -> Result<()> {
        self.call("conversation.close", json!({"conversation": conversation}))?;
        Ok(())
    }

    /// The caller's own permissions.
    pub fn permission_get(&mut self) -> Result<Value> {
        self.call("permission.get", json!({}))
    }

    /// Settings only (unsandboxed callers): set `use` and/or `background` of `app` to
    /// `allowed`, `refused` or `unasked`.
    pub fn permission_set(&mut self, app: &str, use_: Option<&str>, background: Option<&str>) -> Result<Value> {
        let mut p = json!({"app": app});
        if let Some(u) = use_ {
            p["use"] = json!(u);
        }
        if let Some(b) = background {
            p["background"] = json!(b);
        }
        self.call("permission.set", p)
    }

    /// Settings only: whether requests of `app` may name tools (spec 003 FR-004).
    pub fn permission_set_tools(&mut self, app: &str, state: &str) -> Result<Value> {
        self.call("permission.set", json!({"app": app, "tools": state}))
    }

    /// Settings only: the usage list (FR-005), of one app or all.
    pub fn usage_list(&mut self, app: Option<&str>) -> Result<Value> {
        self.call("usage.list", json!({"app": app}))
    }

    pub fn usage_clear(&mut self, app: Option<&str>) -> Result<()> {
        self.call("usage.clear", json!({"app": app}))?;
        Ok(())
    }

    /// The state of the model installation (FR-028, FR-030), for any app: `state` (`none`,
    /// `downloading`, `verifying`, `installing`, `installed`, `failed`), the `offer` for this
    /// device (name, sizes, source, licence), the `installed` model, `progress` while it works
    /// (`done_bytes`, `total_bytes`) and the `error` (`code`, `message`) of a failure. It works
    /// without a model and does not start the engine.
    pub fn model_state(&mut self) -> Result<Value> {
        self.call("model.state", json!({}))
    }

    /// Every model on offer for this device, the suggested one first.
    pub fn model_catalog(&mut self) -> Result<Value> {
        self.call("model.catalog", json!({}))
    }

    /// The person's own tools only (unsandboxed callers): starts the installation of `model` (the
    /// one on offer when `None`). `accept_license` must be true, and means the person has seen
    /// and accepted the licence of the offer; `license_url` is the licence address that was shown
    /// (the service refuses when the offer changed meanwhile). Returns the state.
    pub fn model_install(
        &mut self,
        model: Option<&str>,
        accept_license: bool,
        license_url: Option<&str>,
    ) -> Result<Value> {
        let mut p = json!({"accept_license": accept_license});
        if let Some(m) = model {
            p["model"] = json!(m);
        }
        if let Some(u) = license_url {
            p["license_url"] = json!(u);
        }
        self.call("model.install", p)
    }

    /// The person's own tools only: stops the installation (what was fetched stays for the next start).
    pub fn model_cancel(&mut self) -> Result<Value> {
        self.call("model.cancel", json!({}))
    }

    /// The person's own tools only: removes the model the service installed, and everything
    /// fetched for an installation.
    pub fn model_remove(&mut self) -> Result<Value> {
        self.call("model.remove", json!({}))
    }
}

/// The pieces of one request. Each item is a piece (`kind`, `index`, ...); `state` events
/// (`loading`, `running`) are skipped, an `error` event is the last item, an `end` event ends
/// the iteration and gives its reason.
pub struct Pieces<'a> {
    c: &'a mut Client,
    id: String,
    done: bool,
    reason: Option<String>,
}

impl Pieces<'_> {
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    /// Stops the request being read.
    pub fn stop(&mut self) -> Result<()> {
        self.c.call("request.stop", json!({"request": self.id}))?;
        Ok(())
    }
}

impl Iterator for Pieces<'_> {
    type Item = Result<Value>;
    fn next(&mut self) -> Option<Result<Value>> {
        if self.done {
            return None;
        }
        loop {
            // the events of other requests of this connection stay queued
            let pos = self.c.events.iter().position(|e| e.request.as_deref() == Some(&self.id));
            let ev = match pos {
                Some(i) => self.c.events.remove(i),
                None => {
                    let v = match self.c.read_line() {
                        Ok(v) => v,
                        Err(e) => {
                            self.done = true;
                            return Some(Err(e));
                        }
                    };
                    if let Some(resp) = self.c.take(v) {
                        let _ = resp; // an answer to a Canceller's stop
                    }
                    continue;
                }
            };
            let ev = ev?;
            match ev.kind.as_str() {
                "piece" => return Some(Ok(ev.body)),
                "end" => {
                    self.done = true;
                    self.reason = ev.body.get("reason").and_then(|r| r.as_str()).map(str::to_string);
                    return None;
                }
                "error" => {
                    self.done = true;
                    return Some(Err(Error::from_json(&ev.body["error"])));
                }
                _ => continue,
            }
        }
    }
}
