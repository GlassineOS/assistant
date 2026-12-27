// SPDX-License-Identifier: GPL-2.0-or-later
//! Who is calling and what they may do: FR-001 to FR-008, Acceptance 1 to 3 and 9.

use crate::harness::*;
use crate::{sample, CAPABILITIES};
use glassine_assistant_client::{Error, Options};
use serde_json::json;
use std::time::{Duration, Instant};

// An answer with `speak` is one request whose text and audio pieces come interleaved, in the
// order the engine made them (docs/service.md, "Speech with an answer"): the audio is not held
// back until the text is over.
#[test]
fn an_answer_with_speech_delivers_text_and_audio_interleaved() {
    let env = Setup::new().app("org.example.Boxed", true).start();
    env.permit("org.example.Boxed", Some("allowed"), None);
    let mut c = env.client("org.example.Boxed");
    let r = c
        .start(
            "answer",
            json!({"text": "one two three four five six seven eight"}),
            &Options::default().option("speak", true),
        )
        .unwrap();
    let mut kinds = Vec::new();
    loop {
        let e = c.next_event().unwrap();
        match e.kind.as_str() {
            "piece" => kinds.push(e.body["kind"].as_str().unwrap().to_string()),
            "end" => break,
            _ => {}
        }
    }
    let _ = r;
    let first_audio = kinds.iter().position(|k| k == "audio").expect("audio");
    let last_text = kinds.iter().rposition(|k| k == "text").expect("text");
    assert!(first_audio < last_text, "audio starts before the text is over: {kinds:?}");
    assert!(kinds.iter().filter(|k| *k == "audio").count() > 1, "{kinds:?}");
}

// Acceptance: a sandboxed test app with only the documented permission gets an answer, a
// transcription, a spoken sentence and a description through the client library (FR-002,
// FR-012). "Only the documented permission": it reaches the socket, and the person has
// allowed it; nothing else is given to it.
#[test]
fn a_sandboxed_app_gets_every_capability() {
    let env = Setup::new().app("org.example.Boxed", true).start();
    env.permit("org.example.Boxed", Some("allowed"), None);
    let mut c = env.client("org.example.Boxed");

    let h = c.hello().unwrap();
    assert_eq!(h["version"], 1);
    assert_eq!(h["app"], "org.example.Boxed");
    assert_eq!(h["sandboxed"], true);
    assert_eq!(h["permissions"], json!({"use": "allowed", "background": "unasked", "tools": "unasked"}));
    assert_eq!(h["capabilities"].as_array().unwrap().len(), 5);
    assert!(h["languages"].as_array().unwrap().iter().any(|l| l["code"] == "de"));
    assert!(h["voices"].as_array().unwrap().iter().any(|v| v["fast"] == true));

    let a = c.answer("hello there", &Options::default()).unwrap();
    assert_eq!((a.text.as_str(), a.reason.as_str()), ("You said: hello there", "finished"));

    // 12 bytes of audio
    let t = c.transcribe("wav", &[7u8; 12], &Options::default()).unwrap();
    assert_eq!(t.text, "transcript of 12 bytes");

    let s = c.speak("Eins. Zwei.", &Options::default()).unwrap();
    let said: Vec<&str> = s.audio.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(said, ["Eins.", "Zwei."]);
    assert!(s.audio.iter().all(|(_, d)| !d.is_empty()));

    let d = c.describe("png", &[1u8; 6], &Options::default().option("question", "what?")).unwrap();
    assert_eq!(d.text, "An image of 6 bytes. Question: what?");

    // the person's tools are not for a sandboxed app
    for (m, p) in [
        ("permission.set", json!({"app": "org.example.Boxed", "use": "allowed"})),
        ("permission.list", json!({})),
        ("usage.list", json!({})),
        ("usage.clear", json!({})),
    ] {
        let e = c.call(m, p).unwrap_err();
        assert_eq!(e.code(), Some("not-allowed"), "{m}");
    }
}

// FR-008, Acceptance: an app claiming another app's name can't see, continue or stop that
// app's requests. The name an app gives is a label; the service never reads it.
#[test]
fn a_claimed_name_gives_no_access_to_another_apps_requests() {
    let (a, b) = ("org.example.A", "org.example.B");
    let env = Setup::new().engine(&["--step-ms", "20"]).app(a, true).app(b, true).start();
    env.permit(a, Some("allowed"), None);
    env.permit(b, Some("allowed"), None);
    let mut ca = env.client(a);
    let mut cb = env.client(b);

    let long = ca.start("answer", json!({"text": "x", "stub_words": 20}), &Options::default()).unwrap();
    let conv = ca.conversation_open(Some("be brief")).unwrap();

    // B says it is A in every field there is
    let mut raw = env.raw(b);
    let hello = raw.call(1, "hello", json!({"app": a, "name": a, "label": a}));
    assert_eq!(hello["result"]["app"], b);
    raw.send(
        json!({"id": 2, "app": a, "method": "request.stop", "params": {"app": a, "request": long.id, "label": a}}),
    );
    let r = loop {
        let v = raw.line();
        if v.get("id").is_some() {
            break v;
        }
    };
    assert_eq!(r["error"]["code"], "not-yours");
    assert_eq!(
        raw.call(3, "permission.get", json!({"app": a}))["result"],
        json!({"use": "allowed", "background": "unasked", "tools": "unasked"})
    );

    // not stop, not input, not continue, not close A's conversation; an unknown id looks the same
    let nobody = cb.call("request.stop", json!({"request": "r999"})).unwrap_err();
    let stop = cb.call("request.stop", json!({"request": long.id})).unwrap_err();
    assert_eq!(stop.code(), Some("not-yours"));
    assert_eq!(stop.to_string().replace(&long.id, "X"), nobody.to_string().replace("r999", "X"));
    let input = cb.call("request.input", json!({"request": long.id, "audio": "AAAA"})).unwrap_err();
    assert_eq!(input.code(), Some("not-yours"));
    let turn = cb.call("conversation.turn", json!({"conversation": conv, "input": {"text": "hi"}})).unwrap_err();
    assert_eq!(turn.code(), Some("not-yours"));
    let close = cb.call("conversation.close", json!({"conversation": conv})).unwrap_err();
    assert_eq!(close.code(), Some("not-yours"));

    // B hears nothing of A's request, and A's request is untouched: it completes in full
    let out = ca.collect(&long).unwrap();
    assert_eq!(out.reason, "finished");
    assert_eq!(out.text.split(' ').count(), 20);
    assert!(raw.seen.iter().all(|(_, v)| v["request"] != long.id.as_str() || v.get("error").is_some()));
    // A's conversation still works for A
    let t = ca.conversation_turn(&conv, "again", &Options::default()).unwrap();
    assert!(ca.collect(&t).unwrap().text.contains("turn 1"));
    // each app's usage is its own
    assert!(env.usage(b).is_empty());
    assert_eq!(env.usage(a).len(), 2);
}

fn denied(e: Error) -> (String, Option<String>, Option<String>) {
    match e {
        Error::Service { code, permission, state, .. } => (code, permission, state),
        other => panic!("not a refusal: {other}"),
    }
}

// FR-003, FR-004, Acceptance: an app the person refused, a third-party app never asked, and a
// background request without background permission each get their distinct refusal, for every
// capability. The engine is never started for any of them.
#[test]
fn every_refusal_is_distinct_for_every_capability() {
    let asked = {
        let n = std::process::id();
        std::env::temp_dir().join(format!("gas-asked-{n}"))
    };
    let _ = std::fs::remove_file(&asked);
    let script = format!("sleep 0.5; echo \"$1 $2\" >> {}", asked.display());
    let env = Setup::new()
        .app("org.example.Refused", false)
        .app("org.example.Never", false)
        .app("org.example.BgUnasked", false)
        .app("org.example.BgRefused", true)
        .cfg("ask_command", json!(["/bin/sh", "-c", script, "sh"]))
        .start();
    env.permit("org.example.Refused", Some("refused"), None);
    env.permit("org.example.BgUnasked", Some("allowed"), None);
    env.permit("org.example.BgRefused", Some("allowed"), Some("refused"));
    env.set_background("org.example.BgUnasked", true);
    env.set_background("org.example.BgRefused", true);

    let cases = [
        ("org.example.Refused", ("not-allowed", "use", "refused")),
        ("org.example.Never", ("permission-needed", "use", "unasked")),
        ("org.example.BgUnasked", ("permission-needed", "background", "unasked")),
        ("org.example.BgRefused", ("not-allowed", "background", "refused")),
    ];
    for (app, (code, perm, state)) in cases {
        let mut c = env.client(app);
        for cap in CAPABILITIES {
            let (input, o) = sample(cap);
            let t = Instant::now();
            let e = c.start(cap, input, &o).unwrap_err();
            let got = denied(e);
            assert_eq!(got, (code.to_string(), Some(perm.to_string()), Some(state.to_string())), "{app} {cap}");
            // the prompt is asked for, never waited for
            assert!(t.elapsed() < Duration::from_millis(400), "{app} {cap} was held back");
        }
        // a conversation is a use as well
        let e = denied(c.conversation_open(None).unwrap_err());
        assert_eq!(e.0, code, "{app} conversation");
        // a started request is not needed to learn one's own state
        let p = c.permission_get().unwrap();
        assert!(p["use"].is_string() && p["background"].is_string());
    }
    // nothing was computed, nothing was loaded
    let e = env.engine();
    assert_eq!((e["starts"].as_u64(), e["loads"].as_u64()), (Some(0), Some(0)));

    // the person is asked once for the app never asked, for `use`, and not for the others
    wait_until("the prompt ran", 5.0, || asked.exists());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(std::fs::read_to_string(&asked).unwrap(), "org.example.Never use\n");
    let _ = std::fs::remove_file(&asked);

    // the person says yes in Settings: the same app now gets its answer
    env.permit("org.example.Never", Some("allowed"), None);
    let mut c = env.client("org.example.Never");
    assert_eq!(c.answer("hi", &Options::default()).unwrap().reason, "finished");
    // and bringing a background app to the front lets it ask with `use` alone
    env.set_background("org.example.BgUnasked", false);
    let mut c = env.client("org.example.BgUnasked");
    assert_eq!(c.answer("hi", &Options::default()).unwrap().reason, "finished");
    // turning background on lets it work while hidden
    env.set_background("org.example.BgUnasked", true);
    env.permit("org.example.BgUnasked", None, Some("allowed"));
    let r = c.start("answer", json!({"text": "hi"}), &Options::default()).unwrap();
    assert_eq!(c.collect(&r).unwrap().reason, "finished");
    // and a refusal that is taken back
    env.permit("org.example.Refused", Some("unasked"), None);
    let e = denied(
        env.client("org.example.Refused").start("answer", json!({"text": "x"}), &Options::default()).unwrap_err(),
    );
    assert_eq!(e.2.as_deref(), Some("unasked"));
}

// FR-003: the system's own apps have `use` without being asked, and never background.
#[test]
fn system_apps_may_use_without_being_asked() {
    let env = Setup::new().system_app("org.glassine.Keyboard").start();
    let mut c = env.client("org.glassine.Keyboard");
    assert_eq!(
        c.hello().unwrap()["permissions"],
        json!({"use": "allowed", "background": "unasked", "tools": "unasked"})
    );
    assert_eq!(c.answer("hi", &Options::default()).unwrap().reason, "finished");
    env.set_background("org.glassine.Keyboard", true);
    let e = denied(c.start("answer", json!({"text": "hi"}), &Options::default()).unwrap_err());
    assert_eq!(e, ("permission-needed".into(), Some("background".into()), Some("unasked".into())));
    // the person can take it away
    env.set_background("org.glassine.Keyboard", false);
    env.permit("org.glassine.Keyboard", Some("refused"), None);
    let e = denied(c.start("answer", json!({"text": "hi"}), &Options::default()).unwrap_err());
    assert_eq!(e, ("not-allowed".into(), Some("use".into()), Some("refused".into())));
}

// FR-001: a caller the system can't place is refused; an app can lower its priority, never raise it.
#[test]
fn unknown_callers_are_refused_and_priority_only_goes_down() {
    let env = Setup::new().app("org.example.A", false).start();
    // the main socket: the caller is this test process, which has no record in the fake proc root
    let mut raw = Raw::connect(&env.main);
    let r = raw.call(1, "hello", json!({}));
    assert_eq!(r["error"]["code"], "unknown-caller");

    env.permit("org.example.A", Some("allowed"), Some("allowed"));
    let mut c = env.client("org.example.A");
    let fg = c.call("request.start", json!({"capability": "answer", "input": {"text": "x"}})).unwrap();
    assert_eq!(fg["priority"], "foreground");
    let bg = c
        .call("request.start", json!({"capability": "answer", "input": {"text": "x"}, "priority": "background"}))
        .unwrap();
    assert_eq!(bg["priority"], "background");
    // in the background group the app can't claim the front
    env.set_background("org.example.A", true);
    let r = c
        .call("request.start", json!({"capability": "answer", "input": {"text": "x"}, "priority": "foreground"}))
        .unwrap();
    assert_eq!(r["priority"], "background");
    for id in [fg["request"].clone(), bg["request"].clone(), r["request"].clone()] {
        c.collect(&glassine_assistant_client::Request { id: id.as_str().unwrap().into() }).unwrap();
    }
}

// FR-005, FR-007, Acceptance: a private request leaves no usage entry; others leave only the
// app, the capability, when and how long.
#[test]
fn a_private_request_leaves_no_usage_entry() {
    let env = Setup::new().app("org.example.A", false).start();
    env.permit("org.example.A", Some("allowed"), None);
    let mut c = env.client("org.example.A");
    c.answer("a secret", &Options::default().private()).unwrap();
    c.transform("summarize", "Another secret.", &Options::default().private()).unwrap();
    assert!(env.usage("org.example.A").is_empty());
    c.speak("Hello.", &Options::default()).unwrap();
    let u = env.usage("org.example.A");
    assert_eq!(u.len(), 1);
    assert_eq!(u[0]["capability"], "speak");
    assert_eq!(u[0]["app"], "org.example.A");
    assert!(u[0]["started"].as_u64().unwrap() > 1_700_000_000);
    // nothing of what was sent or received is kept: not in the usage list, not in any file
    let all = std::fs::read_to_string(env.dir.join("state/glassine/assistant-usage.json")).unwrap();
    for secret in ["secret", "Hello", "Another"] {
        assert!(!all.contains(secret), "{secret}");
    }
    // the person clears it
    env.settings().usage_clear(None).unwrap();
    assert!(env.usage("org.example.A").is_empty());
    // a conversation turn can't be private: the conversation is kept
    let conv = c.conversation_open(None).unwrap();
    let e = c
        .call("conversation.turn", json!({"conversation": conv, "input": {"text": "x"}, "private": true}))
        .unwrap_err();
    assert_eq!(e.code(), Some("bad-request"));
}

// FR-006: what apps send never leaves the device. Network code is confined to the model installer
// (`install.rs`, the one file that uses an HTTP client); the catalog (`catalog.rs`) handles
// addresses as text; every other file of the service, and the whole client library, opens unix
// sockets only.
#[test]
fn network_code_is_the_model_installer_alone() {
    let bad = ["TcpStream", "TcpListener", "UdpSocket", "AF_INET", "http://", "https://", "ureq"];
    for dir in ["../service/src", "../client/src"] {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(dir);
        for f in walk(&root) {
            let name = f.file_name().unwrap().to_string_lossy().into_owned();
            let service = dir.contains("service");
            let allowed: &[&str] = match (service, name.as_str()) {
                (true, "install.rs") => &bad,
                (true, "catalog.rs") => &["http://", "https://"],
                _ => &[],
            };
            let t = std::fs::read_to_string(&f).unwrap();
            for b in bad.iter().filter(|b| !allowed.contains(b)) {
                let hits = t.lines().filter(|l| l.contains(b) && !l.trim_start().starts_with("//")).count();
                assert_eq!(hits, 0, "{} mentions {b}", f.display());
            }
        }
    }
}

fn walk(d: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut v = Vec::new();
    for e in std::fs::read_dir(d).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            v.extend(walk(&p));
        } else if p.extension().is_some_and(|x| x == "rs") {
            v.push(p);
        }
    }
    v
}
