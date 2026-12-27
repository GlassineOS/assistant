// SPDX-License-Identifier: GPL-2.0-or-later
//! Integration tests of the assistant service (spec 001, Acceptance, host level). Each test
//! starts the real `glassine-assistant-service` binary on the stub engine in a temporary
//! session (harness.rs) and talks to it through the client crate. Built only with the
//! `test-hooks` feature (`make check` does).
//!
//! Stated times: a stop reaches the engine after the step in flight, so the service stops a
//! request within one step of the engine plus the service's own work; with the stub's steps
//! of 20 ms the tests allow 200 ms (`STOP_WITHIN`).

mod access;
mod engine;
mod harness;
mod memory;
mod model;
mod scheduling;
mod schema;
mod tools;

use glassine_assistant_client::{b64, Options};
use serde_json::{json, Value};

pub const CAPABILITIES: [&str; 5] = ["answer", "transform", "transcribe", "speak", "describe"];

/// A valid request of each capability: its input and options.
pub fn sample(cap: &str) -> (Value, Options) {
    match cap {
        "answer" => (json!({"text": "Hello there"}), Options::default()),
        "transform" => {
            (json!({"text": "A text to summarize."}), Options::default().option("transformation", "summarize"))
        }
        "transcribe" => (json!({"audio": {"format": "wav", "data": b64::encode(&[7u8; 12])}}), Options::default()),
        "speak" => (json!({"text": "Hallo Welt."}), Options::default()),
        "describe" => (json!({"image": {"format": "png", "data": b64::encode(&[1u8; 6])}}), Options::default()),
        _ => unreachable!(),
    }
}
