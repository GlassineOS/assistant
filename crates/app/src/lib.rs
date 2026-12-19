// SPDX-License-Identifier: GPL-2.0-or-later
//! The GlassineOS assistant app (spec 002): a conversation with the on-device model.
//!
//! `chat` is what the person sees and says, `scene` lays the window out as a list of shapes and
//! tells which rectangles changed, `paint` draws them with the GlassineOS UI library, `service`
//! talks to the assistant service through its client library, and `wl` is the Wayland window.

pub mod chat;
pub mod paint;
pub mod scene;
pub mod service;
pub mod wl;
