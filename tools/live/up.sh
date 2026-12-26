#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# Starts the live container (see run.sh): the checkout at /w, the person's uid, a private
# runtime dir; sway needs CAP_SYS_NICE to start (its file capability). Prints the container's name.
set -eu
cd "$(dirname "$0")/../.."
name=${1:-glassine-assistant-live-run}
docker rm -f "$name" >/dev/null 2>&1 || true
docker run -d --name "$name" --cap-add SYS_NICE --user "$(id -u):$(id -g)" -v /etc/passwd:/etc/passwd:ro \
  -v "$PWD:/w" -w /w -e HOME=/tmp -e CARGO_HOME=/w/.cargo-home -e CARGO_TARGET_DIR=/w/target/live \
  ${LIVE_OUT:+-v "$LIVE_OUT:/out"} ${WVKBD:+-v "$WVKBD:/wvkbd:ro"} glassine-assistant-live sleep infinity >/dev/null
echo "$name"
