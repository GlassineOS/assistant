// SPDX-License-Identifier: GPL-2.0-or-later
//! The service thread against a small fake of the service (one socket, the lines of
//! docs/service.md): the messages the window gets for an answer, a refusal and a stop.

use glassine_assistant_app::service::{spawn, Cmd, Msg};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Mutex;
use std::time::Duration;

/// the socket's place is read from the environment: one test at a time
static ENV: Mutex<()> = Mutex::new(());

fn say(s: &mut UnixStream, v: Value) {
    writeln!(s, "{v}").unwrap();
}

/// Serves one connection: `turn` decides what a conversation turn answers.
fn serve(
    name: &str,
    turn: impl Fn(&mut UnixStream, &mut dyn FnMut() -> Option<Value>, &Value) + Send + 'static,
) -> std::sync::MutexGuard<'static, ()> {
    let guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("gaa-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("glassine-assistant")).unwrap();
    std::env::set_var("XDG_RUNTIME_DIR", &dir);
    let l = UnixListener::bind(dir.join("glassine-assistant/service")).unwrap();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { return };
            let r = BufReader::new(s.try_clone().unwrap());
            let mut lines = r.lines();
            let mut next = || lines.next().and_then(|l| l.ok()).and_then(|l| serde_json::from_str::<Value>(&l).ok());
            while let Some(req) = next() {
                let id = req["id"].clone();
                match req["method"].as_str() {
                    Some("conversation.open") => say(&mut s, json!({"id": id, "result": {"conversation": "c1"}})),
                    Some("conversation.turn") => turn(&mut s, &mut next, &json!({"id": id, "params": req["params"]})),
                    Some("conversation.close") => say(&mut s, json!({"id": id, "result": {}})),
                    _ => say(&mut s, json!({"id": id, "result": {}})),
                }
            }
        }
    });
    guard
}

fn collect(rx: &Receiver<Msg>, until_end: bool) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(m) = rx.recv_timeout(Duration::from_secs(5)) {
        let (s, last) = match m {
            Msg::Connected(_) => ("connected".to_string(), false),
            Msg::Started(r) => (format!("started {}", r.id), false),
            Msg::Loading => ("loading".into(), false),
            Msg::Running => ("running".into(), false),
            Msg::Text(t) => (format!("text {t}"), false),
            Msg::End(r) => (format!("end {r}"), true),
            Msg::Failed { code, permission } => (format!("failed {code:?} {permission:?}"), true),
        };
        out.push(s);
        if last && until_end {
            break;
        }
    }
    out
}

#[test]
fn an_answer_arrives_as_loading_running_and_text() {
    let _g = serve("answer", |s, _, turn| {
        assert_eq!(turn["params"]["conversation"], "c1");
        assert_eq!(turn["params"]["input"]["text"], "Hi there");
        say(s, json!({"id": turn["id"], "result": {"request": "r1", "priority": "foreground"}}));
        say(s, json!({"event": "state", "request": "r1", "state": "loading"}));
        say(s, json!({"event": "state", "request": "r1", "state": "running"}));
        say(s, json!({"event": "piece", "request": "r1", "index": 0, "kind": "text", "text": "Hello wor"}));
        say(s, json!({"event": "piece", "request": "r1", "index": 1, "kind": "audio", "data": ""}));
        say(s, json!({"event": "piece", "request": "r1", "index": 2, "kind": "text", "text": "ld"}));
        say(s, json!({"event": "end", "request": "r1", "reason": "finished", "compute_ms": 3}));
    });
    let (tx, rx) = channel();
    let cmd = spawn(move |m| {
        let _ = tx.send(m);
    });
    cmd.send(Cmd::Ask("Hi there".into())).unwrap();
    assert_eq!(
        collect(&rx, true),
        ["connected", "started r1", "loading", "running", "text Hello wor", "text ld", "end finished"]
    );
}

#[test]
fn a_refusal_of_the_service_is_a_failure_with_its_code() {
    let _g = serve("refused", |s, _, turn| {
        say(s, json!({"id": turn["id"], "error": {"code": "not-enough-memory", "message": "engine words"}}));
    });
    let (tx, rx) = channel();
    let cmd = spawn(move |m| {
        let _ = tx.send(m);
    });
    cmd.send(Cmd::Ask("Hi".into())).unwrap();
    assert_eq!(collect(&rx, true), ["connected", "failed Some(\"not-enough-memory\") None"]);
}

#[test]
fn an_error_after_the_start_is_a_failure_too() {
    let _g = serve("late", |s, _, turn| {
        say(s, json!({"id": turn["id"], "result": {"request": "r1"}}));
        say(s, json!({"event": "error", "request": "r1", "error": {"code": "unavailable", "message": "x"}}));
    });
    let (tx, rx) = channel();
    let cmd = spawn(move |m| {
        let _ = tx.send(m);
    });
    cmd.send(Cmd::Ask("Hi".into())).unwrap();
    assert_eq!(collect(&rx, true), ["connected", "started r1", "failed Some(\"unavailable\") None"]);
}

#[test]
fn stopping_goes_over_the_second_handle_while_the_answer_runs() {
    let _g = serve("stop", |s, next, turn| {
        say(s, json!({"id": turn["id"], "result": {"request": "r1"}}));
        say(s, json!({"event": "piece", "request": "r1", "index": 0, "kind": "text", "text": "Long "}));
        // wait for the stop, then end
        while let Some(req) = next() {
            if req["method"] == "request.stop" {
                assert_eq!(req["params"]["request"], "r1");
                say(s, json!({"id": req["id"], "result": {}}));
                say(s, json!({"event": "end", "request": "r1", "reason": "stopped", "compute_ms": 1}));
                return;
            }
        }
    });
    let (tx, rx) = channel();
    let cmd = spawn(move |m| {
        let _ = tx.send(m);
    });
    cmd.send(Cmd::Ask("Tell a story".into())).unwrap();
    let mut canceller = None;
    let mut request = None;
    let mut seen = Vec::new();
    while let Ok(m) = rx.recv_timeout(Duration::from_secs(5)) {
        match m {
            Msg::Connected(c) => canceller = Some(c),
            Msg::Started(r) => request = Some(r),
            Msg::Text(t) => {
                seen.push(format!("text {t}"));
                canceller.as_mut().unwrap().stop(request.as_ref().unwrap()).unwrap();
            }
            Msg::End(r) => {
                seen.push(format!("end {r}"));
                break;
            }
            _ => panic!("unexpected"),
        }
    }
    assert_eq!(seen, ["text Long ", "end stopped"]);
}
