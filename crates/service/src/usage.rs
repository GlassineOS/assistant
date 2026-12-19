// SPDX-License-Identifier: GPL-2.0-or-later
//! The usage list (spec 001 FR-005, FR-007): per app, when it used which capability and how
//! long the service computed for it. Nothing of what was sent or received. A private
//! request leaves no entry. Kept in `$XDG_STATE_HOME/glassine/assistant-usage.json` so the
//! person sees it in Settings after the service has left; they can clear it.

use crate::perms::write_json;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

/// Entries kept, newest last; older ones fall off.
const KEEP: usize = 1000;

#[derive(Clone)]
pub struct Usage {
    file: PathBuf,
}

impl Usage {
    pub fn new(file: PathBuf) -> Usage {
        Usage { file }
    }

    fn load(&self) -> Vec<Value> {
        fs::read_to_string(&self.file)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.get("entries").and_then(|e| e.as_array().cloned()))
            .unwrap_or_default()
    }

    fn save(&self, entries: &[Value]) {
        let _ = write_json(&self.file, &json!({"version": 1, "entries": entries}));
    }

    pub fn add(&self, app: &str, capability: &str, started: u64, compute_ms: u64) {
        let mut e = self.load();
        e.push(json!({"app": app, "capability": capability, "started": started, "compute_ms": compute_ms}));
        if e.len() > KEEP {
            let cut = e.len() - KEEP;
            e.drain(..cut);
        }
        self.save(&e);
    }

    pub fn list(&self, app: Option<&str>) -> Vec<Value> {
        self.load()
            .into_iter()
            .filter(|e| app.map_or(true, |a| e["app"] == a))
            .collect()
    }

    pub fn clear(&self, app: Option<&str>) {
        let keep: Vec<Value> = match app {
            None => Vec::new(),
            Some(a) => self.load().into_iter().filter(|e| e["app"] != a).collect(),
        };
        self.save(&keep);
    }
}
