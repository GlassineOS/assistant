# CLAUDE.md — GlassineOS/assistant

The on-device assistant for GlassineOS (see `README.md`): one service with a public,
versioned interface (spec 001) and the assistant app, which uses only that interface
(spec 002).

- Nothing leaves the device: no network code, no telemetry. Requests, conversations and
  recordings never go into the repository, CI, a pull request, a release or a log.
- No model weights in this repository; models carry their own licences.
- Commits carry an `Assisted-by:` or `Co-Authored-By:` trailer. Never add
  `Signed-off-by`. Run `.glassine/org/scripts/safety-scan.sh --staged` before committing.
- Specs: features go in `specs/###-name/`, only `spec.md` is committed (setup in
  `.glassine/org/SPECS.md`).

@.glassine/org/AGENTS.md
