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

/// A valid PNG of `w` x `h` (8-bit gray, a gradient), made by hand: stored deflate blocks.
fn tiny_png(w: u32, h: u32) -> Vec<u8> {
    fn crc(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend(data);
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    }
    let mut raw = Vec::new();
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            raw.push(((x * 255 / w + y * 255 / h) / 2) as u8);
        }
    }
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        z.extend((b.len() as u16).to_le_bytes());
        z.extend((!(b.len() as u16)).to_le_bytes());
        z.extend(*b);
    }
    let (mut a, mut b2) = (1u32, 0u32);
    for &v in &raw {
        a = (a + v as u32) % 65521;
        b2 = (b2 + a) % 65521;
    }
    z.extend(((b2 << 16) | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([8, 0, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// 16-bit mono PCM of `secs` seconds at 16 kHz: a quiet tone.
fn tone(secs: usize) -> Vec<u8> {
    (0..16000 * secs).flat_map(|i| (((i as f32 * 0.07).sin() * 3000.0) as i16).to_le_bytes()).collect()
}

fn wav(pcm: &[u8]) -> Vec<u8> {
    let mut o = b"RIFF".to_vec();
    o.extend((36 + pcm.len() as u32).to_le_bytes());
    o.extend(b"WAVEfmt ");
    o.extend(16u32.to_le_bytes());
    o.extend([1, 0, 1, 0]);
    o.extend(16000u32.to_le_bytes());
    o.extend(32000u32.to_le_bytes());
    o.extend([2, 0, 16, 0]);
    o.extend(b"data");
    o.extend((pcm.len() as u32).to_le_bytes());
    o.extend(pcm);
    o
}

#[test]
fn the_stub_keeps_the_engine_contract() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/engine.schema.json");
    let schema: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let (message, reply) = (validator(&schema, "#/$defs/message"), validator(&schema, "#/$defs/reply"));
    let (hello, step) = (validator(&schema, "#/$defs/replies/hello"), validator(&schema, "#/$defs/replies/step"));

    // with GLASSINE_ENGINE the script runs against that engine: real content, only the
    // capabilities its hello lists, and no assumption about what the text says
    let real = std::env::var("GLASSINE_ENGINE").is_ok();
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
    let offered: Vec<String> =
        h["capabilities"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap().to_string()).collect();
    let answer_takes = |kind: &str, side: &str| {
        h["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "answer" && c[side].as_array().unwrap().iter().any(|k| k == kind))
    };

    let run = |say: &mut dyn FnMut(Value) -> Value, req: &str| -> Vec<Value> {
        let mut pieces = Vec::new();
        for _ in 0..if real { 100_000 } else { 100 } {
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
    let png = glassine_assistant_client::b64::encode(&tiny_png(96, 96));
    let wav_b64 = glassine_assistant_client::b64::encode(&wav(&tone(2)));
    let voice = h["voices"].as_array().and_then(|v| v.first()).map(|v| v["id"].clone()).unwrap_or(json!("voice-1"));
    let cases = if real {
        vec![
            (
                "answer",
                if answer_takes("image", "inputs") {
                    json!({"text": "Say hi in one word.", "images": [{"format": "png", "data": png.clone()}]})
                } else {
                    json!({"text": "Say hi in one word."})
                },
                json!({"speak": answer_takes("audio", "outputs"), "voice": voice}),
            ),
            ("transform", json!({"text": "Hallo Welt. Zweiter Satz."}), json!({"transformation": "summarize"})),
            ("transcribe", json!({"audio": {"format": "wav", "data": wav_b64.clone()}}), json!({"language": "en"})),
            ("speak", json!({"text": "One. Two."}), json!({"voice": voice, "language": "en"})),
            (
                "describe",
                json!({"image": {"format": "png", "data": png.clone()}}),
                json!({"question": "What is this?"}),
            ),
        ]
    } else {
        vec![
            ("answer", json!({"text": "hi", "images": [{"format": "png", "data": b64(3)}]}), json!({"speak": true})),
            ("transform", json!({"text": "Hallo Welt. Zweiter Satz."}), json!({"transformation": "summarize"})),
            ("transcribe", json!({"audio": {"format": "wav", "data": b64(12)}}), json!({})),
            ("speak", json!({"text": "Eins. Zwei."}), json!({"voice": "voice-1"})),
            ("describe", json!({"image": {"format": "png", "data": b64(6)}}), json!({"question": "what?"})),
        ]
    };
    for (i, (cap, input, options)) in cases.into_iter().enumerate() {
        if !offered.iter().any(|c| c == cap) {
            continue;
        }
        let req = format!("r{i}");
        assert_eq!(say(begin(&req, cap, input, options, false))["ok"], true, "{cap}");
        let pieces = run(&mut say, &req);
        assert!(real || !pieces.is_empty(), "{cap}");
        // after done the request is gone
        assert!(say(json!({"op": "step", "request": req})).get("error").is_some());
    }

    // streamed audio: input, then steps ask for more input, then the final text
    if offered.iter().any(|c| c == "transcribe") {
        let chunk = if real { glassine_assistant_client::b64::encode(&tone(1)) } else { b64(12) };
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
        assert_eq!(say(json!({"op": "input", "request": "s1", "audio": chunk, "last": false}))["ok"], true);
        let r = say(json!({"op": "step", "request": "s1"}));
        assert!(step.is_valid(&r), "{r}");
        assert_eq!(r["state"], "input");
        assert_eq!(say(json!({"op": "input", "request": "s1", "audio": chunk, "last": true}))["ok"], true);
        let last = run(&mut say, "s1");
        assert_eq!(last.last().map_or("text", |p| p["kind"].as_str().unwrap()), "text");
    }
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
