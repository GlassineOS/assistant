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

Everything runs on the device. There is no telemetry, and nothing the person says, writes
or shows leaves it. The service's only network use is installing the model: on the first start
without one, the app offers a download (name, size, source and licence shown first), and the
service fetches, checks and installs it (`docs/model-install.md`). The person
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
`data/org.glassine.Assistant.desktop`) is a Wayland window drawn with the GlassineOS UI library
(`GlassineOS/ui`, the Rust binding) in the person's voice. It takes a question four ways, which
mix in one question: typed (touch, the on-screen keyboard through `zwp_text_input_v3`, or a
keyboard), written with the pen (the system's handwriting interface, `glassine-handwriting-v1`;
the text is shown with its candidates and sent on "Use" or Send), spoken (push to talk: hold
"Hold to talk", release to send; the recording is transcribed by the service and the transcript
becomes the question), and with an image ("Image" opens the system's file chooser, "Screenshot"
the system's screenshot dialog, both through xdg-desktop-portal; the app never reads a file or
the screen itself). Answers grow by whole words with only the changed lines redrawn; each answer
has "Read aloud" (and "Aloud: on|off" in the bar reads every answer aloud, off by default); Stop silences at once and cancels at the service. Every refusal and device error is
plain words. Sound goes through PipeWire (libpipewire, "Microphone" source, "Speaker" sink; the
defaults of the session). Conversations are kept on the device (`$XDG_DATA_HOME/glassine/assistant/conversations`, one file each, readable
by the person only) unless the person turns that off: the button at the left of the bar opens a side
panel to switch, rename and delete them, one or all; it stands beside the conversation where there
is room (from 750 units), else over it. "Tools" in the bar (shown when a part of the system offers
some) has a switch per provider for the open conversation, off at first; a tool call shows as a line
under the question, and one that changes something waits as a card with the provider's words and
"Allow" and "Don't". Not there yet: private conversations (a toggle per
conversation, FR-007), copy and share (FR-011). It
needs `libglassine-ui`, cairo, pango, wayland, libxkbcommon and libpipewire at run time, and
xdg-desktop-portal on the session bus for images. `make docker-check` builds the library into the
image; the PNGs of the states are written to `target/tmp/png` by `cargo test -p
glassine-assistant-app` (`GLASSINE_ASSISTANT_PNG_DIR` chooses the folder). `tools/live/` runs the
real app on a headless sway against a fake service, a mock portal and a real PipeWire (null
sink) and takes screenshots, and with `WVKBD=checkout tools/live/run.sh input` types on GlassineOS's
on-screen keyboard and goes through the side panel (`tools`: the switches and questions of the tools); `crates/app/tests/pipewire.rs` (ignored by default) tests the sound
paths the same way.

The app speaks the device's language where `po/` has a translation (German so far), else English.
`tools/i18n update` brings `po/*.po` up to the source, `tools/i18n check` (part of `make check`)
fails on a text without a translation. What the model is told stays English.

- `docs/service.md`: the interface for app developers (permissions, methods, events, errors,
  the Flatpak permission, starting, memory); schema `docs/service.schema.json`, examples
  `docs/examples/`.
- `docs/tools.md`: how a part of the system offers tools to the assistant.
- `docs/engine.md`: the line contract an engine implements (`docs/engine.schema.json`).
- `docs/model.md`: the model log: what we changed in the model and its runtime, the measurements and the decisions.
- `make check` (fmt, clippy, tests, and the engine's build and its no-model smoke test;
  `make docker-check` without a toolchain). `git submodule update --init` first.
- `make engine-test GLASSINE_TEST_MODEL_DIR=DIR` runs the engine conformance test against a real
  model (DIR holds a `model.json` and the files it names; skipped without the variable, CI has
  no model). `make engine-aarch64` builds the engine and the service for the tablet (static
  musl, `out/aarch64/`).
- `docs/model-install.md`: the model download (`glassine-assistant model …`, the catalog
  `data/models.json`): the service fetches the model publisher's own files after the person
  accepts their licence. Our own derived weights are installed by hand and never published.

## How this is made

GlassineOS is a hobby project, written largely with AI coding agents and not reviewed by
experts in each area. Pull requests and commits say what was verified and how; untested
work says so.

## Licence

GPL-2.0-or-later (`LICENSE`). Models are not part of this repository and carry their own
licences.
