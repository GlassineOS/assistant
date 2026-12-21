// SPDX-License-Identifier: GPL-2.0-or-later
//! The engine process (docs/engine.md): a child program that speaks lines of JSON on its
//! stdin and stdout. The front sends one message at a time and waits for its reply, so a
//! reader thread per engine hands every line back to the core as a message.

use crate::core::Msg;
use serde_json::Value;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// The longest line an engine may send (an audio piece in base64).
const MAX_ENGINE_LINE: usize = 128 << 20;

pub struct EngineProc {
    child: Child,
    stdin: Option<ChildStdin>,
    pub pid: u32,
}

pub enum EngineLine {
    Line(Value),
    /// the engine's output ended (it exited, or sent something that isn't a message)
    Eof,
}

impl EngineProc {
    pub fn spawn(cmd: &[String], manifest: &std::path::Path, gen: u64, tx: Sender<Msg>) -> io::Result<EngineProc> {
        let mut c = Command::new(&cmd[0]);
        // the manifest the service goes by is the engine's too (an `--manifest` in `cmd` wins)
        c.args(&cmd[1..])
            .env("GLASSINE_ASSISTANT_MODEL_MANIFEST", manifest)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        unsafe {
            // the service blocks its signals to take them on one thread; the engine gets
            // the default mask back
            c.pre_exec(|| {
                let mut set: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut set);
                libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
                Ok(())
            });
        }
        let mut child = c.spawn()?;
        let stdin = child.stdin.take();
        let out = child.stdout.take().ok_or_else(|| io::Error::other("no stdout"))?;
        let pid = child.id();
        std::thread::spawn(move || {
            let mut r = BufReader::new(out);
            loop {
                let mut line = Vec::new();
                match read_line_capped(&mut r, &mut line, MAX_ENGINE_LINE) {
                    Ok(true) => match serde_json::from_slice::<Value>(&line) {
                        Ok(v) if v.is_object() => {
                            if tx.send(Msg::Engine(gen, EngineLine::Line(v))).is_err() {
                                return;
                            }
                        }
                        _ => break,
                    },
                    _ => break,
                }
            }
            let _ = tx.send(Msg::Engine(gen, EngineLine::Eof));
        });
        Ok(EngineProc { child, stdin, pid })
    }

    pub fn send(&mut self, v: &Value) -> io::Result<()> {
        let s = self.stdin.as_mut().ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "closed"))?;
        let mut line = serde_json::to_vec(v).unwrap_or_default();
        line.push(b'\n');
        s.write_all(&line)?;
        s.flush()
    }

    /// Ends the engine: closes its input (it leaves on that), and kills it if it does not
    /// within `grace`. Returns at once; a thread reaps the process.
    pub fn release(mut self, grace: Duration) {
        self.stdin = None;
        std::thread::spawn(move || {
            let end = Instant::now() + grace;
            loop {
                match self.child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
                    _ => {
                        let _ = self.child.kill();
                        let _ = self.child.wait();
                        return;
                    }
                }
            }
        });
    }

    /// Kills the engine now and reaps it.
    pub fn kill(mut self) {
        self.stdin = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Reads one line (without its newline) into `buf`; at most `cap` bytes. `Ok(false)` at end
/// of input; an `Err` for a line longer than `cap` (the rest of it is not consumed).
pub fn read_line_capped<R: BufRead>(r: &mut R, buf: &mut Vec<u8>, cap: usize) -> io::Result<bool> {
    buf.clear();
    loop {
        let (done, used) = {
            let avail = match r.fill_buf() {
                Ok(a) => a,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if avail.is_empty() {
                return Ok(!buf.is_empty());
            }
            match avail.iter().position(|b| *b == b'\n') {
                Some(i) => {
                    buf.extend_from_slice(&avail[..i]);
                    (true, i + 1)
                }
                None => {
                    buf.extend_from_slice(avail);
                    (false, avail.len())
                }
            }
        };
        r.consume(used);
        if buf.len() > cap {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
        }
        if done {
            return Ok(true);
        }
    }
}
