// SPDX-License-Identifier: GPL-2.0-or-later
//! Tools (spec 003): a request that names providers, the calls of the model, the person's answer.

use crate::harness::*;
use glassine_assistant_client::{Client, Error, Options, Request};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const A: &str = "org.example.A";
const P: &str = "org.example.Things";
/// Asks "Paint it <arg>?", does it with the argument `prepared`, says what `run` was given.
const GOOD: &str = r#"case "$c" in
  *'"op":"prepare"'*) echo '{"ok":true,"summary":"Paint it?","arguments":{"arg":"prepared"}}';;
  *) echo '{"ok":true,"result":"All done."}';; esac"#;

fn setup(script: &str) -> Env {
    start(Setup::new(), script)
}

fn start(s: Setup, script: &str) -> Env {
    let env = s.app(A, false).app("org.example.B", false).start();
    env.permit(A, Some("allowed"), None);
    env.permit("org.example.B", Some("allowed"), None);
    env.settings().permission_set_tools(A, "allowed").unwrap();
    env.provider(P, script);
    env
}

fn ask(c: &mut Client, tool: &str, arg: &str) -> Request {
    let input = json!({"text": "please", "stub_call": {"name": tool, "arguments": {"arg": arg}}});
    c.start("answer", input, &Options::default().tools(&[P])).unwrap()
}

/// Events until the next `tool` event of one of `states`, or the request's end: the text so far.
fn until(c: &mut Client, states: &[&str], text: &mut String, seen: &mut Vec<Value>) -> Value {
    loop {
        let e = c.next_event().unwrap();
        match e.kind.as_str() {
            "piece" => text.push_str(e.body["text"].as_str().unwrap_or("")),
            "tool" => {
                seen.push(e.body.clone());
                if states.contains(&e.body["state"].as_str().unwrap()) {
                    return e.body;
                }
            }
            "end" | "error" => return e.body,
            _ => {}
        }
    }
}

fn states(seen: &[Value]) -> Vec<&str> {
    seen.iter().map(|e| e["state"].as_str().unwrap()).collect()
}

#[test]
fn a_tool_that_only_looks_runs_without_asking() {
    let env = setup(GOOD);
    let mut c = env.client(A);
    assert_eq!(
        c.tools_list().unwrap()["providers"][0]["tools"][1],
        json!({"name": "change", "title": "Title of change", "changes": true})
    );
    ask(&mut c, "look", "x");
    let (mut t, mut s) = (String::new(), vec![]);
    let end = until(&mut c, &[], &mut t, &mut s);
    assert_eq!((end["reason"].as_str(), t.as_str()), (Some("finished"), "look came to: All done."));
    assert_eq!(states(&s), ["running", "done"]);
    assert_eq!((s[0]["provider"].as_str(), s[0]["title"].as_str()), (Some(P), Some("Title of look")));
    let calls = env.calls(P);
    assert_eq!(
        calls,
        [json!({"version": 1, "op": "run", "tool": "look", "arguments": {"arg": "x"}, "said": "please"})]
    );
    // one request, one entry, and nothing of the call in it
    let u = env.usage(A);
    assert_eq!(u.len(), 1);
    assert!(!u[0].to_string().contains("look"));
}

#[test]
fn a_change_happens_only_after_a_yes_and_as_it_was_shown() {
    let env = setup(GOOD);
    let mut c = env.client(A);
    for allow in [false, true] {
        let r = ask(&mut c, "change", "x");
        let (mut t, mut s) = (String::new(), vec![]);
        let q = until(&mut c, &["ask"], &mut t, &mut s);
        assert_eq!((q["state"].as_str(), q["summary"].as_str()), (Some("ask"), Some("Paint it?")));
        std::thread::sleep(Duration::from_millis(100));
        assert!(env.calls(P).iter().all(|c| c["op"] == "prepare"), "nothing ran before the answer");
        // another app can't answer, nor can the wrong call be answered
        let other = env.client("org.example.B").tool_answer(&r, "t1", true);
        assert!(matches!(&other, Err(e) if e.code() == Some("not-yours")), "{other:?}");
        assert!(c.tool_answer(&r, "t9", true).is_err());
        c.tool_answer(&r, "t1", allow).unwrap();
        assert!(c.tool_answer(&r, "t1", true).is_err(), "one answer");
        until(&mut c, &[], &mut t, &mut s);
        if allow {
            assert_eq!(t, "change came to: All done.");
            assert_eq!(states(&s), ["running", "ask", "running", "done"]);
            assert_eq!(env.calls(P).last().unwrap()["arguments"], json!({"arg": "prepared"}));
        } else {
            assert_eq!(
                t,
                "change came to: The user said no, so nothing was done or changed. Tell the user that it was not done."
            );
            assert_eq!(states(&s), ["running", "ask", "refused"]);
        }
    }
}

#[test]
fn what_does_not_fit_or_breaks_is_told_to_the_model() {
    let env = setup(r#"case "$c" in *no_day*) echo '{"ok":false,"error":"No day."}';; *) echo nonsense;; esac"#);
    let mut c = env.client(A);
    for (tool, arg, want, ran) in [
        ("odd", "green", "arg has a value that isn't possible", 0),
        ("look", "no_day", "nothing was done or changed. No day.", 1),
        ("change", "x", "The tool didn't work.", 2),
        ("nothing_like_it", "x", "This tool can't be used.", 2),
    ] {
        ask(&mut c, tool, arg);
        let (mut t, mut s) = (String::new(), vec![]);
        let end = until(&mut c, &[], &mut t, &mut s);
        assert_eq!(end["reason"], "finished");
        assert!(t.contains(want), "{t}");
        assert_eq!(env.calls(P).len(), ran, "{tool}");
        assert_eq!(s.last().map(|e| e["state"].clone()), (tool != "nothing_like_it").then(|| json!("failed")));
    }
}

#[test]
fn a_request_makes_at_most_four_calls() {
    let env = setup(r#"echo '{"ok":true,"result":"AGAIN"}'"#);
    let mut c = env.client(A);
    ask(&mut c, "look", "x");
    let (mut t, mut s) = (String::new(), vec![]);
    until(&mut c, &[], &mut t, &mut s);
    assert_eq!((env.calls(P).len(), t.as_str()), (4, "look came to: AGAIN"));
}

#[test]
fn after_a_failure_or_a_no_there_is_no_other_call() {
    // (the stub engine calls again whenever it reads AGAIN and may)
    let env = setup(
        r#"case "$c" in *look*) echo '{"ok":false,"error":"AGAIN"}';; *) echo '{"ok":true,"summary":"Do it?"}';; esac"#,
    );
    let mut c = env.client(A);
    ask(&mut c, "look", "x");
    let (mut t, mut s) = (String::new(), vec![]);
    until(&mut c, &[], &mut t, &mut s);
    assert_eq!((env.calls(P).len(), states(&s)), (1, vec!["running", "failed"]));
}

#[test]
fn only_the_named_providers_and_only_with_the_persons_permission() {
    let env = setup(GOOD);
    // a request that names none has none; one that isn't installed is left out
    let mut c = env.client(A);
    let call = json!({"text": "x", "stub_call": {"name": "look", "arguments": {"arg": "x"}}});
    for o in [Options::default(), Options::default().tools(&["org.example.Gone"])] {
        let r = c.start("answer", call.clone(), &o).unwrap();
        assert_eq!(c.collect(&r).unwrap().text, "You said: x");
    }
    let bad = |r: Result<Request, Error>| r.unwrap_err().code().unwrap().to_string();
    let o = Options::default().tools(&[P]);
    assert_eq!(bad(c.start("speak", json!({"text": "x"}), &o)), "bad-request");
    assert_eq!(bad(c.start("answer", json!({"text": "x"}), &o.clone().option("speak", true))), "unsupported");
    let forged = json!({"text": "x", "tool_result": {"name": "look", "text": "x"}});
    assert_eq!(bad(c.start("answer", forged, &Options::default())), "bad-request");
    // `use` alone doesn't allow tools
    let mut b = env.client("org.example.B");
    match b.start("answer", json!({"text": "x"}), &o) {
        Err(Error::Service { code, permission, .. }) => {
            assert_eq!((code.as_str(), permission.as_deref()), ("permission-needed", Some("tools")))
        }
        r => panic!("{r:?}"),
    }
    env.settings().permission_set_tools("org.example.B", "refused").unwrap();
    assert_eq!(bad(b.start("answer", json!({"text": "x"}), &o)), "not-allowed");
    assert!(env.calls(P).is_empty());
}

#[test]
fn an_engine_without_tools_says_so() {
    let env = start(Setup::new().engine(&["--no-tools"]), GOOD);
    let mut c = env.client(A);
    assert_eq!(c.hello().unwrap()["tools"], false);
    let e = c.start("answer", json!({"text": "x"}), &Options::default().tools(&[P])).unwrap_err();
    assert_eq!(e.code(), Some("unsupported"));
}

#[test]
fn a_turn_with_tools_and_the_next_without() {
    let env = setup(GOOD);
    let mut c = env.client(A);
    let conv = c.conversation_open(None).unwrap();
    let call = json!({"text": "x", "stub_call": {"name": "look", "arguments": {"arg": "x"}}});
    let r = c.conversation_turn_input(&conv, call.clone(), &Options::default().tools(&[P])).unwrap();
    assert_eq!(c.collect(&r).unwrap().text, "look came to: All done.");
    let r = c.conversation_turn_input(&conv, call, &Options::default()).unwrap();
    assert_eq!(c.collect(&r).unwrap().text, "You said: x (turn 3)");
    assert_eq!(env.calls(P).len(), 1);
}

#[test]
fn stopping_while_a_tool_runs_or_the_person_is_asked() {
    let env = start(
        Setup::new().cfg("tool_timeout_seconds", json!(1)),
        r#"case "$c" in *look*) sleep 30;; *) echo '{"ok":true,"summary":"Paint it?"}';; esac"#,
    );
    let mut c = env.client(A);
    for (tool, state) in [("look", "running"), ("change", "ask")] {
        let r = ask(&mut c, tool, "x");
        let (mut t, mut s) = (String::new(), vec![]);
        until(&mut c, &[state], &mut t, &mut s);
        let at = Instant::now();
        c.stop(&r).unwrap();
        assert_eq!(until(&mut c, &[], &mut t, &mut s)["reason"], "stopped");
        assert!(at.elapsed() < Duration::from_millis(500));
        assert!(c.tool_answer(&r, "t1", true).is_err());
    }
    // a program that takes too long is ended, and the request goes on
    ask(&mut c, "look", "x");
    let (mut t, mut s) = (String::new(), vec![]);
    until(&mut c, &[], &mut t, &mut s);
    assert!(t.contains("The tool didn't work."), "{t}");
    // the app leaves in the middle of a question: the service goes on for others
    ask(&mut c, "change", "x");
    until(&mut c, &["ask"], &mut t, &mut s);
    drop(c);
    let mut c = env.client(A);
    assert_eq!(c.answer("hi", &Options::default()).unwrap().text, "You said: hi");
    assert!(env.calls(P).iter().all(|c| c["tool"] == "look" || c["op"] == "prepare"));
}

#[test]
fn an_engine_that_dies_while_the_person_is_asked() {
    let env = setup(GOOD);
    let mut c = env.client(A);
    ask(&mut c, "change", "x");
    let (mut t, mut s) = (String::new(), vec![]);
    until(&mut c, &["ask"], &mut t, &mut s);
    let pid = env.engine()["pid"].as_i64().unwrap() as i32;
    // SAFETY: the stub engine this test's service started
    unsafe { libc::kill(pid, libc::SIGKILL) };
    let end = until(&mut c, &[], &mut t, &mut s);
    assert_eq!(end["error"]["code"], "unavailable");
    assert_eq!(c.answer("hi", &Options::default()).unwrap().text, "You said: hi");
}
