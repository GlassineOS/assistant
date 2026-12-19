// SPDX-License-Identifier: GPL-2.0-or-later
//! The socket (FR-001, FR-002, FR-009): `$XDG_RUNTIME_DIR/glassine-assistant/service`, JSON
//! lines. A thread per client reads its lines and a writer thread writes its answers; the
//! core does everything in between.

use crate::config::Config;
use crate::core::{Core, Msg};
use crate::ident;
use crate::proto::{response, ConnTx, Fail};
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

pub fn default_socket() -> Option<PathBuf> {
    let run = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty())?;
    Some(PathBuf::from(run).join("glassine-assistant/service"))
}

/// Binds the service socket: its directory 0700, the socket 0600. `Ok(None)` when another
/// service already answers there.
pub fn bind(path: &Path) -> io::Result<Option<UnixListener>> {
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    if UnixStream::connect(path).is_ok() {
        return Ok(None);
    }
    let _ = std::fs::remove_file(path);
    let l = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(Some(l))
}

enum Line {
    Eof,
    Request(Vec<u8>),
    TooLong,
}

/// One line of at most `cap` bytes; a longer one is skipped to its end.
fn read_request<R: BufRead>(r: &mut R, cap: usize) -> io::Result<Line> {
    let mut buf = Vec::new();
    let mut too_long = false;
    loop {
        let (done, used) = {
            let avail = match r.fill_buf() {
                Ok(a) => a,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if avail.is_empty() {
                return Ok(if too_long {
                    Line::TooLong
                } else if buf.is_empty() {
                    Line::Eof
                } else {
                    Line::Request(buf)
                });
            }
            let (chunk, done) = match avail.iter().position(|b| *b == b'\n') {
                Some(i) => (&avail[..i], true),
                None => (avail, false),
            };
            if !too_long {
                if buf.len() + chunk.len() > cap {
                    too_long = true;
                    buf = Vec::new();
                } else {
                    buf.extend_from_slice(chunk);
                }
            }
            (done, if done { chunk.len() + 1 } else { chunk.len() })
        };
        r.consume(used);
        if done {
            return Ok(if too_long { Line::TooLong } else { Line::Request(buf) });
        }
    }
}

struct Shared {
    core: Sender<Msg>,
    proc_root: PathBuf,
    max_request_bytes: usize,
    next_conn: AtomicU64,
    stop: AtomicBool,
}

fn serve_conn(sh: Arc<Shared>, stream: UnixStream, fake_pid: Option<i32>) {
    let (pid, uid) = match ident::peer_cred(stream.as_raw_fd()) {
        Ok(c) => c,
        Err(_) => return,
    };
    // FR-001: only the person's own session
    if uid != unsafe { libc::geteuid() } {
        return;
    }
    let pid = fake_pid.unwrap_or(pid);
    let id = ident::identity(&sh.proc_root, pid);
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let app = match &id.app {
        Some(a) => a.clone(),
        None => {
            // no app id: refused, whatever it asks
            if let Ok(Line::Request(l)) = read_request(&mut reader, 1 << 20) {
                let rid =
                    serde_json::from_slice::<Value>(&l).ok().and_then(|v| v.get("id").cloned()).unwrap_or(Value::Null);
                let f = Fail::new("unknown-caller", "the system can't tell which app this is");
                let mut s = &stream;
                let _ = writeln!(s, "{}", response(&rid, &Err(f)));
            }
            return;
        }
    };
    let conn = sh.next_conn.fetch_add(1, Ordering::SeqCst);
    let (wtx, wrx) = channel::<String>();
    let pending = Arc::new(AtomicUsize::new(0));
    let ctx = ConnTx { tx: wtx, pending: pending.clone() };
    {
        let mut w = match stream.try_clone() {
            Ok(w) => w,
            Err(_) => return,
        };
        let p2 = pending;
        let killer = stream.try_clone().ok();
        std::thread::spawn(move || {
            for line in wrx {
                let ok = w.write_all(line.as_bytes()).and_then(|_| w.write_all(b"\n")).and_then(|_| w.flush()).is_ok();
                p2.fetch_sub(1, Ordering::SeqCst);
                if !ok {
                    if let Some(k) = &killer {
                        let _ = k.shutdown(std::net::Shutdown::Both);
                    }
                    break;
                }
            }
        });
    }
    if sh.core.send(Msg::Open { conn, app, sandboxed: id.sandboxed, tx: ctx }).is_err() {
        return;
    }
    loop {
        match read_request(&mut reader, sh.max_request_bytes) {
            Ok(Line::Request(l)) => {
                let v: Result<Value, _> = serde_json::from_slice(&l);
                let m = match v {
                    Ok(v) if v.is_object() && v.get("method").is_some_and(|m| m.is_string()) => {
                        let front = ident::in_front(ident::read_cgroup(&sh.proc_root, pid).as_deref());
                        Msg::Request { conn, front, bytes: l.len(), msg: v }
                    }
                    Ok(v) => Msg::Bad {
                        conn,
                        id: v.get("id").cloned().unwrap_or(Value::Null),
                        fail: Fail::bad("a request is an object with a method"),
                    },
                    Err(_) => Msg::Bad { conn, id: Value::Null, fail: Fail::bad("not a JSON line") },
                };
                if sh.core.send(m).is_err() {
                    return;
                }
            }
            Ok(Line::TooLong) => {
                let f = Fail::new("too-large", "the request is larger than the system takes");
                if sh.core.send(Msg::Bad { conn, id: Value::Null, fail: f }).is_err() {
                    return;
                }
            }
            Ok(Line::Eof) | Err(_) => break,
        }
    }
    let _ = sh.core.send(Msg::Close(conn));
}

fn accept_loop(sh: Arc<Shared>, l: UnixListener, fake_pid: Option<i32>) {
    for s in l.incoming() {
        if sh.stop.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(s) = s {
            let sh = sh.clone();
            std::thread::spawn(move || serve_conn(sh, s, fake_pid));
        }
    }
}

/// A running service. Dropping it does not stop it; [`Handle::shutdown`] does.
pub struct Handle {
    sh: Arc<Shared>,
    paths: Vec<PathBuf>,
    core: Option<JoinHandle<()>>,
}

impl Handle {
    /// Another socket whose callers are all taken for process `fake_pid` of the proc root
    /// (tests give each app of a test its own process directory). Test builds only: the
    /// release service has no way to take a caller for anyone but itself (FR-001).
    #[cfg(feature = "test-hooks")]
    pub fn listen_as(&mut self, path: &Path, fake_pid: i32) -> io::Result<()> {
        let l = bind(path)?.ok_or_else(|| io::Error::new(io::ErrorKind::AddrInUse, "in use"))?;
        self.paths.push(path.to_path_buf());
        let sh = self.sh.clone();
        std::thread::spawn(move || accept_loop(sh, l, Some(fake_pid)));
        Ok(())
    }

    pub fn shutdown(&mut self) {
        self.sh.stop.store(true, Ordering::SeqCst);
        let _ = self.sh.core.send(Msg::Shutdown);
        for p in &self.paths {
            let _ = UnixStream::connect(p); // wakes the accept loop
            let _ = std::fs::remove_file(p);
        }
        if let Some(j) = self.core.take() {
            let _ = j.join();
        }
    }

    /// Waits until the service leaves by itself (idle, or a signal sent `Shutdown`).
    pub fn wait(&mut self) {
        if let Some(j) = self.core.take() {
            let _ = j.join();
        }
        self.sh.stop.store(true, Ordering::SeqCst);
        for p in &self.paths {
            let _ = std::fs::remove_file(p); // the socket only: its directory may be bound into a sandbox
        }
    }

    pub fn sender(&self) -> Sender<Msg> {
        self.sh.core.clone()
    }
}

/// Starts the service on `socket`. In every build the callers of `socket` are the processes the
/// operating system says they are. `Ok(None)`: another service answers there.
pub fn start(cfg: Config, socket: &Path) -> io::Result<Option<Handle>> {
    let l = match bind(socket)? {
        Some(l) => l,
        None => return Ok(None),
    };
    #[cfg(feature = "test-hooks")]
    let test_sockets = cfg.test_sockets.clone();
    let (tx, rx) = channel();
    let sh = Arc::new(Shared {
        core: tx.clone(),
        proc_root: cfg.proc_root.clone(),
        max_request_bytes: cfg.max_request_bytes,
        next_conn: AtomicU64::new(1),
        stop: AtomicBool::new(false),
    });
    let core = Core::new(cfg, rx, tx);
    let j = std::thread::spawn(move || core.run());
    let sh2 = sh.clone();
    std::thread::spawn(move || accept_loop(sh2, l, None));
    #[allow(unused_mut)]
    let mut handle = Handle { sh, paths: vec![socket.to_path_buf()], core: Some(j) };
    #[cfg(feature = "test-hooks")]
    for (path, pid) in test_sockets {
        handle.listen_as(&path, pid)?;
    }
    Ok(Some(handle))
}

pub fn ready_line() -> Value {
    json!({"event": "ready"})
}
