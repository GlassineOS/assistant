// SPDX-License-Identifier: GPL-2.0-or-later
//! The GlassineOS assistant app (spec 002): a conversation with the on-device model.
//!
//! `chat` is what the person sees and says, `scene` lays the window out as a list of shapes and
//! tells which rectangles changed, `panel` adds the side panel with the conversations `store`
//! keeps, `edit` is the text being written, `paint` draws them with the GlassineOS UI library, `service`
//! talks to the assistant service through its client library, `pen` (the handwriting interface),
//! `model` (the offer of the model on a first start), `audio` (PipeWire), `portal` (file chooser, screenshot) and `media` (images) are the other ways
//! of asking and answering, `text` the words in the device's language, and `wl` is the Wayland window.

#[macro_use]
pub mod text;

pub mod audio;
pub mod chat;
pub mod edit;
pub mod media;
pub mod model;
pub mod paint;
pub mod panel;
pub mod pen;
pub mod portal;
pub mod scene;
pub mod service;
pub mod settings;
pub mod store;
pub mod tools;
pub mod wl;
