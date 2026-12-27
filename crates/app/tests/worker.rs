// SPDX-License-Identifier: GPL-2.0-or-later
//! The service thread against a small fake of the service (one socket, the lines of
//! docs/service.md): the messages the window gets for an answer, a refusal and a stop.

use glassine_assistant_app::media;
use glassine_assistant_app::service::{spawn, Cmd, Msg, Question, Voiced};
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
                    Some("conversation.turn") | Some("request.start") => {
                        turn(&mut s, &mut next, &json!({"id": id, "params": req["params"]}))
                    }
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
            Msg::Transcript(t) => (format!("transcript {t}"), false),
            Msg::Audio { rate, channels, pcm } => (format!("audio {rate} {channels} {}", pcm.len()), false),
            _ => ("other".to_string(), false),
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
    cmd.send(Cmd::Ask(Question::text("Hi there"))).unwrap();
    assert_eq!(
        collect(&rx, true),
        ["connected", "started r1", "loading", "running", "text Hello wor", "text ld", "end finished"]
    );
}

#[test]
fn a_spoken_answer_asks_once_and_text_and_speech_arrive_interleaved() {
    let sent = std::sync::Arc::new(Mutex::new(Vec::new()));
    let s2 = sent.clone();
    let _g = serve("mixed", move |s, _, turn| {
        s2.lock().unwrap().push(turn["params"].clone());
        say(s, json!({"id": turn["id"], "result": {"request": "r1", "priority": "foreground"}}));
        let audio = |i: u64, cont: bool| json!({"event": "piece", "request": "r1", "index": i, "kind": "audio", "format": "pcm_s16le", "rate": 24000, "channels": 1, "data": b64(&[1, 0, 2, 0]), "text": "", "continued": cont});
        say(s, json!({"event": "piece", "request": "r1", "index": 0, "kind": "text", "text": "Hello "}));
        say(s, json!({"event": "piece", "request": "r1", "index": 1, "kind": "text", "text": "world. "}));
        say(s, audio(2, false));
        say(s, json!({"event": "piece", "request": "r1", "index": 3, "kind": "text", "text": "More."}));
        say(s, audio(4, true));
        say(s, audio(5, false));
        say(s, json!({"event": "end", "request": "r1", "reason": "finished", "compute_ms": 3}));
    });
    let (tx, rx) = channel();
    let cmd = spawn(move |m| {
        let _ = tx.send(m);
    });
    cmd.send(Cmd::Ask(Question { aloud: true, ..Question::text("Hi") })).unwrap();
    // the text is not "complete" before the end: the worker only forwards, in the order it came
    assert_eq!(
        collect(&rx, true),
        [
            "connected",
            "started r1",
            "text Hello ",
            "text world. ",
            "audio 24000 1 4",
            "text More.",
            "audio 24000 1 4",
            "audio 24000 1 4",
            "end finished"
        ]
    );
    let p = sent.lock().unwrap();
    assert_eq!(p.len(), 1, "one request for the answer and its speech");
    assert_eq!(p[0]["options"]["speak"], true);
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
    cmd.send(Cmd::Ask(Question::text("Hi"))).unwrap();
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
    cmd.send(Cmd::Ask(Question::text("Hi"))).unwrap();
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
    cmd.send(Cmd::Ask(Question::text("Tell a story"))).unwrap();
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

fn png() -> Vec<u8> {
    let img = image::RgbImage::from_fn(40, 30, |x, y| image::Rgb([x as u8 * 6, y as u8 * 8, 100]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn b64(bytes: &[u8]) -> String {
    glassine_assistant_client::b64::encode(bytes)
}

#[test]
fn an_image_question_sends_the_image_with_the_words() {
    let sent = std::sync::Arc::new(Mutex::new(None));
    let s2 = sent.clone();
    let _g = serve("image", move |s, _, turn| {
        *s2.lock().unwrap() = Some(turn["params"].clone());
        say(s, json!({"id": turn["id"], "result": {"request": "r1"}}));
        say(s, json!({"event": "piece", "request": "r1", "index": 0, "kind": "text", "text": "A harbour. "}));
        say(s, json!({"event": "end", "request": "r1", "reason": "finished", "compute_ms": 3}));
    });
    let (tx, rx) = channel();
    let cmd = spawn(move |m| {
        let _ = tx.send(m);
    });
    let picked = media::load("harbour.png", png()).unwrap();
    cmd.send(Cmd::Ask(Question { text: "What is this?".into(), images: vec![picked], aloud: false, tools: vec![] }))
        .unwrap();
    assert_eq!(collect(&rx, true), ["connected", "started r1", "text A harbour. ", "end finished"]);
    let p = sent.lock().unwrap().take().unwrap();
    assert_eq!(p["input"]["text"], "What is this?");
    assert_eq!(p["input"]["images"][0]["format"], "png");
    let data = glassine_assistant_client::b64::decode(p["input"]["images"][0]["data"].as_str().unwrap()).unwrap();
    assert_eq!(data, png(), "the file itself is sent");
    assert!(p["options"].get("speak").is_none());
}

#[test]
fn an_image_alone_is_a_question() {
    let sent = std::sync::Arc::new(Mutex::new(None));
    let s2 = sent.clone();
    let _g = serve("image-only", move |s, _, turn| {
        *s2.lock().unwrap() = Some(turn["params"].clone());
        say(s, json!({"id": turn["id"], "error": {"code": "unsupported", "message": "x"}}));
    });
    let (tx, rx) = channel();
    let cmd = spawn(move |m| {
        let _ = tx.send(m);
    });
    let picked = media::load("a.png", png()).unwrap();
    cmd.send(Cmd::Ask(Question { text: String::new(), images: vec![picked], aloud: false, tools: vec![] })).unwrap();
    assert_eq!(collect(&rx, true), ["connected", "failed Some(\"unsupported\") None"]);
    let p = sent.lock().unwrap().take().unwrap();
    assert!(p["input"].get("text").is_none() && p["input"]["images"].as_array().unwrap().len() == 1);
}

#[test]
fn a_spoken_question_is_transcribed_and_then_asked() {
    let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    let _g = serve("voice", move |s, _, req| {
        s2.lock().unwrap().push(req["params"].clone());
        if req["params"]["capability"] == "transcribe" {
            say(s, json!({"id": req["id"], "result": {"request": "r1"}}));
            say(s, json!({"event": "state", "request": "r1", "state": "running"}));
            say(s, json!({"event": "piece", "request": "r1", "index": 0, "kind": "partial", "text": "what ti"}));
            say(s, json!({"event": "piece", "request": "r1", "index": 1, "kind": "text", "text": "what time is it"}));
            say(s, json!({"event": "end", "request": "r1", "reason": "finished", "compute_ms": 3}));
        } else {
            say(s, json!({"id": req["id"], "result": {"request": "r2"}}));
            say(s, json!({"event": "piece", "request": "r2", "index": 0, "kind": "text", "text": "Noon. "}));
            say(
                s,
                json!({"event": "piece", "request": "r2", "index": 1, "kind": "audio", "format": "pcm_s16le", "rate": 24000, "channels": 1, "data": b64(&[1, 0, 2, 0]), "text": "Noon."}),
            );
            say(s, json!({"event": "end", "request": "r2", "reason": "finished", "compute_ms": 3}));
        }
    });
    let (tx, rx) = channel();
    let cmd = spawn(move |m| {
        let _ = tx.send(m);
    });
    let pcm: Vec<u8> = (0..1600i16).flat_map(|s| s.to_le_bytes()).collect();
    cmd.send(Cmd::Voice(Voiced {
        rate: 16000,
        pcm: pcm.clone(),
        prefix: "Please".into(),
        images: vec![],
        aloud: true,
        tools: vec![],
    }))
    .unwrap();
    assert_eq!(
        collect(&rx, true),
        [
            "connected",
            "started r1",
            "running",
            "transcript what time is it",
            "started r2",
            "text Noon. ",
            "audio 24000 1 4",
            "end finished"
        ]
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0]["capability"], "transcribe");
    assert_eq!(seen[0]["input"]["audio"]["format"], "pcm_s16le");
    assert_eq!(seen[0]["input"]["audio"]["rate"], 16000);
    let sent = glassine_assistant_client::b64::decode(seen[0]["input"]["audio"]["data"].as_str().unwrap()).unwrap();
    assert_eq!(sent, pcm, "the recording is sent as recorded");
    // what was written before it and what was said are one question, spoken answer asked for
    assert_eq!(seen[1]["input"]["text"], "Please what time is it");
    assert_eq!(seen[1]["options"]["speak"], true);
}

#[test]
fn a_recording_without_words_is_a_plain_failure_and_asks_nothing() {
    let n = std::sync::Arc::new(Mutex::new(0));
    let n2 = n.clone();
    let _g = serve("silence", move |s, _, req| {
        *n2.lock().unwrap() += 1;
        say(s, json!({"id": req["id"], "result": {"request": "r1"}}));
        say(s, json!({"event": "piece", "request": "r1", "index": 0, "kind": "text", "text": "  "}));
        say(s, json!({"event": "end", "request": "r1", "reason": "finished", "compute_ms": 1}));
    });
    let (tx, rx) = channel();
    let cmd = spawn(move |m| {
        let _ = tx.send(m);
    });
    cmd.send(Cmd::Voice(Voiced {
        rate: 16000,
        pcm: vec![0; 3200],
        prefix: String::new(),
        images: vec![],
        aloud: false,
        tools: vec![],
    }))
    .unwrap();
    assert_eq!(collect(&rx, true), ["connected", "started r1", "failed Some(\"heard-nothing\") None"]);
    assert_eq!(*n.lock().unwrap(), 1, "no question was sent after the empty transcript");
}

#[test]
fn reading_aloud_sends_the_text_and_delivers_the_speech_sentence_by_sentence() {
    let sent = std::sync::Arc::new(Mutex::new(None));
    let s2 = sent.clone();
    let _g = serve("speak", move |s, _, req| {
        *s2.lock().unwrap() = Some(req["params"].clone());
        say(s, json!({"id": req["id"], "result": {"request": "r1"}}));
        for (i, t) in ["One.", "Two."].iter().enumerate() {
            say(
                s,
                json!({"event": "piece", "request": "r1", "index": i, "kind": "audio", "format": "pcm_s16le", "rate": 24000, "channels": 1, "data": b64(&[0, 1, 0, 1]), "text": t}),
            );
        }
        say(s, json!({"event": "end", "request": "r1", "reason": "finished", "compute_ms": 1}));
    });
    let (tx, rx) = channel();
    let cmd = spawn(move |m| {
        let _ = tx.send(m);
    });
    cmd.send(Cmd::Speak("One. Two.".into())).unwrap();
    assert_eq!(collect(&rx, true), ["connected", "started r1", "audio 24000 1 4", "audio 24000 1 4", "end finished"]);
    let p = sent.lock().unwrap().take().unwrap();
    assert_eq!((p["capability"].as_str(), p["input"]["text"].as_str()), (Some("speak"), Some("One. Two.")));
}

#[test]
fn stopping_the_reading_stops_it_at_the_service() {
    let _g = serve("speak-stop", |s, next, req| {
        say(s, json!({"id": req["id"], "result": {"request": "r1"}}));
        say(
            s,
            json!({"event": "piece", "request": "r1", "index": 0, "kind": "audio", "format": "pcm_s16le", "rate": 24000, "channels": 1, "data": b64(&[0, 1]), "text": "One."}),
        );
        while let Some(m) = next() {
            if m["method"] == "request.stop" {
                assert_eq!(m["params"]["request"], "r1");
                say(s, json!({"id": m["id"], "result": {}}));
                say(s, json!({"event": "end", "request": "r1", "reason": "stopped", "compute_ms": 1}));
                return;
            }
        }
    });
    let (tx, rx) = channel();
    let cmd = spawn(move |m| {
        let _ = tx.send(m);
    });
    cmd.send(Cmd::Speak("One. Two. Three.".into())).unwrap();
    let (mut canceller, mut request) = (None, None);
    let mut seen = Vec::new();
    while let Ok(m) = rx.recv_timeout(Duration::from_secs(5)) {
        match m {
            Msg::Connected(c) => canceller = Some(c),
            Msg::Started(r) => request = Some(r),
            Msg::Audio { .. } => {
                seen.push("audio".to_string());
                canceller.as_mut().unwrap().stop(request.as_ref().unwrap()).unwrap();
            }
            Msg::End(r) => {
                seen.push(format!("end {r}"));
                break;
            }
            _ => panic!("unexpected"),
        }
    }
    assert_eq!(seen, ["audio", "end stopped"]);
}

#[test]
fn a_refusal_of_speech_is_a_failure_with_its_code() {
    let _g = serve("speak-unsupported", |s, _, req| {
        say(s, json!({"id": req["id"], "error": {"code": "unsupported", "message": "no voice"}}));
    });
    let (tx, rx) = channel();
    let cmd = spawn(move |m| {
        let _ = tx.send(m);
    });
    cmd.send(Cmd::Speak("Hello.".into())).unwrap();
    assert_eq!(collect(&rx, true), ["connected", "failed Some(\"unsupported\") None"]);
}

#[test]
fn a_kept_conversation_goes_on_with_what_was_said() {
    let dir = std::sync::Arc::new(Mutex::new(Vec::new()));
    let guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let run = std::env::temp_dir().join(format!("gaa-{}-kept", std::process::id()));
    let _ = std::fs::remove_dir_all(&run);
    std::fs::create_dir_all(run.join("glassine-assistant")).unwrap();
    std::env::set_var("XDG_RUNTIME_DIR", &run);
    let l = UnixListener::bind(run.join("glassine-assistant/service")).unwrap();
    let seen = dir.clone();
    std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        for line in BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok) {
            let r: Value = serde_json::from_str(&line).unwrap();
            let m = r["method"].as_str().unwrap().to_string();
            let result = match m.as_str() {
                "conversation.open" => json!({"conversation": "c1"}),
                "conversation.turn" => json!({"request": "r1"}),
                _ => json!({}),
            };
            seen.lock().unwrap().push((m.clone(), r["params"].clone()));
            say(&mut s, json!({"id": r["id"], "result": result}));
            if m == "conversation.turn" {
                say(&mut s, json!({"event": "end", "request": "r1", "reason": "finished", "compute_ms": 3}));
            }
        }
    });
    let (tx, rx) = channel();
    let cmd = spawn(move |m| {
        let _ = tx.send(m);
    });
    cmd.send(Cmd::Ask(Question::text("before"))).unwrap();
    collect(&rx, true);
    cmd.send(Cmd::Open(vec![("Who are you?".into(), "An assistant.".into())])).unwrap();
    cmd.send(Cmd::Ask(Question::text("And now?"))).unwrap();
    collect(&rx, true);
    let seen = dir.lock().unwrap();
    let m: Vec<&str> = seen.iter().map(|(m, _)| m.as_str()).collect();
    let (o, t) = ("conversation.open", "conversation.turn");
    assert_eq!(m, [o, t, "conversation.close", o, t], "the other conversation is closed first");
    let said = seen[3].1["instruction"].as_str().unwrap();
    assert!(said.contains("Person: Who are you?\nAssistant: An assistant.") && !said.contains("before"), "{said}");
    drop(guard);
}

#[test]
fn an_answer_with_tools_names_them_and_brings_the_persons_answer() {
    let sent = std::sync::Arc::new(Mutex::new(Vec::new()));
    let s2 = sent.clone();
    let _g = serve("tools", move |s, next, turn| {
        s2.lock().unwrap().push(turn["params"].clone());
        say(s, json!({"id": turn["id"], "result": {"request": "r1", "priority": "foreground"}}));
        let tool = |state: &str| json!({"event": "tool", "request": "r1", "call": "t1", "provider": "org.example.T", "name": "T", "tool": "x", "title": "Do it", "state": state, "summary": "Do it?"});
        say(s, tool("ask"));
        // the answer comes while the worker waits for events
        let a = next().unwrap();
        s2.lock().unwrap().push(json!([a["method"], a["params"]]));
        say(s, json!({"id": a["id"], "result": {}}));
        say(s, tool("done"));
        say(s, json!({"event": "end", "request": "r1", "reason": "finished", "compute_ms": 3}));
    });
    let (tx, rx) = channel();
    let cmd = spawn(move |m| {
        let _ = tx.send(m);
    });
    // asked aloud too: it can't be spoken as it is written, the window reads it afterwards
    let q = Question { aloud: true, tools: vec!["org.example.T".into()], ..Question::text("Hi") };
    cmd.send(Cmd::Ask(q)).unwrap();
    let (mut c, mut states) = (None, vec![]);
    loop {
        match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            Msg::Connected(h) => c = Some(h),
            Msg::Tool(call) => {
                if states.is_empty() {
                    c.as_mut().unwrap().tool_answer("r1", &call.id, true).unwrap();
                }
                states.push(call.line());
            }
            Msg::End(_) => break,
            _ => {}
        }
    }
    assert_eq!(states, ["T asks:", "T: Do it – done"]);
    let sent = sent.lock().unwrap();
    assert_eq!((&sent[0]["tools"], sent[0]["options"].get("speak")), (&json!(["org.example.T"]), None));
    assert_eq!(sent[1], json!(["tool.answer", {"request": "r1", "call": "t1", "allow": true}]));
}
