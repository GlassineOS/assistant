// SPDX-License-Identifier: GPL-2.0-or-later
//! Memory and power: FR-021, FR-022, FR-024, FR-025, Acceptance 7 and 8.

use crate::harness::*;
use glassine_assistant_client::Options;
use serde_json::json;
use std::time::Duration;

// FR-022, Scenario 6, Acceptance: with too little free memory the first request gets "not
// enough memory" and the model is not loaded (nor the engine started).
#[test]
fn too_little_memory_refuses_the_first_request_without_loading() {
    let env = Setup::new().model_memory(2 * GB).mem_available(GB).app("org.example.A", false).start();
    env.permit("org.example.A", Some("allowed"), None);
    let mut c = env.client("org.example.A");
    for _ in 0..2 {
        let e = c.answer("hi", &Options::default()).unwrap_err();
        assert_eq!(e.code(), Some("not-enough-memory"));
    }
    let e = env.engine();
    assert_eq!((e["starts"].as_u64(), e["loads"].as_u64(), e["running"].as_bool()), (Some(0), Some(0), Some(false)));
    // the need plus the margin (1 MB here) is what counts
    env.set_mem_available(2 * GB + (1 << 20) - 1);
    assert_eq!(c.answer("hi", &Options::default()).unwrap_err().code(), Some("not-enough-memory"));
    env.set_mem_available(2 * GB + (1 << 20));
    assert_eq!(c.answer("hi", &Options::default()).unwrap().reason, "finished");
    assert_eq!(env.engine()["loads"], 1);
    // once loaded, the memory it holds is its own: a request is not refused for it
    env.set_mem_available(0);
    assert_eq!(c.answer("hi again", &Options::default()).unwrap().reason, "finished");
}

// A model that is not installed is told plainly (FR-024), without starting anything.
#[test]
fn no_installed_model_is_said_plainly() {
    let env = Setup::new().no_model().app("org.example.A", false).start();
    env.permit("org.example.A", Some("allowed"), None);
    let e = env.client("org.example.A").answer("hi", &Options::default()).unwrap_err();
    assert_eq!(e.code(), Some("no-model"));
    assert_eq!(env.engine()["starts"], 0);
}

// An engine that can't load the model says so: no-model reaches the app, the engine is released.
#[test]
fn a_model_that_fails_to_load_ends_the_request_with_no_model() {
    let env = Setup::new().engine(&["--fail-load"]).app("org.example.A", false).start();
    env.permit("org.example.A", Some("allowed"), None);
    let e = env.client("org.example.A").answer("hi", &Options::default()).unwrap_err();
    assert_eq!(e.code(), Some("no-model"));
    wait_until("the engine is released", 3.0, || env.engine()["running"] == false);
}

// FR-021, Acceptance: after the idle time the model's memory is returned: the engine
// process ends. The next request starts and loads it again.
#[test]
fn the_engine_process_ends_after_the_idle_time() {
    let env = Setup::new().cfg("idle_seconds", json!(0.4)).app("org.example.A", false).start();
    env.permit("org.example.A", Some("allowed"), None);
    let mut c = env.client("org.example.A");
    let conv = c.conversation_open(None).unwrap();
    let t = c.conversation_turn(&conv, "hi", &Options::default()).unwrap();
    c.collect(&t).unwrap();
    let e = env.engine();
    assert_eq!(e["running"], true);
    let pid = e["pid"].as_i64().unwrap();
    assert!(alive(pid));

    wait_until("the engine ends", 5.0, || env.engine()["running"] == false);
    wait_until("the process is gone", 5.0, || !alive(pid));
    // the app is told its conversation went with it (FR-017)
    let ev = c.next_event().unwrap();
    assert_eq!((ev.kind.as_str(), ev.body["conversation"].as_str()), ("conversation.dropped", Some(conv.as_str())));

    assert_eq!(c.answer("hi", &Options::default()).unwrap().reason, "finished");
    let e = env.engine();
    assert_eq!((e["starts"].as_u64(), e["loads"].as_u64()), (Some(2), Some(2)));
    assert_ne!(e["pid"].as_i64(), Some(pid));
}

// FR-021: at once, when the system is short of memory and nothing is being computed.
#[test]
fn the_engine_is_released_at_once_when_memory_runs_short() {
    let env = Setup::new().model_memory(GB).app("org.example.A", false).start();
    env.permit("org.example.A", Some("allowed"), None);
    let mut c = env.client("org.example.A");
    c.answer("hi", &Options::default()).unwrap();
    let pid = env.engine()["pid"].as_i64().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(alive(pid), "released without need");
    env.set_mem_available(0);
    wait_until("the engine is released", 3.0, || env.engine()["running"] == false);
    wait_until("the process is gone", 3.0, || !alive(pid));
}

// FR-021: not while something is being computed.
#[test]
fn the_engine_is_kept_while_it_computes_however_short_memory_is() {
    let env = Setup::new().engine(&["--step-ms", "20"]).app("org.example.A", false).start();
    env.permit("org.example.A", Some("allowed"), None);
    let mut c = env.client("org.example.A");
    let r = c.start("answer", json!({"text": "x", "stub_words": 40}), &Options::default()).unwrap();
    let mut it = c.pieces(&r);
    it.next().unwrap().unwrap(); // it is loaded and computing
    env.set_mem_available(0);
    let mut n = 1;
    for p in it.by_ref() {
        p.unwrap();
        n += 1;
    }
    assert_eq!((it.reason(), n), (Some("finished"), 40));
    // and when it is done and nothing computes, it goes
    wait_until("the engine is released", 3.0, || env.engine()["running"] == false);
}

// FR-025: nothing asked, nothing kept: the engine ends, and the service itself leaves after
// a while with no clients; its socket goes.
#[test]
fn the_service_leaves_when_nothing_is_asked() {
    let mut env = Setup::new()
        .cfg("service_idle_seconds", json!(0.5))
        .cfg("idle_seconds", json!(0.2))
        .app("org.example.A", false)
        .start();
    env.permit("org.example.A", Some("allowed"), None);
    {
        let mut c = env.client("org.example.A");
        c.answer("hi", &Options::default()).unwrap();
        assert!(!env.service_exited());
    }
    wait_until("the service leaves", 8.0, || env.service_exited());
    assert!(!env.main.exists());
}
