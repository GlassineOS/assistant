// SPDX-License-Identifier: GPL-2.0-or-later
//! The GlassineOS assistant service, the front (spec 001): the socket, who is calling,
//! permissions, the usage list, scheduling, memory, and one engine behind a line contract
//! (docs/engine.md). The only network code is the model installer (`install`, FR-027): a confirmed download from the catalog's addresses; requests never leave the device (FR-006).

pub mod bus;
pub mod catalog;
pub mod config;
pub mod core;
pub mod engine;
pub mod gguf;
pub mod ident;
pub mod install;
pub mod mem;
pub mod perms;
pub mod proto;
pub mod server;
pub mod tools;
pub mod usage;
