#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# Builds the assistant app for aarch64 musl (Alpine 3.24, a tablet) in the dev image, without
# emulation: an aarch64 Alpine sysroot made with apk, libglassine-ui built into it by clang, the
# app linked by clang and lld against it. The binary links the tablet's own cairo, pango and
# libglassine-ui dynamically. Run inside the image as root (`make docker-aarch64` does):
#   tools/cross-aarch64.sh OUT_DIR
set -eu
OUT=${1:?usage: cross-aarch64.sh OUT_DIR}
SYS=/sysroot
apk add -q clang lld llvm
mkdir -p $SYS "$OUT"
# the aarch64 packages are signed with the aarch64 keys
apk --arch aarch64 --root $SYS --initdb --keys-dir /usr/share/apk/keys/aarch64 \
    --repositories-file /etc/apk/repositories add -q --no-scripts --no-cache \
    musl-dev gcc cairo-dev pango-dev librsvg-dev glib-dev fontconfig-dev wayland-dev libxkbcommon-dev
cat > /usr/local/bin/aarch64-cc <<'EOC'
#!/bin/sh
exec clang --target=aarch64-alpine-linux-musl --sysroot=/sysroot -fuse-ld=lld \
    --gcc-install-dir=$(ls -d /sysroot/usr/lib/gcc/aarch64-alpine-linux-musl/*) \
    -Wno-unused-command-line-argument "$@"
EOC
chmod +x /usr/local/bin/aarch64-cc
export PKG_CONFIG_SYSROOT_DIR=$SYS PKG_CONFIG_LIBDIR=$SYS/usr/lib/pkgconfig:$SYS/usr/share/pkgconfig PKG_CONFIG_ALLOW_CROSS=1
# libglassine-ui for aarch64 (to link against), from the commit the image pins
REF=$(sed -n 's/^ARG UI_REF=//p' tools/dev.Dockerfile)
git clone -q https://github.com/GlassineOS/ui /tmp/ui
git -C /tmp/ui checkout -q "$REF"
make -C /tmp/ui install CC=aarch64-cc PREFIX=/usr DESTDIR=$SYS O=out-aarch64 >/dev/null
rustup target add aarch64-unknown-linux-musl >/dev/null 2>&1
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=aarch64-cc CC_aarch64_unknown_linux_musl=aarch64-cc
CARGO_TARGET_DIR=/tmp/cross-target cargo build --release --locked --target aarch64-unknown-linux-musl -p glassine-assistant-app
install -Dm755 /tmp/cross-target/aarch64-unknown-linux-musl/release/glassine-assistant-app "$OUT/glassine-assistant-app"
install -Dm644 data/org.glassine.Assistant.desktop "$OUT/org.glassine.Assistant.desktop"
llvm-readelf -d "$OUT/glassine-assistant-app" | sed -n 's/.*Shared library: \[\(.*\)\]/needs \1/p'
