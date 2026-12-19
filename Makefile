# SPDX-License-Identifier: GPL-2.0-or-later
# make check: format, lints, tests (needs cargo, rustfmt, clippy; `make docker-check` brings them)
CARGO ?= cargo
PREFIX ?= /usr
DESTDIR ?=
IMAGE ?= glassine-assistant-dev

.PHONY: all check fmt build test install install-stub docker-image docker-check docker-aarch64

all: build

build:
	$(CARGO) build --release --locked

fmt:
	$(CARGO) fmt --all

# The integration tests need the service built with `test-hooks` (a fake proc root for the
# apps of a test); no target that installs or releases builds with it.
TESTFEATURES = --features glassine-assistant-service/test-hooks

check:
	$(CARGO) fmt --all --check
	$(CARGO) clippy --workspace --all-targets --locked $(TESTFEATURES) -- -D warnings
	$(CARGO) test --workspace --locked $(TESTFEATURES)
	# the build that is installed has no test hooks: its configuration refuses the keys
	$(CARGO) test -p glassine-assistant-service --lib --locked

test:
	$(CARGO) test --workspace --locked $(TESTFEATURES)

# binaries (the service, the command line client, the app) to $(PREFIX)/bin, the app's desktop entry to
# $(PREFIX)/share/applications, data to $(PREFIX)/share/glassine/assistant, docs to
# $(PREFIX)/share/doc/glassine-assistant, the session bus service file to
# $(PREFIX)/share/dbus-1/services. The release build has no `test-hooks`. The stub engine is
# not installed: the real engine is a package of its own (`engine_command`); `install-stub` is
# for a test image only.
install: build
	install -Dm755 target/release/glassine-assistant-service $(DESTDIR)$(PREFIX)/bin/glassine-assistant-service
	install -Dm755 target/release/glassine-assistant $(DESTDIR)$(PREFIX)/bin/glassine-assistant
	install -Dm755 target/release/glassine-assistant-app $(DESTDIR)$(PREFIX)/bin/glassine-assistant-app
	install -Dm644 data/org.glassine.Assistant.desktop $(DESTDIR)$(PREFIX)/share/applications/org.glassine.Assistant.desktop
	install -Dm644 data/system-apps $(DESTDIR)$(PREFIX)/share/glassine/assistant/system-apps
	install -Dm644 data/org.glassine.Assistant1.service $(DESTDIR)$(PREFIX)/share/dbus-1/services/org.glassine.Assistant1.service
	install -Dm644 docs/service.schema.json $(DESTDIR)$(PREFIX)/share/glassine/assistant/service.schema.json
	install -Dm644 docs/engine.schema.json $(DESTDIR)$(PREFIX)/share/glassine/assistant/engine.schema.json
	install -Dm644 docs/service.md $(DESTDIR)$(PREFIX)/share/doc/glassine-assistant/service.md
	install -Dm644 docs/engine.md $(DESTDIR)$(PREFIX)/share/doc/glassine-assistant/engine.md
	for f in docs/examples/*.json; do install -Dm644 $$f $(DESTDIR)$(PREFIX)/share/doc/glassine-assistant/examples/$$(basename $$f); done
	install -Dm644 LICENSE $(DESTDIR)$(PREFIX)/share/licenses/glassine-assistant/LICENSE

install-stub: build
	install -Dm755 target/release/glassine-assistant-engine-stub $(DESTDIR)$(PREFIX)/libexec/glassine-assistant/engine-stub

docker-image:
	docker build -q -t $(IMAGE) -f tools/dev.Dockerfile tools

# no cargo on the host: run the check in the pinned image, as the person's own user
docker-check: docker-image
	docker run --rm --user $$(id -u):$$(id -g) -v $$PWD:/w -w /w -e HOME=/tmp -e CARGO_HOME=/w/.cargo-home $(IMAGE) make check

# the app for aarch64 musl (Alpine), cross-built without emulation into OUT (default out/aarch64);
# runs as root in the image, needs the network (Alpine packages, the UI library's sources)
OUT ?= out/aarch64
docker-aarch64: docker-image
	mkdir -p $(OUT)
	docker run --rm -v $$PWD:/w -w /w -v $$(cd $(OUT) && pwd):/out -e HOME=/tmp -e CARGO_HOME=/tmp/cargo-home $(IMAGE) sh tools/cross-aarch64.sh /out
