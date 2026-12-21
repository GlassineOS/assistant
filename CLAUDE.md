# CLAUDE.md — GlassineOS/assistant

The on-device assistant for GlassineOS (see `README.md`): one service with a public,
versioned interface (spec 001) and the assistant app, which uses only that interface
(spec 002).

- Nothing of the person leaves the device: no telemetry. The only network code is the model
  installer in the service (`crates/service/src/install.rs`, `docs/model-install.md`): a download the
  person confirmed, from the catalog's addresses. Requests, conversations and recordings never go
  into the repository, CI, a pull request, a release or a log.
- No model weights in this repository, packages or images (the service installs the model on the
  person's confirmation, from the catalog); models carry their own licences.
- Commits carry an `Assisted-by:` or `Co-Authored-By:` trailer. Never add
  `Signed-off-by`. Run `.glassine/org/scripts/safety-scan.sh --staged` before committing.
- Specs: features go in `specs/###-name/`, only `spec.md` is committed (setup in
  `.glassine/org/SPECS.md`).

@.glassine/org/AGENTS.md
