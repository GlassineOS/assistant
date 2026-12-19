// SPDX-License-Identifier: GPL-2.0-or-later
//! The GlassineOS assistant service, the front (spec 001): the socket, who is calling,
//! permissions, the usage list, scheduling, memory, and one engine behind a line contract
//! (docs/engine.md). No network code (FR-006): this crate opens unix sockets only.

pub mod bus;
pub mod config;
pub mod core;
pub mod engine;
pub mod ident;
pub mod mem;
pub mod perms;
pub mod proto;
pub mod server;
pub mod usage;
