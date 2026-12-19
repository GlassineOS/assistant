#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# The service and the command line client for the tablet (aarch64, musl, static) and the engine
# built by `engine-build.sh aarch64`, collected in out/aarch64/. Runs docker; zig is the linker.
set -eu
cd "$(dirname "$0")/.."
img=${CROSS_IMAGE:-glassine-assistant-cross}
mkdir -p out/aarch64
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/w" -w /w -e HOME=/tmp -e CARGO_HOME=/w/.cargo-home \
  -e ZIG_GLOBAL_CACHE_DIR=/w/engine/build-zigcache -e CARGO_TARGET_DIR=/w/target/cross \
  -e CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=/w/engine/cmake/zig-cc \
  -e CC_aarch64_unknown_linux_musl=/w/engine/cmake/zig-cc -e AR_aarch64_unknown_linux_musl=/w/engine/cmake/zig-ar \
  -e RUSTFLAGS="-C target-feature=+crt-static -C link-self-contained=no" \
  "$img" cargo build --release --locked --target aarch64-unknown-linux-musl \
    -p glassine-assistant-service -p glassine-assistant-client
for b in glassine-assistant-service glassine-assistant; do
  cp "target/cross/aarch64-unknown-linux-musl/release/$b" "out/aarch64/$b"
done
cp engine/build-aarch64/glassine-assistant-engine out/aarch64/glassine-assistant-engine
ls -l out/aarch64
