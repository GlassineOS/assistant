#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# The live run of typing and of the kept conversations, inside the container
# (`WVKBD=checkout tools/live/run.sh input`): the app with GlassineOS's on-screen keyboard
# (GlassineOS/wvkbd, its source at /wvkbd) as the input method, every key a tap on it. What was
# typed is read from the kept conversations. The keyboard shows and hides with the focus by itself
# here (--auto); on the device the shell does that.
set -u
export XDG_RUNTIME_DIR=/tmp/xdg XDG_CONFIG_HOME=/tmp/cfg XDG_DATA_HOME=/tmp/data WAYLAND_DISPLAY=wayland-1
T=$CARGO_TARGET_DIR/debug
D=$XDG_DATA_HOME/glassine/assistant/conversations
mkdir -p "$XDG_RUNTIME_DIR/glassine-assistant" "$XDG_CONFIG_HOME" "$OUT" && chmod 700 "$XDG_RUNTIME_DIR"
cd /w && cargo build -q -p glassine-assistant-app --examples --bins || exit 1
cp -r /wvkbd /tmp/wvkbd && make -s -C /tmp/wvkbd wvkbd-mobintl >/tmp/wvkbd.log 2>&1 || { tail /tmp/wvkbd.log; exit 1; }
WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman sway -c tools/live/sway.conf >/tmp/sway.log 2>&1 &
for i in $(seq 50); do ls $XDG_RUNTIME_DIR/sway-ipc.*.sock >/dev/null 2>&1 && break; sleep 0.1; done
export SWAYSOCK=$(ls $XDG_RUNTIME_DIR/sway-ipc.*.sock | head -1)
FAKE_WORD_MS=70 python3 tools/live/fake-service.py $XDG_RUNTIME_DIR/glassine-assistant/service >/tmp/fake.log 2>&1 &
mkfifo /tmp/vp; $T/examples/vptr </tmp/vp >/tmp/vptr.log 2>&1 & exec 3>/tmp/vp
/tmp/wvkbd/wvkbd-mobintl --im --auto --hidden --strip -H 300 --no-popup -l german,special >/dev/null 2>/tmp/kbd.err &
sleep 0.5

fail=0
ok() { if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1: got '$2', want '$3'"; fail=1; fi; }
tap() { echo "move $1 $2" >&3; sleep 0.1; echo click >&3; sleep "${3:-0.4}"; }
hold() { echo "move $1 $2" >&3; sleep 0.1; echo press >&3; sleep "$3"; echo release >&3; sleep 0.3; }
shot() { grim "$OUT/$1.png"; }
height() { swaymsg -t get_tree | python3 -c "
import json, sys
def f(n):
    if n.get('app_id') == 'glassine-assistant': print(n['rect']['height'])
    for c in n['nodes'] + n['floating_nodes']: f(c)
f(json.load(sys.stdin))"; }
kept() { python3 -c "
import glob, json
l = [json.load(open(f)) for f in sorted(glob.glob('$D/*.json'))]
print($1)"; }
turns() { kept "sum(len(c['turns']) for c in l)"; }
# waits until the answers to N questions are kept (n counts them), at most 15 s
n=0
answered() { n=$((n + 1)); for i in $(seq 75); do [ "$(turns)" -ge $n ] && return; sleep 0.2; done; echo "no answer kept"; }
asked() { kept "l[-1]['turns'][-1]['question']"; }
start() { $T/glassine-assistant-app >/tmp/app.log 2>&1 & sleep 1.5; }
quit() { swaymsg '[app_id="glassine-assistant"] kill' >/dev/null; sleep 0.8; }
# the keys of the German layer in the 600 x 800 window; the keyboard takes the lower 350
k() {
  for a in "$@"; do case $a in
    e) tap 136 625 .12;; r) tap 191 625 .12;; t) tap 245 625 .12;; z) tap 300 625 .12;;
    ü) tap 572 625 .4;; ä) tap 572 675 .4;; 1) tap 30 575 .12;; 2) tap 90 575 .12;;
    up) tap 150 525 .12;; down) tap 210 525 .12;; left) tap 270 525 .12;; right) tap 330 525 .12;;
    back) tap 558 725 .15;; space) tap 330 775 .12;; enter) tap 558 775 .2;;
  esac; done; sleep .25
}
FIELD="300 716"; AWAY="300 200"; MENU="38 28"; NEW="545 28"; ROW1="100 90"; ROW2="100 150"; MORE1="318 90"

start; tap 10 200
ok "no keyboard at the start" "$(height)" 800
tap $FIELD .8; ok "a tap on the field shows the keyboard" "$(height)" 450
k e r t left left z; shot input-1-cursor; k back right 1 enter; answered
ok "the cursor, and backspace at it" "$(asked)" er1t
k e space ü r ä back t left left left back 2 enter; answered
ok "umlauts" "$(asked)" e2ürt
k e r t z e r t z e r t z; hold 558 725 1.3; k 1 enter; answered; a=$(asked); [ ${#a} -lt 10 ] && a=short
ok "backspace held down" "$a" short
k e r t up 1 down 2 enter; answered; ok "up to the start, down to the end" "$(asked)" 1ert2
tap 570 475 .6; ok "the keyboard's own key hides it" "$(height)" 800
tap $FIELD 1.2; ok "a tap on the field brings it back" "$(height)" 450
tap $AWAY .8; ok "a tap elsewhere hides it" "$(height)" 800

tap $NEW; tap $FIELD .8; k z z z enter; tap $AWAY; answered
ok "New starts another conversation" "$(kept "[c['title'] for c in l]")" "['er1t', 'zzz']"
tap $MENU; shot input-2-panel; tap $ROW2 .8; tap $FIELD .8; k t t enter; tap $AWAY; answered
ok "the first one goes on" "$(kept "[len(c['turns']) for c in l]")" "[5, 1]"
tap $MENU; tap $MORE1; tap 90 142 .8; k back back back back r r enter; sleep .4
ok "renamed" "$(kept "[c['title'] for c in l]")" "['rr', 'zzz']"; shot input-3-renamed
tap $AWAY .5; tap $MENU .5; quit; start
tap $MENU; tap $ROW1 .8; shot input-4-after-restart
tap $FIELD .8; k e e enter; tap $AWAY; answered
ok "it goes on after a restart" "$(kept "[len(c['turns']) for c in l]")" "[6, 1]"
tap $FIELD .8; k r enter; tap $AWAY .3
tap $NEW; answered; ok "New during an answer keeps what there is" "$(kept "l[0]['turns'][-1]['note']")" Stopped.
tap $FIELD .8; k 1 enter; tap $AWAY; answered; tap $FIELD .8; k 2 enter; tap $AWAY .3
tap $MENU; tap $MORE1; tap 250 142; shot input-5-delete; tap 90 142 .3
ok "deleted while it is answered" "$(kept "[c['title'] for c in l]")" "['rr', 'zzz']"
sleep 4; ok "and it stays deleted" "$(kept "[c['title'] for c in l]")" "['rr', 'zzz']"; shot input-6-deleted
tap 170 768; tap 90 768; ok "all deleted: nothing left" "$(ls -A "$D" | wc -l)" 0
tap 170 768; tap $AWAY; tap 580 300; tap $FIELD .8; k e enter; sleep 4
ok "switched off: nothing is written" "$(ls -A "$D" | wc -l)" 0
echo "--- app log"; cat /tmp/app.log
exit $fail
