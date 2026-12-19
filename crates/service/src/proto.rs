// SPDX-License-Identifier: GPL-2.0-or-later
//! The interface's vocabulary (docs/service.md): error codes, and how replies and events are
//! written.

use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

pub const VERSION: u64 = 1;

/// Every error code the interface uses (docs/service.schema.json lists the same).
pub const ERROR_CODES: &[&str] = &[
    "bad-request",
    "unknown-method",
    "unknown-caller",
    "permission-needed",
    "not-allowed",
    "not-yours",
    "not-enough-memory",
    "no-model",
    "unsupported",
    "too-large",
    "busy",
    "unavailable",
    "failed",
];

/// An error answer. `permission` and `state` say which permission is missing and whether
/// the person was never asked or refused (FR-004).
#[derive(Debug, Clone)]
pub struct Fail {
    pub code: &'static str,
    pub message: String,
    pub permission: Option<&'static str>,
    pub state: Option<&'static str>,
}

impl Fail {
    pub fn new(code: &'static str, message: impl Into<String>) -> Fail {
        debug_assert!(ERROR_CODES.contains(&code), "{code}");
        Fail { code, message: message.into(), permission: None, state: None }
    }
    pub fn bad(message: impl Into<String>) -> Fail {
        Fail::new("bad-request", message)
    }
    pub fn to_json(&self) -> Value {
        let mut e = json!({"code": self.code, "message": self.message});
        if let Some(p) = self.permission {
            e["permission"] = json!(p);
        }
        if let Some(s) = self.state {
            e["state"] = json!(s);
        }
        e
    }
}

pub type Reply = Result<Value, Fail>;

pub fn response(id: &Value, r: &Reply) -> Value {
    match r {
        Ok(v) => json!({"id": id, "result": v}),
        Err(f) => json!({"id": id, "error": f.to_json()}),
    }
}

/// How many lines a client may have waiting before the scheduler stops serving it (a client
/// that doesn't read must not hold the model back for the others).
pub const BACKLOG: usize = 64;

/// Where a connection's lines go: a queue read by that connection's writer thread.
#[derive(Clone)]
pub struct ConnTx {
    pub tx: Sender<String>,
    pub pending: Arc<AtomicUsize>,
}

impl ConnTx {
    pub fn send(&self, v: &Value) {
        self.pending.fetch_add(1, Ordering::SeqCst);
        if self.tx.send(v.to_string()).is_err() {
            self.pending.fetch_sub(1, Ordering::SeqCst);
        }
    }
    pub fn backlog(&self) -> usize {
        self.pending.load(Ordering::SeqCst)
    }
}
