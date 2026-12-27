# SPDX-License-Identifier: GPL-2.0-or-later
# make check: format, lints, tests (needs cargo, rustfmt, clippy; `make docker-check` brings them)
CARGO ?= cargo
PREFIX ?= /usr
DESTDIR ?=
IMAGE ?= glassine-assistant-dev

.PHONY: all check fmt build test install install-stub docker-image docker-check docker-aarch64 \
        engine engine-smoke engine-unit engine-test engine-aarch64 docker-engine-test engine-draft-test engine-prefix-test

all: build

build:
	$(CARGO) build --release --locked

fmt:
	$(CARGO) fmt --all

# The integration tests need the service built with `test-hooks` (a fake proc root for the
# apps of a test); no target that installs or releases builds with it.
TESTFEATURES = --features glassine-assistant-service/test-hooks

check: engine engine-smoke engine-unit
	tools/i18n check
	$(CARGO) fmt --all --check
	$(CARGO) clippy --workspace --all-targets --locked $(TESTFEATURES) -- -D warnings
	$(CARGO) test --workspace --locked $(TESTFEATURES)
	# the build that is installed has no test hooks: its configuration refuses the keys
	$(CARGO) test -p glassine-assistant-service --lib --locked

test:
	$(CARGO) test --workspace --locked $(TESTFEATURES)

# binaries (the service, the command line client, the app) to $(PREFIX)/bin, the app's desktop entry to
# $(PREFIX)/share/applications, its translations to $(PREFIX)/share/locale (needs python3), data to $(PREFIX)/share/glassine/assistant, docs to
# $(PREFIX)/share/doc/glassine-assistant, the session bus service file to
# $(PREFIX)/share/dbus-1/services. The release build has no `test-hooks`. The stub engine is
# not installed: the real engine is a package of its own (`engine_command`); `install-stub` is
# for a test image only.
install: build
	install -Dm755 target/release/glassine-assistant-service $(DESTDIR)$(PREFIX)/bin/glassine-assistant-service
	install -Dm755 target/release/glassine-assistant $(DESTDIR)$(PREFIX)/bin/glassine-assistant
	install -Dm755 target/release/glassine-assistant-app $(DESTDIR)$(PREFIX)/bin/glassine-assistant-app
	install -Dm644 data/org.glassine.Assistant.desktop $(DESTDIR)$(PREFIX)/share/applications/org.glassine.Assistant.desktop
	tools/i18n compile $(DESTDIR)$(PREFIX)/share/locale
	install -Dm644 data/system-apps $(DESTDIR)$(PREFIX)/share/glassine/assistant/system-apps
	install -Dm644 data/models.json $(DESTDIR)$(PREFIX)/share/glassine/assistant/models.json
	install -Dm644 data/org.glassine.Assistant1.service $(DESTDIR)$(PREFIX)/share/dbus-1/services/org.glassine.Assistant1.service
	install -Dm644 docs/service.schema.json $(DESTDIR)$(PREFIX)/share/glassine/assistant/service.schema.json
	install -Dm644 docs/engine.schema.json $(DESTDIR)$(PREFIX)/share/glassine/assistant/engine.schema.json
	install -Dm644 docs/service.md $(DESTDIR)$(PREFIX)/share/doc/glassine-assistant/service.md
	install -Dm644 docs/engine.md $(DESTDIR)$(PREFIX)/share/doc/glassine-assistant/engine.md
	install -Dm644 docs/model-install.md $(DESTDIR)$(PREFIX)/share/doc/glassine-assistant/model-install.md
	for f in docs/examples/*.json; do install -Dm644 $$f $(DESTDIR)$(PREFIX)/share/doc/glassine-assistant/examples/$$(basename $$f); done
	install -Dm644 LICENSE $(DESTDIR)$(PREFIX)/share/licenses/glassine-assistant/LICENSE

install-stub: build
	install -Dm755 target/release/glassine-assistant-engine-stub $(DESTDIR)$(PREFIX)/libexec/glassine-assistant/engine-stub

docker-image:
	docker build -q -t $(IMAGE) -f tools/dev.Dockerfile tools

# no cargo on the host: run the check in the pinned image, as the person's own user
docker-check: docker-image
	docker run --rm --user $$(id -u):$$(id -g) -v $$PWD:/w -w /w -v /etc/passwd:/etc/passwd:ro -e GLASSINE_REQUIRE_BUS=1 \
	  -e HOME=/tmp -e CARGO_HOME=/w/.cargo-home $(IMAGE) make check

# the app for aarch64 musl (Alpine), cross-built without emulation into OUT (default out/aarch64);
# runs as root in the image, needs the network (Alpine packages, the UI library's sources)
OUT ?= out/aarch64
docker-aarch64: docker-image
	mkdir -p $(OUT)
	docker run --rm -v $$PWD:/w -w /w -v $$(cd $(OUT) && pwd):/out -e HOME=/tmp -e CARGO_HOME=/tmp/cargo-home $(IMAGE) sh tools/cross-aarch64.sh /out

# ---- the engine (engine/, C++ on the llama.cpp fork in the submodule engine/llama.cpp) ----
# `engine` is the portable build (no -march=native) that `check` builds; `engine-test` builds the
# native one and runs the engine conformance test (crates/service/tests/service/engine.rs) against
# a real model when GLASSINE_TEST_MODEL_DIR is set (a directory with a model.json and the files
# it names); without it the target skips, as CI has no model.
ENGINE_BIN = engine/build-ci/glassine-assistant-engine
ENGINE_NATIVE_BIN = engine/build-x86/glassine-assistant-engine
ENGINE_JOBS ?= $(shell nproc)

engine:
	cmake -S engine -B engine/build-ci -G Ninja -DCMAKE_BUILD_TYPE=Release -DGGML_NATIVE=OFF -DENGINE_STATIC=ON
	cmake --build engine/build-ci -j$(ENGINE_JOBS) --target glassine-assistant-engine

# the rule that decides when a sentence of speech starts (engine/src/playout.hpp) and the text helpers
# of the engine: no model, no cmake
engine-unit:
	mkdir -p engine/build-unit
	$(CXX) -std=c++17 -O1 -Wall -Wextra -Werror -Iengine/src engine/test/playout_test.cpp engine/src/audio.cpp -o engine/build-unit/playout-test
	engine/build-unit/playout-test
	$(CXX) -std=c++17 -O1 -Wall -Wextra -Werror -Iengine/src -Iengine/llama.cpp/vendor engine/test/toolcall_test.cpp -o engine/build-unit/toolcall-test
	engine/build-unit/toolcall-test

engine-smoke: engine
	tools/engine-smoke.sh $(ENGINE_BIN)

engine-test:
ifeq ($(GLASSINE_TEST_MODEL_DIR),)
	@echo "engine-test: GLASSINE_TEST_MODEL_DIR is not set, skipped (no model in CI)"
else
	cmake -S engine -B engine/build-x86 -G Ninja -DCMAKE_BUILD_TYPE=Release -DGGML_NATIVE=ON -DENGINE_STATIC=ON
	cmake --build engine/build-x86 -j$(ENGINE_JOBS) --target glassine-assistant-engine
	GLASSINE_ENGINE="$(CURDIR)/$(ENGINE_NATIVE_BIN) --manifest $(GLASSINE_TEST_MODEL_DIR)/model.json" \
	  $(CARGO) test -p glassine-assistant-service --test service --locked $(TESTFEATURES) -- the_stub_keeps_the_engine_contract --nocapture
endif

# drafting (fix, rewrite) must give the text of the engine without it: needs the same model directory
engine-draft-test:
ifeq ($(GLASSINE_TEST_MODEL_DIR),)
	@echo "engine-draft-test: GLASSINE_TEST_MODEL_DIR is not set, skipped (no model in CI)"
else
	tools/engine-build.sh x86
	tools/engine-draft-test.py engine/build-x86/glassine-assistant-engine $(GLASSINE_TEST_MODEL_DIR)
endif

# the instruction cache must not change an answer: needs the same model directory
engine-prefix-test:
ifeq ($(GLASSINE_TEST_MODEL_DIR),)
	@echo "engine-prefix-test: GLASSINE_TEST_MODEL_DIR is not set, skipped (no model in CI)"
else
	tools/engine-build.sh x86
	tools/engine-prefix-test.py engine/build-x86/glassine-assistant-engine $(GLASSINE_TEST_MODEL_DIR)
endif

# the same in the dev image; the model directory and what its symlinks point to (GLASSINE_TEST_MOUNTS) are mounted read-only
docker-engine-test: docker-image
	docker run --rm --user $$(id -u):$$(id -g) -v $$PWD:/w -w /w -e HOME=/tmp -e CARGO_HOME=/w/.cargo-home \
	  $(foreach d,$(GLASSINE_TEST_MOUNTS),-v $(d):$(d):ro) -e GLASSINE_TEST_MODEL_DIR=$(GLASSINE_TEST_MODEL_DIR) \
	  $(IMAGE) make engine-test

# the tablet: engine, service and client, static aarch64 musl, into out/aarch64 (needs docker;
# the cross image is the dev image plus zig: docker build -f tools/cross.Dockerfile)
engine-aarch64:
	tools/engine-build.sh aarch64
	tools/cross-rust.sh
