// SPDX-License-Identifier: GPL-2.0-or-later
//! The test harness: starts the real `glassine-assistant-service` binary on the stub engine,
//! in a temporary session (XDG_RUNTIME_DIR, XDG_CONFIG_HOME, XDG_STATE_HOME) with a fake proc
//! root. Each app of a test has its own socket on which the service takes the caller for the
//! app's fake process (cgroup file, `.flatpak-info` when sandboxed): the `test-hooks` feature,
//! which no release build has. Everything the service decides about who is calling it decides
//! from that fake proc tree through the same code as with the real `/proc`.

#![allow(dead_code)]

use glassine_assistant_client::Client;
use serde_json::{json, Map, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

pub const SERVICE: &str = env!("CARGO_BIN_EXE_glassine-assistant-service");
pub const STUB: &str = env!("CARGO_BIN_EXE_glassine-assistant-engine-stub");
/// The settings app: unsandboxed, may change permissions (FR-003).
pub const SETTINGS: &str = "org.glassine.Settings";
pub const GB: u64 = 1 << 30;

static COUNTER: AtomicU32 = AtomicU32::new(0);

pub struct App {
    pub id: String,
    pub pid: i32,
    pub sandboxed: bool,
    pub socket: PathBuf,
}

pub struct Setup {
    engine_args: Vec<String>,
    config: Map<String, Value>,
    apps: Vec<(String, bool)>,
    system_apps: Vec<String>,
    memory_bytes: u64,
    mem_available: u64,
    manifest: bool,
    installable: bool,
}

impl Setup {
    pub fn new() -> Setup {
        Setup {
            engine_args: vec![],
            config: Map::new(),
            apps: vec![(SETTINGS.into(), false)],
            system_apps: vec![],
            memory_bytes: GB,
            mem_available: 8 * GB,
            manifest: true,
            installable: false,
        }
    }
    pub fn engine(mut self, args: &[&str]) -> Setup {
        self.engine_args = args.iter().map(|s| s.to_string()).collect();
        self
    }
    pub fn cfg(mut self, k: &str, v: Value) -> Setup {
        self.config.insert(k.into(), v);
        self
    }
    /// An app that connects with its own socket; `sandboxed`: a Flatpak sandbox.
    pub fn app(mut self, id: &str, sandboxed: bool) -> Setup {
        self.apps.push((id.into(), sandboxed));
        self
    }
    /// An app of the system itself: `use` without being asked (data/system-apps).
    pub fn system_app(mut self, id: &str) -> Setup {
        self.apps.push((id.into(), false));
        self.system_apps.push(id.into());
        self
    }
    pub fn model_memory(mut self, bytes: u64) -> Setup {
        self.memory_bytes = bytes;
        self
    }
    pub fn mem_available(mut self, bytes: u64) -> Setup {
        self.mem_available = bytes;
        self
    }
    pub fn no_model(mut self) -> Setup {
        self.manifest = false;
        self
    }
    /// No model, and the service installs one into `models/` of the test's directory from the
    /// catalog the test writes with [`Env::write_catalog`] (the architecture `testarch`).
    pub fn installable(mut self) -> Setup {
        self.manifest = false;
        self.installable = true;
        self
    }

    pub fn start(self) -> Env {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        // short: a unix socket path is at most 107 bytes
        let dir = std::env::temp_dir().join(format!("gas-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let run = dir.join("run");
        fs::create_dir_all(run.join("glassine-assistant")).unwrap();
        let proc = dir.join("proc");
        let mut apps = Vec::new();
        let mut test_sockets = Map::new();
        for (i, (id, sandboxed)) in self.apps.iter().enumerate() {
            let pid = 1000 + i as i32;
            let d = proc.join(pid.to_string());
            fs::create_dir_all(d.join("root")).unwrap();
            fs::write(d.join("cgroup"), cgroup_text(id, false)).unwrap();
            if *sandboxed {
                fs::write(d.join("root/.flatpak-info"), format!("[Application]\nname={id}\nruntime=runtime/x\n"))
                    .unwrap();
            }
            let socket = run.join(format!("glassine-assistant/app{i}.sock"));
            test_sockets.insert(socket.to_string_lossy().into_owned(), json!(pid));
            apps.push(App { id: id.clone(), pid, sandboxed: *sandboxed, socket });
        }
        if self.manifest {
            fs::write(dir.join("model.json"), json!({"memory_bytes": self.memory_bytes}).to_string()).unwrap();
        }
        fs::write(dir.join("system-apps"), self.system_apps.join("\n")).unwrap();
        let meminfo = dir.join("meminfo");
        write_meminfo(&meminfo, self.mem_available);
        let mut engine = vec![json!(STUB)];
        engine.extend(self.engine_args.iter().map(|a| json!(a)));
        let mut cfg = json!({
            "engine_command": engine,
            "model_manifest": dir.join("model.json"),
            "system_apps_file": dir.join("system-apps"),
            "tools_dir": dir.join("tools"),
            "meminfo": meminfo,
            "psi": dir.join("no-psi"),
            "memory_margin_mb": 1,
            "low_memory_mb": 1,
            "idle_seconds": 600,
            "service_idle_seconds": 600,
            "poll_seconds": 0.1,
            "step_grace_seconds": 1,
            "proc_root": proc,
            "test_sockets": test_sockets,
        });
        if self.installable {
            cfg["model_manifest"] = json!(dir.join("models/model.json"));
            cfg["catalog_files"] = json!([dir.join("models.json")]);
            cfg["catalog_dirs"] = json!([]);
            cfg["catalog_arch"] = json!("testarch");
            cfg["cpu_sysfs"] = json!(dir.join("no-cpu"));
        }
        for (k, v) in self.config {
            cfg[k] = v;
        }
        fs::write(dir.join("config.json"), cfg.to_string()).unwrap();
        let main = run.join("glassine-assistant/service");
        let child = Command::new(SERVICE)
            .args(["--no-bus", "--socket"])
            .arg(&main)
            .arg("--config")
            .arg(dir.join("config.json"))
            .env("XDG_RUNTIME_DIR", &run)
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("XDG_STATE_HOME", dir.join("state"))
            .env("HOME", &dir)
            .stdin(Stdio::null())
            .spawn()
            .expect("start the service");
        let env = Env { dir, apps, child: Some(child), main, meminfo };
        let end = Instant::now() + Duration::from_secs(10);
        for s in env.apps.iter().map(|a| &a.socket).chain([&env.main]) {
            while UnixStream::connect(s).is_err() {
                assert!(Instant::now() < end, "the service did not come up: {}", s.display());
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        env
    }
}

pub fn cgroup_text(app: &str, background: bool) -> String {
    let outer = if background { "/glassine-bg" } else { "/glassine-fg" };
    format!("0::/user.slice/user-1000.slice/user@1000.service/app.slice{outer}/app-glassine-{app}-4242.scope\n")
}

fn write_meminfo(p: &Path, available: u64) {
    fs::write(p, format!("MemTotal: 16777216 kB\nMemAvailable: {} kB\n", available / 1024)).unwrap();
}

pub struct Env {
    pub dir: PathBuf,
    pub apps: Vec<App>,
    child: Option<Child>,
    pub main: PathBuf,
    meminfo: PathBuf,
}

impl Drop for Env {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        // the engine child ends with its stdin; give it a moment, then the directory goes
        std::thread::sleep(Duration::from_millis(20));
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Env {
    fn app(&self, id: &str) -> &App {
        self.apps.iter().find(|a| a.id == id).unwrap_or_else(|| panic!("no app {id} in this test"))
    }

    /// A connection of the app `id`, with a read timeout so a bug fails a test instead of hanging it.
    pub fn client(&self, id: &str) -> Client {
        let c = Client::connect_to(&self.app(id).socket).unwrap();
        c.set_timeout(Some(Duration::from_secs(20))).unwrap();
        c
    }

    pub fn raw(&self, id: &str) -> Raw {
        Raw::connect(&self.app(id).socket)
    }

    pub fn settings(&self) -> Client {
        self.client(SETTINGS)
    }

    /// The person's choice in Settings (through the service, as Settings does it).
    pub fn permit(&self, app: &str, use_: Option<&str>, background: Option<&str>) {
        self.settings().permission_set(app, use_, background).unwrap();
    }

    /// The background manager moves the app's process into its background group, or back.
    pub fn set_background(&self, app: &str, background: bool) {
        let p = self.dir.join("proc").join(self.app(app).pid.to_string()).join("cgroup");
        fs::write(p, cgroup_text(app, background)).unwrap();
    }

    pub fn set_mem_available(&self, bytes: u64) {
        write_meminfo(&self.meminfo, bytes);
    }

    /// A provider of three tools (spec 003), its program a shell script that gets the call on stdin
    /// and keeps every call in `<id>.calls`: `look`, `change` (asked for), `odd` (takes a colour).
    pub fn provider(&self, id: &str, script: &str) {
        let d = self.dir.join("tools");
        fs::create_dir_all(&d).unwrap();
        let sh = format!("read -r c; echo \"$c\" >> '{}'; {script}", self.calls_file(id).display());
        let tool = |name: &str, changes: bool, arg: Value| {
            json!({"name": name, "title": format!("Title of {name}"), "description": "d", "changes": changes,
                   "parameters": {"type": "object", "properties": {"arg": arg}, "required": ["arg"]}})
        };
        let v = json!({"version": 1, "id": id, "name": "Things", "description": "d", "command": ["/bin/sh", "-c", sh],
            "tools": [tool("look", false, json!({"type": "string"})), tool("change", true, json!({"type": "string"})),
                      tool("odd", false, json!({"type": "string", "enum": ["red", "blue"]}))]});
        fs::write(d.join(format!("{id}.json")), v.to_string()).unwrap();
    }

    fn calls_file(&self, id: &str) -> PathBuf {
        self.dir.join("tools").join(format!("{id}.calls"))
    }

    /// Every call the provider's program was given.
    pub fn calls(&self, id: &str) -> Vec<Value> {
        let t = fs::read_to_string(self.calls_file(id)).unwrap_or_default();
        t.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// `engine` of the service's `status`.
    pub fn engine(&self) -> Value {
        self.settings().call("status", json!({})).unwrap()["engine"].clone()
    }

    pub fn usage(&self, app: &str) -> Vec<Value> {
        self.settings().usage_list(Some(app)).unwrap()["entries"].as_array().unwrap().clone()
    }

    /// Has the service process left (it does after `service_idle_seconds` with nothing to do)?
    pub fn service_exited(&mut self) -> bool {
        self.child.as_mut().map_or(true, |c| matches!(c.try_wait(), Ok(Some(_))))
    }

    pub fn write_catalog(&self, catalog: Value) {
        fs::write(self.dir.join("models.json"), catalog.to_string()).unwrap();
    }

    pub fn permissions_file(&self) -> PathBuf {
        self.dir.join("config/glassine/assistant-apps.json")
    }
}

pub fn wait_until(what: &str, secs: f64, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Is the process alive (not a zombie that was reaped: the service reaps its engine).
pub fn alive(pid: i64) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
        && fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "))
}

/// A connection that speaks lines by hand, keeping every line it saw (for the schema tests).
pub struct Raw {
    r: BufReader<UnixStream>,
    w: UnixStream,
    pub seen: Vec<(bool, Value)>,
}

impl Raw {
    pub fn connect(path: &Path) -> Raw {
        let s = UnixStream::connect(path).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        Raw { r: BufReader::new(s.try_clone().unwrap()), w: s, seen: Vec::new() }
    }
    pub fn send(&mut self, v: Value) {
        writeln!(self.w, "{v}").unwrap();
        self.seen.push((true, v));
    }
    pub fn line(&mut self) -> Value {
        let mut l = String::new();
        self.r.read_line(&mut l).unwrap();
        let v: Value = serde_json::from_str(&l).expect("a JSON line");
        self.seen.push((false, v.clone()));
        v
    }
    /// The response to `id`; events before it are kept in `seen`.
    pub fn call(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"id": id, "method": method, "params": params}));
        loop {
            let v = self.line();
            if v.get("event").is_none() {
                assert_eq!(v["id"], json!(id));
                return v;
            }
        }
    }
    /// Lines until the `end` or `error` event of `request`.
    pub fn until_end(&mut self, request: &str) {
        loop {
            let v = self.line();
            if v["request"] == request && (v["event"] == "end" || v["event"] == "error") {
                return;
            }
        }
    }
}
