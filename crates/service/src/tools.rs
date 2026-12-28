// SPDX-License-Identifier: GPL-2.0-or-later
//! The tools other parts of the system offer (spec 003, docs/tools.md): reading their declarations,
//! checking a call against them, and running a provider's program for one call, bounded in time and
//! size. Nothing a tool is given or returns is logged or kept.

use serde_json::{json, Map, Value};
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The most calls one request may make.
pub const MAX_CALLS: u32 = 4;
/// The person has this long to answer; no answer is a no (FR-006).
pub const ASK_TIME: Duration = Duration::from_secs(600);
/// The longest result the model is given, in characters.
const MAX_RESULT: usize = 4000;
/// The longest line the person is asked with.
const MAX_SUMMARY: usize = 300;
const MAX_OUTPUT: u64 = 64 << 10;

#[derive(Clone, Debug)]
pub struct Tool {
    pub name: String,
    pub title: String,
    pub description: String,
    pub changes: bool,
    pub parameters: Value,
}

#[derive(Clone, Debug)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub description: String,
    pub command: Vec<String>,
    pub tools: Vec<Tool>,
}

fn good_name(s: &str) -> bool {
    s.len() <= 48
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The subset of JSON Schema a declaration may use (docs/tools.md).
fn good_parameters(p: &Value) -> bool {
    let Some(o) = p.as_object() else { return false };
    if o.get("type").is_some_and(|t| t != "object") {
        return false;
    }
    let empty = Map::new();
    let props = match o.get("properties") {
        None => &empty,
        Some(Value::Object(m)) => m,
        Some(_) => return false,
    };
    let types = props.iter().all(|(k, v)| {
        good_name(k)
            && match v.get("type").and_then(|t| t.as_str()) {
                Some("string") => v
                    .get("enum")
                    .map_or(true, |e| e.as_array().is_some_and(|a| !a.is_empty() && a.iter().all(|s| s.is_string()))),
                Some("integer" | "number" | "boolean") => v.get("enum").is_none(),
                _ => false,
            }
    });
    let required = match o.get("required") {
        None => true,
        Some(Value::Array(a)) => a.iter().all(|r| r.as_str().is_some_and(|r| props.contains_key(r))),
        Some(_) => false,
    };
    types && required
}

/// The device's language ("de"), from the session's environment; "" when there is none.
pub fn language() -> String {
    let v = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().filter_map(|k| std::env::var(k).ok()).find(|v| !v.is_empty());
    let v = v.unwrap_or_default();
    v.split(['_', '.', '@']).next().unwrap_or("").to_string()
}

/// A text for the person: `key[lang]` where there is one, else `key` (docs/tools.md).
pub fn worded(v: &Value, key: &str, lang: &str) -> Option<String> {
    let of = |k: &str| v.get(k).and_then(|s| s.as_str()).filter(|s| !s.is_empty()).map(str::to_string);
    let plain = of(key)?;
    Some(of(&format!("{key}[{lang}]")).unwrap_or(plain))
}

fn parse(id: &str, v: &Value, lang: &str) -> Option<Provider> {
    let s = |v: &Value, k: &str| v.get(k).and_then(|s| s.as_str()).filter(|s| !s.is_empty()).map(str::to_string);
    if v.get("version")? != 1 || s(v, "id")? != id {
        return None;
    }
    let command: Vec<String> =
        v.get("command")?.as_array()?.iter().map(|c| c.as_str().map(str::to_string)).collect::<Option<_>>()?;
    if !command.first()?.starts_with('/') {
        return None;
    }
    let mut tools: Vec<Tool> = Vec::new();
    for t in v.get("tools")?.as_array()? {
        let name = s(t, "name")?;
        let parameters = t.get("parameters").cloned().unwrap_or(json!({"type": "object", "properties": {}}));
        if !good_name(&name) || !good_parameters(&parameters) || tools.iter().any(|o| o.name == name) {
            return None;
        }
        tools.push(Tool {
            title: worded(t, "title", lang)?,
            description: s(t, "description")?,
            changes: t.get("changes")?.as_bool()?,
            name,
            parameters,
        });
    }
    if tools.is_empty() {
        return None;
    }
    Some(Provider {
        id: id.to_string(),
        name: worded(v, "name", lang)?,
        description: worded(v, "description", lang).unwrap_or_default(),
        command,
        tools,
    })
}

/// Every provider installed, by id. A declaration that isn't valid is left out as a whole.
pub fn load(dir: &Path) -> Vec<Provider> {
    let lang = language();
    let mut out: Vec<Provider> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let id = p.file_name()?.to_str()?.strip_suffix(".json")?.to_string();
            parse(&id, &serde_json::from_str(&std::fs::read_to_string(&p).ok()?).ok()?, &lang)
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// What an app is told of the providers (`tools.list`).
pub fn list(all: &[Provider]) -> Value {
    json!({"providers": all.iter().map(|p| json!({
        "id": p.id, "name": p.name, "description": p.description,
        "tools": p.tools.iter().map(|t| json!({"name": t.name, "title": t.title, "changes": t.changes})).collect::<Vec<_>>(),
    })).collect::<Vec<_>>()})
}

/// What the model is offered. Of two tools with one name the first provider's counts.
pub fn offer(providers: &[Provider]) -> Value {
    let mut seen: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for t in providers.iter().flat_map(|p| &p.tools) {
        if !seen.contains(&t.name.as_str()) {
            seen.push(&t.name);
            out.push(json!({"name": t.name, "description": t.description, "parameters": t.parameters}));
        }
    }
    Value::Array(out)
}

pub fn find<'a>(providers: &'a [Provider], tool: &str) -> Option<(&'a Provider, &'a Tool)> {
    providers.iter().find_map(|p| p.tools.iter().find(|t| t.name == tool).map(|t| (p, t)))
}

/// FR-005: the arguments against the declaration.
pub fn check(t: &Tool, args: &Value) -> Result<(), String> {
    let Some(args) = args.as_object() else { return Err("the arguments are not an object".into()) };
    let empty = Map::new();
    let props = t.parameters.get("properties").and_then(|p| p.as_object()).unwrap_or(&empty);
    for r in t.parameters.get("required").and_then(|r| r.as_array()).into_iter().flatten() {
        let r = r.as_str().unwrap_or("");
        if !args.contains_key(r) {
            return Err(format!("{r} is missing"));
        }
    }
    for (k, v) in args {
        let Some(p) = props.get(k) else { return Err(format!("there is no argument {k}")) };
        let ok = match p["type"].as_str() {
            Some("string") => {
                v.as_str().is_some_and(|s| p["enum"].as_array().map_or(true, |e| e.iter().any(|x| x == s)))
            }
            Some("boolean") => v.is_boolean(),
            Some(ty) => v.as_f64().is_some_and(|n| {
                (ty == "number" || v.is_i64() || v.is_u64())
                    && p["minimum"].as_f64().map_or(true, |m| n >= m)
                    && p["maximum"].as_f64().map_or(true, |m| n <= m)
            }),
            None => false,
        };
        if !ok {
            return Err(format!("{k} has a value that isn't possible"));
        }
    }
    Ok(())
}

/// One line, without control characters, cut.
fn line(s: &str, max: usize) -> String {
    let s: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    cut(s.trim(), max)
}

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max - 1).chain(std::iter::once('…')).collect()
}

/// What a call of a provider's program came to. `Err`: the words for it (the program's own, or empty
/// when it broke the contract).
pub type Outcome = Result<Done, String>;

#[derive(Debug, Default, PartialEq)]
pub struct Done {
    /// `prepare`: what the person is asked
    pub summary: String,
    /// `prepare`: what `run` is given instead of the call's own arguments
    pub arguments: Option<Value>,
    /// `run`: what the model is told
    pub result: String,
}

/// Runs a provider's program for one call (docs/tools.md, The program). Blocks up to `time`.
pub fn run(command: &[String], op: &str, tool: &str, args: &Value, said: &str, time: Duration) -> Outcome {
    let msg = json!({"version": 1, "op": op, "tool": tool, "arguments": args, "said": said}).to_string() + "\n";
    let out = exec(command, msg.as_bytes(), time).ok_or_else(String::new)?;
    let v: Value = serde_json::from_slice(&out).map_err(|_| String::new())?;
    let text = |k: &str| v.get(k).and_then(|s| s.as_str()).map(str::trim).filter(|s| !s.is_empty());
    match v.get("ok").and_then(|o| o.as_bool()) {
        Some(false) => Err(line(text("error").unwrap_or(""), MAX_SUMMARY)),
        Some(true) if op == "prepare" => Ok(Done {
            summary: line(text("summary").ok_or_else(String::new)?, MAX_SUMMARY),
            arguments: v.get("arguments").filter(|a| a.is_object()).cloned(),
            ..Done::default()
        }),
        Some(true) => Ok(Done { result: cut(text("result").ok_or_else(String::new)?, MAX_RESULT), ..Done::default() }),
        None => Err(String::new()),
    }
}

/// The program's stdout, `None` when it fails, is late or writes too much. It runs in a process group
/// of its own, so what it started ends with it.
fn exec(command: &[String], input: &[u8], time: Duration) -> Option<Vec<u8>> {
    let end = Instant::now() + time;
    let mut child = Command::new(command.first()?)
        .args(&command[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let pid = child.id() as i32;
    let (mut stdin, stdout) = (child.stdin.take()?, child.stdout.take()?);
    let input = input.to_vec();
    std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let ok = stdout.take(MAX_OUTPUT + 1).read_to_end(&mut out).is_ok();
        let _ = tx.send((ok && out.len() as u64 <= MAX_OUTPUT).then_some(out));
    });
    let out = rx.recv_timeout(time).ok().flatten();
    let mut status = None;
    while out.is_some() && Instant::now() < end {
        match child.try_wait() {
            Ok(Some(s)) => {
                status = Some(s);
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => break,
        }
    }
    if status.is_none() {
        // SAFETY: a signal to the process group this function made; its leader is not reaped yet
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        let _ = child.wait();
    }
    out.filter(|_| status.is_some_and(|s| s.success()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decl() -> Value {
        json!({"version": 1, "id": "org.example.T", "name": "T", "description": "d", "command": ["/bin/true"], "tools": [
            {"name": "set_light", "title": "Set", "description": "d", "changes": true, "parameters": {"type": "object",
             "properties": {"percent": {"type": "integer", "minimum": 0, "maximum": 100}, "how": {"type": "string", "enum": ["a", "b"]}},
             "required": ["percent"]}},
            {"name": "off", "title": "Off", "description": "d", "changes": true}]})
    }

    #[test]
    fn people_read_the_devices_language() {
        let mut d = decl();
        d["name[de]"] = json!("Prüfung");
        d["tools"][0]["title[de]"] = json!("Einstellen");
        d["tools"][1]["title[de]"] = json!("");
        let p = parse("org.example.T", &d, "de").unwrap();
        assert_eq!(
            (p.name.as_str(), p.tools[0].title.as_str(), p.tools[1].title.as_str()),
            ("Prüfung", "Einstellen", "Off")
        );
        assert_eq!(p.tools[0].name, "set_light");
        assert_eq!(parse("org.example.T", &d, "fr").unwrap().tools[0].title, "Set");
    }

    #[test]
    fn a_declaration_is_taken_whole_or_not_at_all() {
        assert_eq!(parse("org.example.T", &decl(), "").unwrap().tools.len(), 2);
        assert!(parse("org.example.U", &decl(), "").is_none());
        for (at, v) in [
            ("/version", json!(2)),
            ("/command", json!([])),
            ("/command/0", json!("relative")),
            ("/tools", json!([])),
            ("/tools/0/name", json!("Bad name")),
            ("/tools/0/name", json!("off")),
            ("/tools/0/changes", json!("no")),
            ("/tools/0/parameters/properties/percent/type", json!("object")),
            ("/tools/0/parameters/required/0", json!("nope")),
        ] {
            let mut d = decl();
            *d.pointer_mut(at).unwrap() = v;
            assert!(parse("org.example.T", &d, "").is_none(), "{at}");
        }
        // what changes something has to say so
        let mut d = decl();
        d["tools"][0].as_object_mut().unwrap().remove("changes");
        assert!(parse("org.example.T", &d, "").is_none());
    }

    #[test]
    fn arguments_are_checked() {
        let p = parse("org.example.T", &decl(), "").unwrap();
        let t = &p.tools[0];
        assert!(check(t, &json!({"percent": 40})).is_ok());
        assert!(check(t, &json!({"percent": 40, "how": "b"})).is_ok());
        for bad in [
            json!({}),
            json!({"percent": 101}),
            json!({"percent": 1.5}),
            json!({"percent": "40"}),
            json!({"percent": 1, "how": "c"}),
            json!({"percent": 1, "x": 1}),
            json!([]),
        ] {
            assert!(check(t, &bad).is_err(), "{bad}");
        }
    }

    fn sh(script: &str, op: &str, secs: f64) -> Outcome {
        let c: Vec<String> = ["/bin/sh", "-c", script].map(String::from).to_vec();
        run(&c, op, "t", &json!({}), "", Duration::from_secs_f64(secs))
    }

    #[test]
    fn a_program_that_keeps_to_the_contract() {
        let r = sh(r#"read l; echo '{"ok":true,"result":" Done. "}'"#, "run", 5.0).unwrap();
        assert_eq!(r.result, "Done.");
        let r = sh(r#"echo '{"ok":true,"summary":"Do\nit","arguments":{"a":1}}'"#, "prepare", 5.0).unwrap();
        assert_eq!((r.summary.as_str(), r.arguments), ("Do it", Some(json!({"a": 1}))));
        assert_eq!(sh(r#"echo '{"ok":false,"error":"No day."}'"#, "run", 5.0), Err("No day.".into()));
    }

    #[test]
    fn a_program_that_does_not() {
        for s in [
            "exit 0",
            "echo hello",
            r#"echo '{"ok":true}'"#,
            r#"echo '{"ok":true,"result":"x"}'; exit 1"#,
            r#"yes | head -c 100000"#,
        ] {
            assert_eq!(sh(s, "run", 5.0), Err(String::new()), "{s}");
        }
        let c: Vec<String> = vec!["/nonexistent".into()];
        assert!(run(&c, "run", "t", &json!({}), "", Duration::from_secs(1)).is_err());
        // late, also when it left something running that holds its output open
        for s in ["sleep 30", r#"echo '{"ok":true,"result":"x"}'; exec >&-; sleep 30"#, "sleep 30 & exit 0"] {
            let t = Instant::now();
            assert!(sh(s, "run", 0.3).is_err(), "{s}");
            assert!(t.elapsed() < Duration::from_secs(3), "{s}");
        }
    }
}
