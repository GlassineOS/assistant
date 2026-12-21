// SPDX-License-Identifier: GPL-2.0-or-later
//! Installing the model through the service's interface (spec 001 FR-027 to FR-034, Acceptance):
//! the offer, the licence statement, the person's own tools, an installation that goes on
//! without a client, stopping and continuing, and a request answered by the engine afterwards.
//! The "upstream" is a local HTTP server; nothing leaves the machine.

use crate::harness::*;
use glassine_assistant_client::Options;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// GET /name with Range; each 64 KiB of body waits `delay`.
fn serve(files: Vec<(&'static str, Vec<u8>)>, delay: Duration) -> (u16, Arc<Mutex<Vec<Option<u64>>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let r2 = ranges.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (files, ranges) = (files.clone(), r2.clone());
            std::thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let path = line.split_whitespace().nth(1).unwrap_or("/").trim_start_matches('/').to_string();
                let mut range = None;
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        range = v.trim().trim_end_matches('-').parse::<u64>().ok();
                    }
                }
                ranges.lock().unwrap().push(range);
                let mut w = s;
                let Some((_, data)) = files.iter().find(|(n, _)| *n == path) else {
                    let _ = w.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                };
                let start = range.unwrap_or(0) as usize;
                let body = &data[start.min(data.len())..];
                let head = if start > 0 {
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        data.len() - 1,
                        data.len(),
                        body.len()
                    )
                } else {
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
                };
                if w.write_all(head.as_bytes()).is_err() {
                    return;
                }
                for chunk in body.chunks(64 << 10) {
                    if w.write_all(chunk).is_err() || w.flush().is_err() {
                        return;
                    }
                    std::thread::sleep(delay);
                }
            });
        }
    });
    (port, ranges)
}

fn sha(d: &[u8]) -> String {
    Sha256::digest(d).iter().map(|b| format!("{b:02x}")).collect()
}

const LICENSE: &str = "https://example.org/LICENSE";

/// A tiny model: a language model file and a projector with tensors for the three encoders.
fn catalog(port: u16, text: &[u8], mm: &[u8]) -> Value {
    json!({"format": 1, "models": [{
        "id": "test-model", "name": "Test model", "rank": 1, "arch": ["testarch"],
        "source": {"name": "Local test server", "url": "https://example.org/src"},
        "license": {"name": "Test License", "url": LICENSE, "summary": "be kind"},
        "files": [
            {"name": "text.gguf", "url": format!("http://127.0.0.1:{port}/t"), "sha256": sha(text), "size": text.len(), "role": "text"},
            {"name": "mmproj.gguf", "url": format!("http://127.0.0.1:{port}/p"), "sha256": sha(mm), "size": mm.len(), "role": "mmproj"}
        ],
        "post": ["split-mmproj"],
        "manifest": {"format": 1, "text_model": "text.gguf", "memory_bytes": 1000,
            "encoders": {"vision": "mm-vision.gguf", "audio_in": "mm-audio_in.gguf", "speech_out": "mm-speech_out.gguf"}}
    }]})
}

/// A GGUF projector file: header with the three flags, seven small tensors.
fn projector() -> Vec<u8> {
    let names = ["v.a", "mm.0.weight", "a.blk.0", "mm.a.mlp.0.weight", "a.gen.x", "v.b", "a.gen.y"];
    let mut kvs: Vec<u8> = Vec::new();
    let s = |o: &mut Vec<u8>, t: &str| {
        o.extend((t.len() as u64).to_le_bytes());
        o.extend(t.as_bytes());
    };
    for f in ["clip.has_vision_encoder", "clip.has_audio_encoder", "clip.has_gen_audio_encoder"] {
        s(&mut kvs, f);
        kvs.extend(7u32.to_le_bytes());
        kvs.push(1);
    }
    let mut table = Vec::new();
    for (i, n) in names.iter().enumerate() {
        s(&mut table, n);
        table.extend(1u32.to_le_bytes());
        table.extend(8u64.to_le_bytes());
        table.extend(0u32.to_le_bytes());
        table.extend((i as u64 * 32).to_le_bytes());
    }
    let mut f = b"GGUF".to_vec();
    f.extend(3u32.to_le_bytes());
    f.extend((names.len() as u64).to_le_bytes());
    f.extend(3u64.to_le_bytes());
    f.extend(kvs);
    f.extend(table);
    f.resize(f.len().div_ceil(32) * 32, 0);
    for i in 0..names.len() {
        let mut d = vec![i as u8 + 1; 32];
        d[31] = 0;
        f.extend(d);
    }
    f
}

fn wait_state(env: &Env, want: &str, secs: f64) -> Value {
    let mut last = Value::Null;
    wait_until(&format!("model state {want}"), secs, || {
        last = env.client("org.example.Reader").model_state().unwrap();
        last["state"] == want
    });
    last
}

#[test]
fn the_offer_is_visible_to_any_app_and_the_person_alone_installs() {
    let env = Setup::new().installable().app("org.example.Reader", true).start();
    let (port, ranges) = serve(vec![("t", vec![7; 1000]), ("p", projector())], Duration::ZERO);
    env.write_catalog(catalog(port, &[7; 1000], &projector()));
    let mut app = env.client("org.example.Reader");
    let s = app.model_state().unwrap();
    assert_eq!(s["state"], "none");
    assert_eq!(s["offer"]["license"]["url"], LICENSE);
    assert_eq!(app.model_catalog().unwrap()["models"][0]["id"], "test-model");
    // a sandboxed app changes nothing
    for r in [app.model_install(None, true, None), app.model_cancel(), app.model_remove()] {
        assert_eq!(r.unwrap_err().code(), Some("not-allowed"));
    }
    // the person: not without the licence statement
    let mut person = env.settings();
    assert_eq!(person.model_install(None, false, None).unwrap_err().code(), Some("bad-request"));
    assert!(ranges.lock().unwrap().is_empty(), "something was fetched without the licence statement");
    // without a model a request is answered no-model, and the engine is not started
    env.permit("org.example.Reader", Some("allowed"), None);
    let e = app.answer("hi", &Options::default()).unwrap_err();
    assert_eq!(e.code(), Some("no-model"));
    assert_eq!(env.engine()["starts"], 0);
}

#[test]
fn an_installed_model_answers_and_removing_it_ends_that() {
    let env = Setup::new().installable().app("org.example.Reader", true).start();
    let (port, _) = serve(vec![("t", vec![7; 100_000]), ("p", projector())], Duration::ZERO);
    env.write_catalog(catalog(port, &[7; 100_000], &projector()));
    env.permit("org.example.Reader", Some("allowed"), None);
    let mut person = env.settings();
    let s = person.model_install(Some("test-model"), true, Some(LICENSE)).unwrap();
    assert!(["downloading", "verifying", "installing", "installed"].contains(&s["state"].as_str().unwrap()), "{s}");
    let s = wait_state(&env, "installed", 20.0);
    assert_eq!(s["installed"]["by_service"], true);
    assert!(env.dir.join("models/test-model/mm-speech_out.gguf").is_file());
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(env.dir.join("models/model.json")).unwrap()).unwrap();
    assert!(manifest["threads"].as_u64().unwrap() >= 1);
    // the engine (the stub) now answers
    let mut app = env.client("org.example.Reader");
    let out = app.answer("hello", &Options::default()).unwrap();
    assert!(!out.text.is_empty());
    // removing is for the person and needs the assistant to be idle; then it is gone again
    assert_eq!(app.model_remove().unwrap_err().code(), Some("not-allowed"));
    let s = person.model_remove().unwrap();
    assert_eq!(s["state"], "none");
    assert!(!env.dir.join("models/model.json").exists());
    assert_eq!(app.answer("hello", &Options::default()).unwrap_err().code(), Some("no-model"));
}

#[test]
fn the_installation_goes_on_without_a_client_and_continues_after_a_stop() {
    // the service leaves after a second without clients: the installation must keep it up
    let mut env =
        Setup::new().installable().app("org.example.Reader", true).cfg("service_idle_seconds", json!(1)).start();
    let text = vec![9u8; 1_000_000];
    let (port, ranges) = serve(vec![("t", text.clone()), ("p", projector())], Duration::from_millis(400));
    env.write_catalog(catalog(port, &text, &projector()));
    {
        let mut person = env.settings();
        person.model_install(None, true, None).unwrap();
    } // the person's connection is closed
    std::thread::sleep(Duration::from_millis(2600));
    assert!(!env.service_exited(), "the service left while it installed");
    // it is still working; stop it half way
    let s = wait_state(&env, "downloading", 5.0);
    assert!(s["progress"]["done_bytes"].as_u64().unwrap() > 0, "{s}");
    let mut person = env.settings();
    person.model_cancel().unwrap();
    wait_state(&env, "none", 10.0);
    let before = ranges.lock().unwrap().len();
    // started again, it continues where it stopped
    person.model_install(None, true, None).unwrap();
    wait_state(&env, "installed", 30.0);
    let r = ranges.lock().unwrap().clone();
    assert!(r[before..].iter().any(|b| b.is_some_and(|b| b > 0)), "the second start began at the start again: {r:?}");
}

/// The whole thing with the real catalog, the real download (about 1.4 GB) and the real engine:
/// the model is installed from the catalog's entry for this machine, its projector split, and the
/// engine answers a question with it. Opt in with `GLASSINE_TEST_REAL_DOWNLOAD=1` and
/// `GLASSINE_ENGINE=/path/to/glassine-assistant-engine`; skipped otherwise (CI has no network
/// for this and no engine binary). When `GLASSINE_TEST_MM_DIR` names a directory with reference
/// encoder files (`mm-vision.gguf`, ...), the installed ones must be identical to them.
#[test]
fn the_catalogs_model_installs_and_the_engine_answers() {
    let (Some(engine), true) =
        (std::env::var_os("GLASSINE_ENGINE"), std::env::var_os("GLASSINE_TEST_REAL_DOWNLOAD").is_some())
    else {
        eprintln!("skipped: GLASSINE_TEST_REAL_DOWNLOAD and GLASSINE_ENGINE are not set");
        return;
    };
    let catalog = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/models.json");
    let env = Setup::new()
        .installable()
        .app("org.example.Reader", false)
        .cfg("catalog_files", json!([catalog]))
        .cfg("catalog_arch", json!(std::env::consts::ARCH))
        .cfg("cpu_sysfs", json!("/sys/devices/system/cpu"))
        .cfg("engine_command", json!([engine.to_string_lossy(), "--threads", "8"]))
        .cfg("load_timeout_seconds", json!(300))
        // the harness allows a step one second over the engine's promise; a real engine on a shared PC needs more
        .cfg("step_grace_seconds", json!(30))
        .start();
    env.permit("org.example.Reader", Some("allowed"), None);
    let mut person = env.settings();
    let s = person.model_state().unwrap();
    let offer = s["offer"].clone();
    eprintln!("offer: {} ({} bytes)", offer["name"], offer["download_bytes"]);
    person.model_install(None, true, offer["license"]["url"].as_str()).unwrap();
    let start = std::time::Instant::now();
    let mut last = 0;
    wait_until("the real model installs", 3600.0, || {
        let s = person.model_state().unwrap();
        let done = s["progress"]["done_bytes"].as_u64().unwrap_or(0) >> 20;
        if done / 100 != last / 100 {
            eprintln!(
                "  {} MB of {} MB after {:?}",
                done,
                s["progress"]["total_bytes"].as_u64().unwrap_or(0) >> 20,
                start.elapsed()
            );
            last = done;
        }
        assert_ne!(s["state"], "failed", "{s}");
        s["state"] == "installed"
    });
    eprintln!("installed after {:?}", start.elapsed());
    let dir = env.dir.join("models");
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("model.json")).unwrap()).unwrap();
    eprintln!("manifest threads {}, memory_bytes {}", manifest["threads"], manifest["memory_bytes"]);
    if let Some(refs) = std::env::var_os("GLASSINE_TEST_MM_DIR") {
        for p in ["vision", "audio_in", "speech_out"] {
            let id = offer["id"].as_str().unwrap();
            let got = sha_file(&dir.join(id).join(format!("mm-{p}.gguf")));
            let want = sha_file(&std::path::Path::new(&refs).join(format!("mm-{p}.gguf")));
            eprintln!("mm-{p}.gguf sha256 {got} reference {want}");
            assert_eq!(got, want, "mm-{p}.gguf differs from the reference");
        }
    }
    let mut app = env.client("org.example.Reader");
    let out = app
        .answer("What is the capital of France? Answer in one short sentence.", &Options::default().max_chars(300))
        .unwrap();
    eprintln!("answer: {}", out.text);
    assert!(out.text.to_lowercase().contains("paris"), "{}", out.text);
}

fn sha_file(p: &std::path::Path) -> String {
    use std::io::Read;
    let mut f = std::fs::File::open(p).unwrap();
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
