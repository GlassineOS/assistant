#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# The live run, inside the container (tools/live/run.sh): the app on a headless sway at the scale
# of 1.5, against the fake service, a mock portal and a real PipeWire. Everything the person does
# is done with a virtual pointer and keyboard; grim takes the pictures into $OUT.
set -eu
export XDG_RUNTIME_DIR=/tmp/xdg XDG_CONFIG_HOME=/tmp/cfg WAYLAND_DISPLAY=wayland-1
T=/w/target/live/debug
OUT=${OUT:-/out/png}
mkdir -p "$OUT" "$XDG_CONFIG_HOME"
cd /w
cargo build -q -p glassine-assistant-app --examples --bins

WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman sway -c tools/live/sway.conf >/tmp/sway.log 2>&1 &
for i in $(seq 20); do ls $XDG_RUNTIME_DIR/sway-ipc.*.sock >/dev/null 2>&1 && break; sleep 0.3; done
export SWAYSOCK=$(ls $XDG_RUNTIME_DIR/sway-ipc.*.sock | head -1)

mkdir -p $XDG_RUNTIME_DIR/glassine-assistant
python3 tools/live/fake-service.py $XDG_RUNTIME_DIR/glassine-assistant/service >/tmp/fake.log 2>&1 &
python3 - <<'PY'
import math, struct, wave, zlib
w = wave.open("/tmp/tone.wav", "wb"); w.setnchannels(1); w.setsampwidth(2); w.setframerate(48000)
w.writeframes(b"".join(struct.pack("<h", int(14000 * math.sin(2 * math.pi * 300 * i / 48000))) for i in range(48000 * 3))); w.close()
# a small PNG to pick: a pale sky over dark water with a sun
W, H = 320, 200
rows = b""
for y in range(H):
    rows += b"\0"
    for x in range(W):
        if (x - 240) ** 2 + (y - 60) ** 2 < 900: p = (255, 250, 200)
        elif y < 120: p = (170 + y // 3, 170 + y // 3, 255)
        else: p = (30 + (y - 120) // 2, 60 + (y - 120) // 2 + (x // 16 % 2) * 20, 70)
        rows += bytes(p)
def chunk(t, d): c = struct.pack(">I", len(d)) + t + d; return c + struct.pack(">I", zlib.crc32(t + d))
open("/tmp/harbour.png", "wb").write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))
PY
$T/examples/mock-portal /tmp/harbour.png >/tmp/portal.log 2>&1 &
rm -f /tmp/vp; mkfifo /tmp/vp
$T/examples/vptr </tmp/vp >/tmp/vptr.log 2>&1 &
exec 3>/tmp/vp
sleep 1

tap() { echo "move $1 $2" >&3; sleep 0.2; echo click >&3; sleep "${3:-0.6}"; }
shot() { grim "$OUT/$1.png"; echo "shot $1"; }
type_text() { wtype -s 500 "$1"; sleep 0.5; }
start_app() { env "$@" $T/glassine-assistant-app >/tmp/app.log 2>&1 & echo $! >/tmp/app.pid; sleep 3; }
stop_app() { kill "$(cat /tmp/app.pid)" 2>/dev/null || true; sleep 1; }

# the layout of the 600 x 800 window: the tools row at the bottom, the question field above it
PEN="82 768"; MIC="227 768"; IMG="372 768"; SHOT="517 768"; FIELD="300 716"; SEND="545 716"

start_app GLASSINE_ASSISTANT_MIC=Speaker GLASSINE_ASSISTANT_MIC_MONITOR=1 GLASSINE_ASSISTANT_SPEAKER=Speaker
shot live-01-start

# the pen: stock sway has no handwriting interface, so the area says so
tap $PEN; shot live-02-pen-area-without-handwriting; tap $PEN

# an image through the (mock) portal dialog, then a typed question about it
tap $IMG 1.5; shot live-03-image-added
tap $FIELD 1.5; type_text "What is in this picture?"; shot live-04-image-and-words
tap $SEND 1.4; shot live-05-image-answer-growing
sleep 6; shot live-06-image-answered

# a spoken question: hold the button, a tone is "spoken" into the microphone for 2.5 s
echo "move 227 768" >&3; sleep 0.2; echo press >&3; sleep 0.4
pw-play --target Speaker /tmp/tone.wav &
sleep 1.2; shot live-07-recording
sleep 1.3; echo release >&3; sleep 0.25; shot live-08-transcribing
sleep 2.2; shot live-09-spoken-question-answering
sleep 4; shot live-10-reading-aloud-with-stop
tap $SEND 0.8; shot live-11-stopped
pkill pw-play || true

echo "--- service log"; cat /tmp/fake.log || true
echo "--- app log"; cat /tmp/app.log || true
