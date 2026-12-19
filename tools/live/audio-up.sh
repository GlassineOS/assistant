#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# Inside the live container, in a session bus: PipeWire, its session manager and a null sink
# named "Speaker" (default), then the command given. The sink's monitor is what the recorder
# hears in the live run.
set -eu
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/tmp/xdg}
mkdir -p "$XDG_RUNTIME_DIR" && chmod 700 "$XDG_RUNTIME_DIR"
pipewire >/tmp/pipewire.log 2>&1 &
sleep 1
wireplumber >/tmp/wireplumber.log 2>&1 &
for i in 1 2 3 4 5 6 7 8 9 10; do pw-cli info 0 >/dev/null 2>&1 && break; sleep 0.5; done
pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=Speaker node.description=Speaker media.class=Audio/Sink object.linger=true audio.position=[FL FR] }' >/dev/null
sleep 1
pw-metadata -n default 0 default.audio.sink '{ "name": "Speaker" }' >/dev/null 2>&1 || true
exec "$@"
