// SPDX-License-Identifier: GPL-2.0-or-later
//! The engine contract (docs/engine.md, docs/engine.schema.json) against the stub engine,
//! driven directly in lock step: every message the front can send and every reply, validated.
//! The same script is a conformance check for any other engine (set `GLASSINE_ENGINE` to its
//! command line, one argument per space).

use crate::harness::STUB;
use jsonschema::Validator;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn validator(schema: &Value, reference: &str) -> Validator {
    let mut s = json!({"$schema": schema["$schema"], "$ref": reference});
    s["$defs"] = schema["$defs"].clone();
    jsonschema::validator_for(&s).unwrap()
}

#[test]
fn the_stub_keeps_the_engine_contract() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/engine.schema.json");
    let schema: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let (message, reply) = (validator(&schema, "#/$defs/message"), validator(&schema, "#/$defs/reply"));
    let (hello, step) = (validator(&schema, "#/$defs/replies/hello"), validator(&schema, "#/$defs/replies/step"));

    let cmd = std::env::var("GLASSINE_ENGINE").unwrap_or_else(|_| STUB.to_string());
    let mut parts = cmd.split(' ');
    let mut child =
        Command::new(parts.next().unwrap()).args(parts).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut id = 0;
    let mut say = |m: Value| -> Value {
        id += 1;
        let mut m = m;
        m["id"] = json!(id);
        assert!(message.is_valid(&m), "message: {m}");
        writeln!(stdin, "{m}").unwrap();
        stdin.flush().unwrap();
        let mut l = String::new();
        out.read_line(&mut l).unwrap();
        let r: Value = serde_json::from_str(&l).unwrap_or_else(|_| panic!("not a JSON line: {l:?}"));
        assert!(reply.is_valid(&r), "reply: {r}");
        assert_eq!(r["id"], json!(id), "the reply carries the message's id");
        r
    };
    let begin = |req: &str, cap: &str, input: Value, options: Value, stream: bool| json!({"op": "begin", "request": req, "capability": cap, "input": input, "options": options, "bounds": {}, "stream": stream});
    let h = say(json!({"op": "hello", "version": 1}));
    assert!(hello.is_valid(&h), "hello: {h}");
    assert_eq!(say(json!({"op": "load"}))["ok"], true);

    let run = |say: &mut dyn FnMut(Value) -> Value, req: &str| -> Vec<Value> {
        let mut pieces = Vec::new();
        for _ in 0..100 {
            let r = say(json!({"op": "step", "request": req}));
            assert!(step.is_valid(&r), "step: {r}");
            pieces.extend(r["pieces"].as_array().unwrap().iter().cloned());
            if r["state"] == "done" {
                return pieces;
            }
        }
        panic!("no end");
    };
    let b64 = |n: usize| glassine_assistant_client::b64::encode(&vec![5u8; n]);
    for (i, (cap, input, options)) in [
        ("answer", json!({"text": "hi", "images": [{"format": "png", "data": b64(3)}]}), json!({"speak": true})),
        ("transform", json!({"text": "Hallo Welt. Zweiter Satz."}), json!({"transformation": "summarize"})),
        ("transcribe", json!({"audio": {"format": "wav", "data": b64(12)}}), json!({})),
        ("speak", json!({"text": "Eins. Zwei."}), json!({"voice": "voice-1"})),
        ("describe", json!({"image": {"format": "png", "data": b64(6)}}), json!({"question": "what?"})),
    ]
    .into_iter()
    .enumerate()
    {
        let req = format!("r{i}");
        assert_eq!(say(begin(&req, cap, input, options, false))["ok"], true, "{cap}");
        let pieces = run(&mut say, &req);
        assert!(!pieces.is_empty(), "{cap}");
        // after done the request is gone
        assert!(say(json!({"op": "step", "request": req})).get("error").is_some());
    }

    // streamed audio: input, then steps ask for more input, then the final text
    assert_eq!(
        say(begin(
            "s1",
            "transcribe",
            json!({"audio": {"format": "pcm_s16le", "rate": 16000, "stream": true}}),
            json!({}),
            true
        ))["ok"],
        true
    );
    assert_eq!(say(json!({"op": "input", "request": "s1", "audio": b64(12), "last": false}))["ok"], true);
    let r = say(json!({"op": "step", "request": "s1"}));
    assert!(step.is_valid(&r), "{r}");
    assert_eq!(r["state"], "input");
    assert_eq!(say(json!({"op": "input", "request": "s1", "audio": b64(12), "last": true}))["ok"], true);
    let last = run(&mut say, "s1");
    assert_eq!(last.last().unwrap()["kind"], "text");
    // input to a request that takes none
    say(begin("n1", "answer", json!({"text": "x"}), json!({}), false));
    assert_eq!(
        say(json!({"op": "input", "request": "n1", "audio": b64(3), "last": true}))["error"]["code"],
        "bad-request"
    );

    // stop, also of an unknown request; conversations
    say(begin("k1", "answer", json!({"text": "x"}), json!({}), false));
    assert_eq!(say(json!({"op": "stop", "request": "k1"}))["ok"], true);
    assert_eq!(say(json!({"op": "stop", "request": "nobody"}))["ok"], true);
    let mut c = begin("k2", "answer", json!({"text": "x"}), json!({}), false);
    c["conversation"] = json!("c1");
    c["instruction"] = json!("short");
    assert_eq!(say(c)["ok"], true);
    run(&mut say, "k2");
    assert_eq!(say(json!({"op": "drop", "conversation": "c1"}))["ok"], true);
    assert_eq!(say(json!({"op": "drop", "conversation": "unknown"}))["ok"], true);
    drop(say);
    // stdin closed: the engine leaves with status 0
    drop(stdin);
    assert!(child.wait().unwrap().success());
}
