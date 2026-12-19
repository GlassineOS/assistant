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

The front half of the service is implemented (`crates/service`: the socket, who is calling,
permissions, usage list, scheduling and memory) with a stub engine for tests, and the client
library and a command line client (`crates/client`). The engine that holds the model, and the
assistant app, are not written yet.

- `docs/service.md`: the interface for app developers (permissions, methods, events, errors,
  the Flatpak permission, starting, memory); schema `docs/service.schema.json`, examples
  `docs/examples/`.
- `docs/engine.md`: the line contract an engine implements (`docs/engine.schema.json`).
- `make check` (fmt, clippy, tests; `make docker-check` without a Rust toolchain).

## How this is made

GlassineOS is a hobby project, written largely with AI coding agents and not reviewed by
experts in each area. Pull requests and commits say what was verified and how; untested
work says so.

## Licence

GPL-2.0-or-later (`LICENSE`). Models are not part of this repository and carry their own
licences.
