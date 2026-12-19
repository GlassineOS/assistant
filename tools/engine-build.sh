#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# Builds the engine inside the dev image (make engine / engine-aarch64 call this).
#   tools/engine-build.sh x86      native build for tests on a host   -> engine/build-x86
#   tools/engine-build.sh ci       portable x86-64 build (no -march=native) -> engine/build-ci
#   tools/engine-build.sh aarch64  static musl build for the tablet via zig (cross image) -> engine/build-aarch64
set -eu
cd "$(dirname "$0")/.."
kind=${1:-x86}
jobs=${JOBS:-$(nproc)}
case $kind in
x86)     cfg="-DGGML_NATIVE=ON -DENGINE_STATIC=ON"; img=${DEV_IMAGE:-glassine-assistant-dev} ;;
ci)      cfg="-DGGML_NATIVE=OFF -DENGINE_STATIC=ON"; img=${DEV_IMAGE:-glassine-assistant-dev} ;;
aarch64) cfg="-DCMAKE_TOOLCHAIN_FILE=/w/engine/cmake/aarch64-musl-zig.cmake -DGGML_NATIVE=OFF -DGGML_CPU_ARM_ARCH=armv8-a -DGGML_OPENMP=OFF"; img=${CROSS_IMAGE:-glassine-assistant-cross} ;;
*) echo "usage: $0 x86|ci|aarch64" >&2; exit 2 ;;
esac
dir=engine/build-$kind
docker run --rm --user "$(id -u):$(id -g)" -v "$PWD:/w" -w /w -e HOME=/tmp -e ZIG_GLOBAL_CACHE_DIR=/w/engine/build-zigcache \
  "$img" sh -c "cmake -S engine -B $dir -G Ninja -DCMAKE_BUILD_TYPE=Release $cfg && cmake --build $dir -j$jobs --target glassine-assistant-engine"
