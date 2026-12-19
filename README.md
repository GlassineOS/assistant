# GlassineOS/assistant

An on-device assistant for GlassineOS: one service that holds a multimodal language model
for the whole system, and the assistant app on top of it.

## One service, many clients

The service offers the model to the operating system and to any app, including sandboxed
third-party apps, through one public, versioned interface:

- **answer**: a reply to text, images and recorded speech, written and optionally spoken;
- **transform**: summarize, shorten, list, fix spelling, rewrite, translate a given text;
- **transcribe**: speech to text, also while the person speaks;
- **speak**: text to speech in a chosen language and voice;
- **describe**: what an image shows, the text in it, or an answer about it.

The model is held once for everyone. The keyboard's dictation, the system's selection
actions and the assistant app are clients like any other; the app has no private way in.

## Privacy

Everything runs on the device. There is no network code and no telemetry. The person
decides per app whether it may use the assistant, and separately whether it may do so in
the background.

## Status

Accepted specifications: `specs/001-assistant-service` (the service and its interface) and
`specs/002-assistant-app`.

The service is implemented (`crates/service`: the socket, who is calling, permissions, usage
list, scheduling and memory) with a stub engine for tests, and the client library and a command
line client (`crates/client`). The real engine is `engine/` (C++ on the GlassineOS llama.cpp
fork, submodule `engine/llama.cpp`): answer, transform, transcribe, describe and speak with the
LFM3-Omni model.

The assistant app (`crates/app`, `glassine-assistant-app`, desktop entry
`data/org.glassine.Assistant.desktop`) is a first version: a Wayland window drawn with the
GlassineOS UI library (`GlassineOS/ui`, the Rust binding) in the person's voice, typed questions
(touch, the on-screen keyboard through `zwp_text_input_v3`, or a keyboard), answers that grow by
whole words with only the changed lines redrawn, Stop, "New", the loading state, and a plain
message for every error of the service. Not there yet: pen and spoken questions, images, reading
aloud, kept conversations, copy and share (spec 002 FR-002, 003, 005, 007, 011). It needs
`libglassine-ui`, cairo, pango, wayland and libxkbcommon at run time. `make docker-check` builds
the library into the image; the PNGs of the main view's states are written to
`target/tmp/png` by `cargo test -p glassine-assistant-app` (`GLASSINE_ASSISTANT_PNG_DIR`
chooses the folder).

- `docs/service.md`: the interface for app developers (permissions, methods, events, errors,
  the Flatpak permission, starting, memory); schema `docs/service.schema.json`, examples
  `docs/examples/`.
- `docs/engine.md`: the line contract an engine implements (`docs/engine.schema.json`).
- `make check` (fmt, clippy, tests, and the engine's build and its no-model smoke test;
  `make docker-check` without a toolchain). `git submodule update --init` first.
- `make engine-test GLASSINE_TEST_MODEL_DIR=DIR` runs the engine conformance test against a real
  model (DIR holds a `model.json` and the files it names; skipped without the variable, CI has
  no model). `make engine-aarch64` builds the engine and the service for the tablet (static
  musl, `out/aarch64/`); the model is installed by hand and never published.

## How this is made

GlassineOS is a hobby project, written largely with AI coding agents and not reviewed by
experts in each area. Pull requests and commits say what was verified and how; untested
work says so.

## Licence

GPL-2.0-or-later (`LICENSE`). Models are not part of this repository and carry their own
licences.
