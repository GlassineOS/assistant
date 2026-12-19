# SPDX-License-Identifier: GPL-2.0-or-later
# make check: format, lints, tests (needs cargo, rustfmt, clippy; `make docker-check` brings them)
CARGO ?= cargo
PREFIX ?= /usr
DESTDIR ?=
IMAGE ?= glassine-assistant-dev

.PHONY: all check fmt build test install docker-image docker-check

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

test:
	$(CARGO) test --workspace --locked $(TESTFEATURES)

# binaries to $(PREFIX)/bin and $(PREFIX)/libexec/glassine-assistant, data to
# $(PREFIX)/share/glassine/assistant, the session bus service file to $(PREFIX)/share/dbus-1/services
install: build
	install -Dm755 target/release/glassine-assistant-service $(DESTDIR)$(PREFIX)/bin/glassine-assistant-service
	install -Dm755 target/release/glassine-assistant $(DESTDIR)$(PREFIX)/bin/glassine-assistant
	install -Dm755 target/release/glassine-assistant-engine-stub $(DESTDIR)$(PREFIX)/libexec/glassine-assistant/engine-stub
	install -Dm644 data/system-apps $(DESTDIR)$(PREFIX)/share/glassine/assistant/system-apps
	install -Dm644 data/org.glassine.Assistant1.service $(DESTDIR)$(PREFIX)/share/dbus-1/services/org.glassine.Assistant1.service
	install -Dm644 docs/service.schema.json $(DESTDIR)$(PREFIX)/share/glassine/assistant/service.schema.json

docker-image:
	docker build -q -t $(IMAGE) -f tools/dev.Dockerfile tools

# no cargo on the host: run the check in the pinned image, as the person's own user
docker-check: docker-image
	docker run --rm --user $$(id -u):$$(id -g) -v $$PWD:/w -w /w -e HOME=/tmp -e CARGO_HOME=/w/.cargo-home $(IMAGE) make check
