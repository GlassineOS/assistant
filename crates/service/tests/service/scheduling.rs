// SPDX-License-Identifier: GPL-2.0-or-later
//! Sharing the model: FR-014, FR-018, FR-019, FR-021, FR-023, Acceptance 4, 5, 6 and 11.

use crate::harness::*;
use glassine_assistant_client::Options;
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The longest a stop takes with the stub's 20 ms steps (docs/service.md, Stopping).
const STOP_WITHIN: Duration = Duration::from_millis(200);

fn words(n: usize) -> String {
    (1..=n).map(|i| format!("w{i}")).collect::<Vec<_>>().join(" ")
}

// FR-019, Acceptance: a foreground request arriving during a long background answer starts
// first, the background one pauses meanwhile, and then completes.
#[test]
fn a_foreground_request_goes_before_a_long_background_answer() {
    let env =
        Setup::new().engine(&["--step-ms", "10"]).app("org.example.Bg", false).app("org.example.Fg", false).start();
    env.permit("org.example.Bg", Some("allowed"), Some("allowed"));
    env.permit("org.example.Fg", Some("allowed"), None);
    env.set_background("org.example.Bg", true);

    let mut bg = env.client("org.example.Bg");
    let r = bg.start("answer", json!({"text": "x", "stub_words": 150}), &Options::default()).unwrap();
    let stamps = Arc::new(Mutex::new(Vec::<Instant>::new()));
    let s2 = stamps.clone();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let mut it = bg.pieces(&r);
        for p in it.by_ref() {
            let p = p.unwrap();
            text.push_str(p["text"].as_str().unwrap());
            s2.lock().unwrap().push(Instant::now());
        }
        (text, it.reason().unwrap().to_string(), Instant::now())
    });
    wait_until("the background answer runs", 5.0, || stamps.lock().unwrap().len() >= 5);

    let mut fg = env.client("org.example.Fg");
    let t0 = Instant::now();
    let q = fg.start("answer", json!({"text": "x", "stub_words": 5}), &Options::default()).unwrap();
    let mut first = None;
    let mut it = fg.pieces(&q);
    let mut n = 0;
    for p in it.by_ref() {
        p.unwrap();
        n += 1;
        first.get_or_insert_with(|| t0.elapsed());
    }
    let fg_end = Instant::now();
    assert_eq!(n, 5);
    assert!(first.unwrap() < Duration::from_millis(400), "the foreground waited {:?}", first);

    // while it ran the background answer paused: at most the step in flight came through
    let during = stamps.lock().unwrap().iter().filter(|t| **t > t0 + Duration::from_millis(40) && **t < fg_end).count();
    assert!(during <= 1, "{during} background pieces while the foreground ran");

    let (text, reason, bg_end) = reader.join().unwrap();
    assert!(bg_end > fg_end);
    assert_eq!(reason, "finished");
    assert_eq!(text, words(150));
}

// FR-019 again, from a cold start: both wait for the model to load, the foreground one is served first.
#[test]
fn the_foreground_goes_first_when_both_wait_for_the_load() {
    let env = Setup::new()
        .engine(&["--step-ms", "10", "--load-ms", "300"])
        .app("org.example.Bg", false)
        .app("org.example.Fg", false)
        .start();
    env.permit("org.example.Bg", Some("allowed"), Some("allowed"));
    env.permit("org.example.Fg", Some("allowed"), None);
    env.set_background("org.example.Bg", true);
    let (mut bg, mut fg) = (env.client("org.example.Bg"), env.client("org.example.Fg"));
    let rb = bg.start("answer", json!({"text": "x", "stub_words": 10}), &Options::default()).unwrap();
    let rf = fg.start("answer", json!({"text": "x", "stub_words": 10}), &Options::default()).unwrap();
    let tb = std::thread::spawn(move || {
        let t = bg.pieces(&rb).next().unwrap().map(|_| Instant::now()).unwrap();
        (t, bg.collect(&rb).unwrap())
    });
    let tf = std::thread::spawn(move || fg.pieces(&rf).next().unwrap().map(|_| Instant::now()).unwrap());
    let (tf, (tb, out)) = (tf.join().unwrap(), tb.join().unwrap());
    assert!(tf < tb, "the background request began first");
    assert!(!out.text.is_empty());
}

// FR-019: within one priority the apps take turns; FR-018 and SC-002: one engine for all.
#[test]
fn two_clients_share_one_engine_and_take_turns() {
    let env = Setup::new().engine(&["--step-ms", "20"]).app("org.example.A", false).app("org.example.B", false).start();
    env.permit("org.example.A", Some("allowed"), None);
    env.permit("org.example.B", Some("allowed"), None);
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let mut threads = Vec::new();
    for (app, tag) in [("org.example.A", "A"), ("org.example.B", "B")] {
        let mut c = env.client(app);
        let r = c.start("answer", json!({"text": "x", "stub_words": 30}), &Options::default()).unwrap();
        let o = order.clone();
        threads.push(std::thread::spawn(move || {
            let mut text = String::new();
            for p in c.pieces(&r) {
                text.push_str(p.unwrap()["text"].as_str().unwrap());
                o.lock().unwrap().push(tag);
            }
            text
        }));
    }
    let eng = loop {
        let e = env.engine();
        if e["loaded"] == true {
            break e;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let mut c3 = env.client("org.example.A");
    c3.hello().unwrap();
    for t in threads {
        assert_eq!(t.join().unwrap(), words(30));
    }
    // one process, one load, for both
    let e = env.engine();
    assert_eq!((e["starts"].as_u64(), e["loads"].as_u64()), (Some(1), Some(1)));
    assert_eq!(e["pid"], eng["pid"]);
    // they took turns: neither was served to its end before the other's first piece
    let o = order.lock().unwrap();
    let first = |t| o.iter().position(|x| *x == t).unwrap();
    let last = |t| o.iter().rposition(|x| *x == t).unwrap();
    assert!(first("B") < last("A") && first("A") < last("B"), "{o:?}");
    let switches = o.windows(2).filter(|w| w[0] != w[1]).count();
    assert!(switches >= 10, "only {switches} turns changed hands: {o:?}");
}

// FR-014, Acceptance: stopping a request stops its computing within a short, stated time.
#[test]
fn stop_stops_within_the_stated_time() {
    let env = Setup::new().engine(&["--step-ms", "20"]).app("org.example.A", false).start();
    env.permit("org.example.A", Some("allowed"), None);
    let mut c = env.client("org.example.A");
    let r = c.start("answer", json!({"text": "x", "stub_words": 5000}), &Options::default()).unwrap();
    let mut it = c.pieces(&r);
    for _ in 0..3 {
        it.next().unwrap().unwrap();
    }
    let t0 = Instant::now();
    it.stop().unwrap();
    let mut after = 0;
    for p in it.by_ref() {
        p.unwrap();
        after += 1;
    }
    let took = t0.elapsed();
    assert_eq!(it.reason(), Some("stopped"));
    assert!(took < STOP_WITHIN, "stop took {took:?}");
    assert!(after <= 2, "{after} pieces after the stop");
    // nothing is computed any more: the engine is free for the next request at once
    let t1 = Instant::now();
    assert_eq!(c.answer("hi", &Options::default()).unwrap().reason, "finished");
    assert!(t1.elapsed() < Duration::from_millis(500));
    // a request not yet begun in the engine stops too
    let a = c.start("answer", json!({"text": "x", "stub_words": 5000}), &Options::default()).unwrap();
    let b = c.start("answer", json!({"text": "x", "stub_words": 5}), &Options::default()).unwrap();
    c.stop(&a).unwrap();
    c.stop(&b).unwrap();
    assert_eq!(c.collect(&a).unwrap().reason, "stopped");
    assert_eq!(c.collect(&b).unwrap().reason, "stopped");
}

// FR-014: a request whose app goes away is stopped, and the others carry on.
#[test]
fn a_request_whose_app_went_away_is_stopped() {
    let env = Setup::new().engine(&["--step-ms", "50"]).app("org.example.A", false).app("org.example.B", false).start();
    env.permit("org.example.A", Some("allowed"), None);
    env.permit("org.example.B", Some("allowed"), None);
    {
        let mut a = env.client("org.example.A");
        let r = a.start("answer", json!({"text": "x", "stub_words": 1000}), &Options::default()).unwrap();
        let mut it = a.pieces(&r);
        it.next().unwrap().unwrap();
        it.next().unwrap().unwrap();
    } // the connection closes with 50 s of work left
    let t = Instant::now();
    let out = env.client("org.example.B").answer("hi", &Options::default()).unwrap();
    assert_eq!(out.reason, "finished");
    assert!(t.elapsed() < Duration::from_secs(2), "B waited {:?}", t.elapsed());
    wait_until("A's request was ended", 2.0, || !env.usage("org.example.A").is_empty());
}

// FR-023, Acceptance: with the speed-up on and off every word of an answer is one the model
// itself produced. The guarantee belongs to the engine (the front never reads the text it
// forwards, beyond the length bound); the stub's `stub_draft` stands in for speculative
// decoding with a draft that guesses wrong on every third word and keeps a guess only when
// the model's own word is the same. The answer is the model's, word for word, either way.
#[test]
fn a_speed_up_changes_no_word() {
    let env = Setup::new().app("org.example.A", false).start();
    env.permit("org.example.A", Some("allowed"), None);
    let mut c = env.client("org.example.A");
    for n in [1usize, 2, 3, 7, 30, 101] {
        let plain = c.answer_with("answer", json!({"text": "x", "stub_words": n})).text;
        let drafted = c.answer_with("answer", json!({"text": "x", "stub_words": n, "stub_draft": true})).text;
        assert_eq!(plain, words(n));
        assert_eq!(drafted, plain);
    }
    // short, ordinary answers are identical too
    let plain = c.answer("hello there", &Options::default()).unwrap().text;
    let r = c.start("answer", json!({"text": "hello there", "stub_draft": true}), &Options::default()).unwrap();
    assert_eq!(c.collect(&r).unwrap().text, plain);
}

trait AnswerWith {
    fn answer_with(&mut self, cap: &str, input: serde_json::Value) -> glassine_assistant_client::Outcome;
}
impl AnswerWith for glassine_assistant_client::Client {
    fn answer_with(&mut self, cap: &str, input: serde_json::Value) -> glassine_assistant_client::Outcome {
        let r = self.start(cap, input, &Options::default()).unwrap();
        self.collect(&r).unwrap()
    }
}

// FR-013: pieces say where they belong; FR-015: the service never exceeds the bound.
#[test]
fn pieces_are_numbered_and_the_bound_is_kept() {
    let env = Setup::new().app("org.example.A", false).start();
    env.permit("org.example.A", Some("allowed"), None);
    let mut c = env.client("org.example.A");
    let r = c.start("answer", json!({"text": "x", "stub_words": 40}), &Options::default()).unwrap();
    let idx: Vec<u64> = c.pieces(&r).map(|p| p.unwrap()["index"].as_u64().unwrap()).collect();
    assert_eq!(idx, (0..40).collect::<Vec<_>>());
    let r = c.start("answer", json!({"text": "x", "stub_words": 40}), &Options::default().max_chars(10)).unwrap();
    let out = c.collect(&r).unwrap();
    assert_eq!(out.reason, "length");
    assert_eq!(out.text.chars().count(), 10);
    assert_eq!(out.text, &words(40)[..10]);
}

// FR-021: requests that arrive while the model loads wait and are told it is loading.
#[test]
fn requests_waiting_for_the_load_are_told() {
    let env =
        Setup::new().engine(&["--load-ms", "500"]).app("org.example.A", false).app("org.example.B", false).start();
    env.permit("org.example.A", Some("allowed"), None);
    env.permit("org.example.B", Some("allowed"), None);
    let (mut a, mut b) = (env.raw("org.example.A"), env.raw("org.example.B"));
    let start = |raw: &mut Raw, id| {
        raw.call(id, "request.start", json!({"capability": "answer", "input": {"text": "x"}}))["result"]["request"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let ra = start(&mut a, 1);
    std::thread::sleep(Duration::from_millis(150)); // the load is under way
    let rb = start(&mut b, 1);
    for (raw, r) in [(&mut a, &ra), (&mut b, &rb)] {
        raw.until_end(r);
        let ev: Vec<(String, String)> = raw
            .seen
            .iter()
            .filter(|(sent, v)| !*sent && v["request"] == r.as_str())
            .map(|(_, v)| (v["event"].as_str().unwrap().to_string(), v["state"].as_str().unwrap_or("").to_string()))
            .collect();
        let at = |e: &str, s: &str| ev.iter().position(|(a, b)| a == e && b == s);
        let (loading, running) = (at("state", "loading"), at("state", "running"));
        assert!(loading.is_some() && running.is_some(), "{r}: {ev:?}");
        assert!(loading < running && running < at("piece", ""), "{r}: {ev:?}");
    }
}

// docs/engine.md, Time and Errors: an engine that crashes or hangs ends its requests with
// `unavailable`; the next request starts a new engine.
#[test]
fn a_crashed_or_hung_engine_ends_requests_with_unavailable() {
    let env = Setup::new()
        .engine(&["--max-step-ms", "100"])
        .cfg("step_grace_seconds", json!(0.3))
        .app("org.example.A", false)
        .start();
    env.permit("org.example.A", Some("allowed"), None);
    let mut c = env.client("org.example.A");
    for hook in ["stub_crash", "stub_hang"] {
        let r = c.start("answer", json!({"text": "x", hook: true}), &Options::default()).unwrap();
        let e = c.pieces(&r).find_map(|p| p.err()).expect("an error");
        assert_eq!(e.code(), Some("unavailable"), "{hook}");
    }
    assert_eq!(c.answer("hi", &Options::default()).unwrap().reason, "finished");
    assert_eq!(env.engine()["starts"], 3);
}

// FR-017: conversations belong to their app, keep the earlier turns, and a dropped one is reported.
#[test]
fn conversations_keep_their_turns_and_are_reported_when_dropped() {
    let env = Setup::new().engine(&["--max-convs", "1"]).app("org.example.A", false).start();
    env.permit("org.example.A", Some("allowed"), None);
    let mut c = env.client("org.example.A");
    let one = c.conversation_open(Some("short answers")).unwrap();
    for n in 1..=3 {
        let t = c.conversation_turn(&one, "hi", &Options::default()).unwrap();
        assert!(c.collect(&t).unwrap().text.contains(&format!("(turn {n})")));
    }
    // a second conversation makes the engine give up the first one: the app is told
    let two = c.conversation_open(None).unwrap();
    let t = c.conversation_turn(&two, "hi", &Options::default()).unwrap();
    c.collect(&t).unwrap();
    let ev = c.next_event().unwrap();
    assert_eq!((ev.kind.as_str(), ev.body["conversation"].as_str()), ("conversation.dropped", Some(one.as_str())));
    // it can send the earlier turns again in a new conversation
    let e = c.conversation_turn(&one, "hi", &Options::default()).unwrap_err();
    assert_eq!(e.code(), Some("not-yours"));
    c.conversation_close(&two).unwrap();
    assert_eq!(c.conversation_close(&two).unwrap_err().code(), Some("not-yours"));
}
