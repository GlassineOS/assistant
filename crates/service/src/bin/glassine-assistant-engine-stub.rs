// SPDX-License-Identifier: GPL-2.0-or-later
//! glassine-assistant-engine-stub: a stand-in engine behind the line contract of
//! docs/engine.md, deterministic, with no model. It lets every behaviour of the front be
//! tested on the host: it echoes and transforms text word by word (one piece per step), makes
//! fake audio, counts streamed audio, and keeps conversations.
//!
//!   glassine-assistant-engine-stub [--step-ms N] [--load-ms N] [--max-parallel N]
//!       [--max-convs N] [--memory-bytes N] [--fail-load] [--no-tools] [--max-step-ms N]
//!
//! Test hooks in a request's `input` (a real engine ignores unknown fields): `stub_words`
//! (answer with that many words), `stub_crash` (exit at `begin`), `stub_hang` (never answer a
//! `step`), `stub_draft` (answer through a stand-in for speculative decoding: a draft guesses
//! words, a guess is kept only when the model's own next word is the same, FR-023; the answer
//! must be the same with and without it), `stub_call` (`{"name", "arguments"}`: call that tool; a
//! result that has the word AGAIN in it is answered with the same call while calls are allowed).

use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, Write};
use std::time::Duration;

struct Args {
    step_ms: u64,
    load_ms: u64,
    max_parallel: u64,
    max_convs: usize,
    memory_bytes: u64,
    fail_load: bool,
    no_tools: bool,
    max_step_ms: u64,
}

struct Job {
    pieces: VecDeque<Value>,
    stream: Option<Stream>,
    hang: bool,
    call: Option<Value>,
}

struct Stream {
    bytes: usize,
    fresh: bool,
    last: bool,
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

fn text_pieces(ws: &[String]) -> VecDeque<Value> {
    ws.iter()
        .enumerate()
        .map(|(i, w)| json!({"kind": "text", "text": if i + 1 < ws.len() { format!("{w} ") } else { w.clone() }}))
        .collect()
}

/// A draft guesses the next word (wrong for every third one); the model's own word decides.
/// The result is always the model's words (FR-023).
fn with_draft(model: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for (i, own) in model.iter().enumerate() {
        let guess = if i % 3 == 2 { format!("{own}?") } else { own.clone() };
        out.push(if &guess == own { guess } else { own.clone() });
    }
    out
}

fn fake_audio(sentence: &str) -> Value {
    // deterministic 16-bit mono "audio": 10 ms per character at 16 kHz
    let n = sentence.chars().count().max(1) * 160;
    let mut bytes = Vec::with_capacity(n * 2);
    for i in 0..n {
        let s = ((i % 64) as i16 - 32) * 256;
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    json!({"kind": "audio", "format": "pcm_s16le", "rate": 16000, "channels": 1,
           "data": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes), "text": sentence})
}

fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in text.chars() {
        cur.push(c);
        if matches!(c, '.' | '!' | '?') {
            out.push(cur.trim().to_string());
            cur.clear();
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn transform(kind: &str, text: &str, o: &Value) -> String {
    let ws = words(text);
    match kind {
        "summarize" => sentences(text).first().cloned().unwrap_or_default(),
        "shorten" => ws[..ws.len().div_ceil(2)].join(" "),
        "bullets" => ws.iter().map(|w| format!("- {w}")).collect::<Vec<_>>().join("\n"),
        "fix" => {
            let t = ws.join(" ");
            let mut c = t.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
        "rewrite" => format!("[{}] {}", o.get("tone").and_then(|t| t.as_str()).unwrap_or("plain"), ws.join(" ")),
        "translate" => format!("[{}] {}", o.get("language").and_then(|t| t.as_str()).unwrap_or("en"), ws.join(" ")),
        _ => format!("[{}] {}", o.get("instruction").and_then(|t| t.as_str()).unwrap_or(""), ws.join(" ")),
    }
}

fn b64_len(v: &Value) -> usize {
    v.as_str().map_or(0, |s| s.len() / 4 * 3)
}

fn main() {
    let mut a = Args {
        step_ms: 0,
        load_ms: 0,
        max_parallel: 4,
        max_convs: 8,
        memory_bytes: 0,
        fail_load: false,
        no_tools: false,
        max_step_ms: 200,
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let num = |it: &mut std::iter::Skip<std::env::Args>| it.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        match k.as_str() {
            "--step-ms" => a.step_ms = num(&mut it),
            "--load-ms" => a.load_ms = num(&mut it),
            "--max-parallel" => a.max_parallel = num(&mut it),
            "--max-convs" => a.max_convs = num(&mut it) as usize,
            "--memory-bytes" => a.memory_bytes = num(&mut it),
            "--max-step-ms" => a.max_step_ms = num(&mut it),
            "--fail-load" => a.fail_load = true,
            "--no-tools" => a.no_tools = true,
            _ => {
                eprintln!("glassine-assistant-engine-stub: unknown argument {k}");
                std::process::exit(2);
            }
        }
    }
    let mut jobs: HashMap<String, Job> = HashMap::new();
    // the last tool call of each conversation
    let mut called: HashMap<String, Value> = HashMap::new();
    let mut convs: Vec<(String, u32)> = Vec::new();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    let mut loaded = false;
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let m: Value = match serde_json::from_str(&line) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let id = m["id"].clone();
        let mut reply = json!({"id": id, "ok": true});
        let err = |code: &str| json!({"id": id, "error": {"code": code, "message": "stub"}});
        let req = m["request"].as_str().unwrap_or("").to_string();
        match m["op"].as_str().unwrap_or("") {
            "hello" => {
                let io = |i: &[&str], o: &[&str], n: &str| json!({"name": n, "inputs": i, "outputs": o});
                reply["version"] = json!(1);
                reply["capabilities"] = json!([
                    io(&["text", "image", "audio"], &["text", "audio"], "answer"),
                    io(&["text"], &["text"], "transform"),
                    io(&["audio"], &["text"], "transcribe"),
                    io(&["text"], &["audio", "play"], "speak"),
                    io(&["image", "text"], &["text"], "describe"),
                ]);
                reply["languages"] = json!([{"code": "de", "quality": "good"}, {"code": "en", "quality": "good"}, {"code": "fr", "quality": "basic"}]);
                reply["voices"] = json!([{"id": "voice-1", "language": "de", "fast": true}, {"id": "voice-2", "language": "en", "fast": false}]);
                reply["max_request_bytes"] = json!(8 << 20);
                reply["max_parallel"] = json!(a.max_parallel);
                reply["max_step_ms"] = json!(a.max_step_ms);
                reply["tools"] = json!(!a.no_tools);
                if a.memory_bytes > 0 {
                    reply["memory_bytes"] = json!(a.memory_bytes);
                }
            }
            "load" => {
                std::thread::sleep(Duration::from_millis(a.load_ms));
                if a.fail_load {
                    reply = err("no-model");
                } else {
                    loaded = true;
                }
            }
            "begin" => {
                let inp = &m["input"];
                let opt = &m["options"];
                if !loaded {
                    reply = err("failed");
                } else if jobs.len() as u64 >= a.max_parallel {
                    reply = err("busy");
                } else if inp["stub_crash"] == true {
                    std::process::exit(3);
                } else {
                    let mut job =
                        Job { pieces: VecDeque::new(), stream: None, hang: inp["stub_hang"] == true, call: None };
                    let conv = m["conversation"].as_str().unwrap_or("").to_string();
                    let turn = m["conversation"].as_str().map(|c| {
                        if let Some(e) = convs.iter_mut().find(|(n, _)| n == c) {
                            e.1 += 1;
                            e.1
                        } else {
                            convs.push((c.to_string(), 1));
                            1
                        }
                    });
                    if convs.len() > a.max_convs {
                        let (gone, _) = convs.remove(0);
                        reply["dropped"] = json!([gone]);
                    }
                    match m["capability"].as_str().unwrap_or("") {
                        "answer" => {
                            let said = inp["text"].as_str().unwrap_or("");
                            let result = inp["tool_result"]["text"].as_str();
                            let may = m["tools"].is_array() && m["call"] != false;
                            if inp["stub_call"].is_object() && may {
                                called.insert(conv.clone(), inp["stub_call"].clone());
                                job.call = Some(inp["stub_call"].clone());
                            } else if may && result.is_some_and(|r| r.contains("AGAIN")) {
                                job.call = called.get(&conv).cloned();
                            }
                            let ws: Vec<String> = if let Some(n) = inp["stub_words"].as_u64() {
                                (1..=n).map(|i| format!("w{i}")).collect()
                            } else if let Some(r) = result {
                                words(&format!("{} came to: {r}", inp["tool_result"]["name"].as_str().unwrap_or("")))
                            } else {
                                let mut w = words(&format!(
                                    "You said: {said}{}",
                                    turn.map(|t| format!(" (turn {t})")).unwrap_or_default()
                                ));
                                if inp.get("images").is_some() {
                                    w.push(format!("[{} image]", inp["images"].as_array().map_or(0, |a| a.len())));
                                }
                                w
                            };
                            let ws = if inp["stub_draft"] == true { with_draft(&ws) } else { ws };
                            job.pieces = if job.call.is_some() { VecDeque::new() } else { text_pieces(&ws) };
                            if opt["speak"] == true {
                                // text and speech interleaved, as the real engine writes a mixed answer:
                                // the speech of every few words follows them (first piece of a
                                // sentence `text` empty, the rest `continued`)
                                let texts: Vec<Value> = std::mem::take(&mut job.pieces).into();
                                for (i, t) in texts.into_iter().enumerate() {
                                    job.pieces.push_back(t);
                                    if i % 3 == 2 || i + 1 == ws.len() {
                                        let mut a = fake_audio("");
                                        a["text"] = json!("");
                                        if i >= 3 {
                                            a["continued"] = json!(true);
                                        }
                                        job.pieces.push_back(a);
                                    }
                                }
                            }
                        }
                        "transform" => {
                            let t = transform(
                                opt["transformation"].as_str().unwrap_or(""),
                                inp["text"].as_str().unwrap_or(""),
                                opt,
                            );
                            job.pieces = text_pieces(&words(&t));
                        }
                        "speak" => {
                            let play = opt["output"] == "play";
                            for s in sentences(inp["text"].as_str().unwrap_or("")) {
                                job.pieces.push_back(if play {
                                    json!({"kind": "played", "text": s})
                                } else {
                                    fake_audio(&s)
                                });
                            }
                        }
                        "describe" => {
                            let n = b64_len(&inp["image"]["data"]);
                            let q = opt["question"].as_str().map(|q| format!(" Question: {q}")).unwrap_or_default();
                            job.pieces = text_pieces(&words(&format!("An image of {n} bytes.{q}")));
                        }
                        "transcribe" => {
                            if inp["audio"]["stream"] == true {
                                job.stream = Some(Stream { bytes: 0, fresh: false, last: false });
                            } else {
                                let n = b64_len(&inp["audio"]["data"]);
                                job.pieces.push_back(json!({"kind": "partial", "text": format!("heard {n} bytes")}));
                                job.pieces
                                    .push_back(json!({"kind": "text", "text": format!("transcript of {n} bytes")}));
                            }
                        }
                        _ => reply = err("unsupported"),
                    }
                    if reply.get("error").is_none() {
                        jobs.insert(req, job);
                    }
                }
            }
            "input" => match jobs.get_mut(&req).and_then(|j| j.stream.as_mut()) {
                Some(s) => {
                    s.bytes += b64_len(&m["audio"]);
                    s.fresh = true;
                    s.last |= m["last"] == true;
                }
                None => reply = err("bad-request"),
            },
            "step" => match jobs.get_mut(&req) {
                None => reply = err("bad-request"),
                Some(j) => {
                    if j.hang {
                        std::thread::sleep(Duration::from_secs(3600));
                    }
                    std::thread::sleep(Duration::from_millis(a.step_ms));
                    let mut pieces = Vec::new();
                    let mut state = "more";
                    if let Some(s) = j.stream.as_mut() {
                        if s.last {
                            pieces.push(json!({"kind": "text", "text": format!("transcript of {} bytes", s.bytes)}));
                            state = "done";
                        } else if s.fresh {
                            s.fresh = false;
                            pieces.push(json!({"kind": "partial", "text": format!("heard {} bytes", s.bytes)}));
                            state = "input";
                        } else {
                            state = "input";
                        }
                    } else if let Some(p) = j.pieces.pop_front() {
                        pieces.push(p);
                        if j.pieces.is_empty() {
                            state = "done";
                        }
                    } else {
                        state = "done";
                    }
                    reply["pieces"] = json!(pieces);
                    reply["state"] = json!(state);
                    if state == "done" {
                        reply["reason"] = json!("finished");
                        if let Some(c) = &j.call {
                            reply["reason"] = json!("tool");
                            reply["pieces"] =
                                json!([{"kind": "tool_call", "name": c["name"], "arguments": c["arguments"]}]);
                        }
                        jobs.remove(&req);
                    }
                }
            },
            "stop" => {
                jobs.remove(&req);
            }
            "drop" => {
                let c = m["conversation"].as_str().unwrap_or("");
                convs.retain(|(n, _)| n != c);
            }
            _ => reply = err("bad-request"),
        }
        if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
            break;
        }
    }
}
