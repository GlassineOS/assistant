// SPDX-License-Identifier: GPL-2.0-or-later
//! Per app, what the person allows (spec 001 FR-003, FR-004): `use` (requests while the app
//! is in front) and `background` (requests also while it is not). Each is `allowed`,
//! `refused` or unasked (not in the file). Kept in
//! `$XDG_CONFIG_HOME/glassine/assistant-apps.json`; only an unsandboxed caller (Settings)
//! changes it through the service. The system's own apps (a list in a data file, one id per
//! line) have `use` without being asked.

use serde_json::{json, Map, Value};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const KINDS: [&str; 2] = ["use", "background"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Allowed,
    Refused,
    Unasked,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Allowed => "allowed",
            State::Refused => "refused",
            State::Unasked => "unasked",
        }
    }
}

#[derive(Clone)]
pub struct Perms {
    file: PathBuf,
    system_apps: PathBuf,
}

impl Perms {
    pub fn new(file: PathBuf, system_apps: PathBuf) -> Perms {
        Perms { file, system_apps }
    }

    fn load(&self) -> Map<String, Value> {
        let v: Value = match fs::read_to_string(&self.file).ok().and_then(|t| serde_json::from_str(&t).ok()) {
            Some(v) => v,
            None => return Map::new(),
        };
        let mut out = Map::new();
        if let Some(apps) = v.get("apps").and_then(|a| a.as_object()) {
            for (app, p) in apps {
                let mut keep = Map::new();
                for k in KINDS {
                    if let Some(s) = p.get(k).and_then(|s| s.as_str()) {
                        if s == "allowed" || s == "refused" {
                            keep.insert(k.to_string(), json!(s));
                        }
                    }
                }
                if !keep.is_empty() {
                    out.insert(app.clone(), Value::Object(keep));
                }
            }
        }
        out
    }

    /// The system's own apps: allowed `use` without being asked.
    pub fn system_app(&self, app: &str) -> bool {
        match fs::read_to_string(&self.system_apps) {
            Ok(t) => t
                .lines()
                .map(|l| l.split('#').next().unwrap_or("").trim())
                .any(|l| l == app),
            Err(_) => false,
        }
    }

    /// The person's choice wins over the system list; unasked when neither says.
    pub fn state(&self, app: &str, kind: &str) -> State {
        let stored = self
            .load()
            .get(app)
            .and_then(|p| p.get(kind))
            .and_then(|s| s.as_str().map(str::to_string));
        match stored.as_deref() {
            Some("allowed") => State::Allowed,
            Some("refused") => State::Refused,
            _ => {
                if kind == "use" && self.system_app(app) {
                    State::Allowed
                } else {
                    State::Unasked
                }
            }
        }
    }

    pub fn all_states(&self, app: &str) -> Value {
        json!({"use": self.state(app, "use").as_str(), "background": self.state(app, "background").as_str()})
    }

    /// Every app the person has made a choice for, and the system's apps.
    pub fn list(&self) -> Value {
        let mut apps: Vec<String> = self.load().keys().cloned().collect();
        if let Ok(t) = fs::read_to_string(&self.system_apps) {
            for l in t.lines() {
                let l = l.split('#').next().unwrap_or("").trim();
                if !l.is_empty() && !apps.iter().any(|a| a == l) {
                    apps.push(l.to_string());
                }
            }
        }
        apps.sort();
        let mut m = Map::new();
        for a in apps {
            let st = self.all_states(&a);
            m.insert(a, st);
        }
        Value::Object(m)
    }

    /// `value`: allowed, refused, or None (back to unasked).
    pub fn set(&self, app: &str, kind: &str, value: Option<&str>) -> io::Result<()> {
        let mut apps = self.load();
        let mut p = apps
            .remove(app)
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        match value {
            Some(v) => {
                p.insert(kind.to_string(), json!(v));
            }
            None => {
                p.remove(kind);
            }
        }
        if !p.is_empty() {
            apps.insert(app.to_string(), Value::Object(p));
        }
        write_json(&self.file, &json!({"version": 1, "apps": apps}))
    }
}

pub fn write_json(file: &Path, v: &Value) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(v).unwrap_or_default())?;
    fs::rename(&tmp, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gas-perms-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn states_and_system_apps() {
        let d = tmp("a");
        fs::write(d.join("system-apps"), "# the system's own\norg.glassine.Assistant\norg.glassine.Keyboard # kb\n").unwrap();
        let p = Perms::new(d.join("apps.json"), d.join("system-apps"));
        assert_eq!(p.state("org.example.A", "use"), State::Unasked);
        assert_eq!(p.state("org.glassine.Keyboard", "use"), State::Allowed);
        // background is never on unless the person turns it on
        assert_eq!(p.state("org.glassine.Keyboard", "background"), State::Unasked);
        p.set("org.example.A", "use", Some("allowed")).unwrap();
        p.set("org.example.A", "background", Some("refused")).unwrap();
        assert_eq!(p.state("org.example.A", "use"), State::Allowed);
        assert_eq!(p.state("org.example.A", "background"), State::Refused);
        // the person's choice wins over the system list
        p.set("org.glassine.Keyboard", "use", Some("refused")).unwrap();
        assert_eq!(p.state("org.glassine.Keyboard", "use"), State::Refused);
        p.set("org.glassine.Keyboard", "use", None).unwrap();
        assert_eq!(p.state("org.glassine.Keyboard", "use"), State::Allowed);
        let v: Value = serde_json::from_str(&fs::read_to_string(d.join("apps.json")).unwrap()).unwrap();
        assert_eq!(v["version"], 1);
        assert!(p.list().get("org.example.A").is_some());
    }

    #[test]
    fn a_broken_file_is_no_choices() {
        let d = tmp("b");
        fs::write(d.join("apps.json"), "{not json").unwrap();
        let p = Perms::new(d.join("apps.json"), d.join("none"));
        assert_eq!(p.state("org.example.A", "use"), State::Unasked);
    }
}
