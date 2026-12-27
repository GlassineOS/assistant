// SPDX-License-Identifier: GPL-2.0-or-later
//! The published schema (docs/service.schema.json) against the documentation's examples and
//! against what the service really says: FR-009, FR-011, Acceptance 10.

use crate::harness::*;
use crate::{sample, CAPABILITIES};
use glassine_assistant_client::Options;
use glassine_assistant_service::proto::ERROR_CODES;
use jsonschema::Validator;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn schema() -> Value {
    serde_json::from_str(&std::fs::read_to_string(root().join("docs/service.schema.json")).unwrap()).unwrap()
}

/// A validator for one definition of the schema (`#/$defs/...`).
fn validator(schema: &Value, reference: &str) -> Validator {
    let mut s = json!({"$schema": schema["$schema"], "$ref": reference});
    s["$defs"] = schema["$defs"].clone();
    jsonschema::validator_for(&s).unwrap()
}

fn check(v: &Validator, what: &str, value: &Value) {
    let errors: Vec<String> = v.iter_errors(value).map(|e| format!("{e} at {}", e.instance_path)).collect();
    assert!(errors.is_empty(), "{what}: {value}\n  {}", errors.join("\n  "));
}

/// Checks a whole conversation of lines: (sent by the app, the line).
fn check_session(schema: &Value, name: &str, lines: &[(bool, Value)]) -> Vec<String> {
    let (req, resp, ev) = (
        validator(schema, "#/$defs/request"),
        validator(schema, "#/$defs/response"),
        validator(schema, "#/$defs/event"),
    );
    let mut methods: HashMap<String, String> = HashMap::new();
    let mut used = Vec::new();
    for (from_app, line) in lines {
        let what = name.to_string();
        if *from_app {
            check(&req, &what, line);
            let m = line["method"].as_str().unwrap().to_string();
            if let Some(id) = line.get("id") {
                methods.insert(id.to_string(), m.clone());
            }
            if let Some(cap) = line["params"]["capability"].as_str() {
                used.push(format!("{m}:{cap}"));
            }
            used.push(m);
        } else if line.get("event").is_some() {
            check(&ev, &what, line);
        } else {
            check(&resp, &what, line);
            if let Some(result) = line.get("result") {
                let m = methods
                    .get(&line["id"].to_string())
                    .unwrap_or_else(|| panic!("{name}: a response to no request: {line}"));
                check(
                    &validator(schema, &format!("#/$defs/methods/{m}/result")),
                    &format!("{name} {m} result"),
                    result,
                );
            }
        }
    }
    used
}

// Acceptance: the schema validates every example in the documentation, and the examples
// cover every method and every capability (FR-011).
#[test]
fn the_schema_validates_every_example_in_the_documentation() {
    let schema = schema();
    let dir = root().join("docs/examples");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    assert!(files.len() >= 8, "only {} examples", files.len());
    let mut used = Vec::new();
    for f in files {
        let name = f.file_name().unwrap().to_string_lossy().into_owned();
        let ex: Value =
            serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(ex["title"].is_string(), "{name}: a title");
        let lines: Vec<(bool, Value)> = ex["lines"]
            .as_array()
            .unwrap_or_else(|| panic!("{name}: lines"))
            .iter()
            .map(|l| (l["from"] == "app", l["line"].clone()))
            .collect();
        assert!(!lines.is_empty());
        used.extend(check_session(&schema, &name, &lines));
    }
    let methods = schema["$defs"]["request"]["properties"]["method"]["enum"].as_array().unwrap().clone();
    for m in methods {
        assert!(used.contains(&m.as_str().unwrap().to_string()), "no example of {m}");
    }
    for cap in CAPABILITIES {
        assert!(used.contains(&format!("request.start:{cap}")), "no example of {cap}");
    }
    // the streamed form of transcribe, and every error the interface names
    let all = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .collect::<String>();
    assert!(all.contains("\"stream\": true"), "no example of streamed audio");
    for code in ERROR_CODES {
        assert!(all.contains(&format!("\"{code}\"")), "no example of the error {code}");
    }
}

// The schema's error codes are the service's.
#[test]
fn the_schema_and_the_service_name_the_same_errors() {
    let s = schema();
    let mut in_schema: Vec<&str> = s["$defs"]["error"]["properties"]["code"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    let mut in_service: Vec<&str> = ERROR_CODES.to_vec();
    in_schema.sort();
    in_service.sort();
    assert_eq!(in_schema, in_service);
}

// What the service really says, for every method and capability, is what the schema describes.
#[test]
fn the_services_own_lines_match_the_schema() {
    let schema = schema();
    let env = Setup::new().app("org.example.A", false).app("org.example.B", true).start();
    env.permit("org.example.A", Some("allowed"), Some("allowed"));
    let mut raw = env.raw("org.example.A");
    let mut id = 0;
    let mut call = |raw: &mut Raw, m: &str, p: Value| {
        id += 1;
        raw.call(id, m, p)
    };
    call(&mut raw, "hello", json!({}));
    call(&mut raw, "status", json!({}));
    call(&mut raw, "permission.get", json!({}));
    for cap in CAPABILITIES {
        let (input, o) = sample(cap);
        let r = call(
            &mut raw,
            "request.start",
            json!({"capability": cap, "input": input, "options": o.options, "bounds": {"max_chars": 500}}),
        );
        raw.until_end(r["result"]["request"].as_str().unwrap());
    }
    // streamed audio
    let r = call(
        &mut raw,
        "request.start",
        json!({"capability": "transcribe", "input": {"audio": {"format": "pcm_s16le", "rate": 16000, "stream": true}}}),
    );
    let rid = r["result"]["request"].as_str().unwrap().to_string();
    call(&mut raw, "request.input", json!({"request": rid, "audio": "AAAAAAAA"}));
    call(&mut raw, "request.input", json!({"request": rid, "audio": "AAAA", "last": true}));
    raw.until_end(&rid);
    // conversations
    let c = call(&mut raw, "conversation.open", json!({"instruction": "short"}));
    let cid = c["result"]["conversation"].as_str().unwrap().to_string();
    let t = call(&mut raw, "conversation.turn", json!({"conversation": cid, "input": {"text": "hi"}}));
    raw.until_end(t["result"]["request"].as_str().unwrap());
    call(&mut raw, "conversation.close", json!({"conversation": cid}));
    // tools: one that looks, one that is asked for
    env.provider(
        "org.example.Things",
        r#"case "$c" in *prepare*) echo '{"ok":true,"summary":"Do it?"}';; *) echo '{"ok":true,"result":"Done."}';; esac"#,
    );
    env.settings().permission_set_tools("org.example.A", "allowed").unwrap();
    call(&mut raw, "tools.list", json!({}));
    for tool in ["look", "change"] {
        let input = json!({"text": "x", "stub_call": {"name": tool, "arguments": {"arg": "a"}}});
        let p = json!({"capability": "answer", "input": input, "tools": ["org.example.Things"]});
        let r = call(&mut raw, "request.start", p);
        let rid = r["result"]["request"].as_str().unwrap().to_string();
        if tool == "change" {
            while raw.line()["state"] != "ask" {}
            call(&mut raw, "tool.answer", json!({"request": rid, "call": "t1", "allow": true}));
        }
        raw.until_end(&rid);
    }
    // a request that is stopped, and errors of every kind that need no setup
    let r =
        call(&mut raw, "request.start", json!({"capability": "answer", "input": {"text": "x", "stub_words": 3000}}));
    let rid = r["result"]["request"].as_str().unwrap().to_string();
    call(&mut raw, "request.stop", json!({"request": rid}));
    raw.until_end(&rid);
    call(&mut raw, "request.stop", json!({"request": "r777"}));
    // requests the schema itself calls invalid get answered, and the answers are valid
    let mut bad = env.raw("org.example.A");
    let unknown = bad.call(1, "nonsense", json!({}));
    let paint = bad.call(2, "request.start", json!({"capability": "paint"}));
    assert_eq!(unknown["error"]["code"], "unknown-method");
    assert_eq!(paint["error"]["code"], "bad-request");
    let response = validator(&schema, "#/$defs/response");
    check(&response, "unknown method", &unknown);
    check(&response, "bad capability", &paint);
    // the person's tools, as Settings uses them, and as a sandboxed app is refused them
    let mut settings = env.raw(SETTINGS);
    call(&mut settings, "permission.set", json!({"app": "org.example.A", "background": "allowed"}));
    call(&mut settings, "permission.list", json!({}));
    call(&mut settings, "usage.list", json!({"app": "org.example.A"}));
    call(&mut settings, "usage.clear", json!({}));
    // the model installation: the state with no model on offer, the catalog, an install without
    // the licence statement, stopping and removing
    call(&mut settings, "model.state", json!({}));
    call(&mut settings, "model.catalog", json!({}));
    call(&mut settings, "model.install", json!({"accept_license": false}));
    call(&mut settings, "model.cancel", json!({}));
    call(&mut settings, "model.remove", json!({}));
    let mut boxed = env.raw("org.example.B");
    call(&mut boxed, "usage.list", json!({}));
    call(&mut boxed, "request.start", json!({"capability": "answer", "input": {"text": "x"}}));
    for (who, r) in [("A", &raw), ("settings", &settings), ("B", &boxed)] {
        check_session(&schema, who, &r.seen);
    }
    // the refusals carry which permission is missing and why
    let refusals: Vec<&Value> =
        boxed.seen.iter().filter(|(s, v)| !*s && v.get("error").is_some()).map(|(_, v)| &v["error"]).collect();
    assert_eq!(refusals.len(), 2);
    assert_eq!(
        refusals[1],
        &json!({"code": "permission-needed", "message": refusals[1]["message"], "permission": "use", "state": "unasked"})
    );
    let _ = Options::default();
}
