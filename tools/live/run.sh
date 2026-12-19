#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# The live run of the app on the host: a headless sway, the fake service, a mock portal and a real
# PipeWire in a container (needs docker and the images `make docker-image` and
# `docker build -t glassine-assistant-live -f tools/live/live.Dockerfile tools/live`). Screenshots
# land in OUT (default out/live). Add `pipewire` as the argument to run the sound tests as well.
set -eu
cd "$(dirname "$0")/../.."
OUT=${OUT:-$PWD/out/live}
mkdir -p "$OUT"
name=$(LIVE_OUT="$OUT" tools/live/up.sh)
trap 'docker rm -f "$name" >/dev/null' EXIT
docker exec -e OUT=/out/png "$name" sh -c 'cd /w && dbus-run-session -- tools/live/audio-up.sh tools/live/inside.sh'
if [ "${1:-}" = pipewire ]; then
  docker exec "$name" sh -c 'cd /w && dbus-run-session -- tools/live/audio-up.sh cargo test -p glassine-assistant-app --test pipewire -- --ignored --test-threads=1'
fi
