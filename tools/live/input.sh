#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# The live run of typing and of the kept conversations, inside the container
# (`WVKBD=checkout tools/live/run.sh input`): the app with GlassineOS's on-screen keyboard
# (GlassineOS/wvkbd, its source at /wvkbd) as the input method, every key a tap on it. What was
# typed is read from the kept conversations. The keyboard shows and hides with the focus by itself
# here (--auto); on the device the shell does that.
. /w/tools/live/keys.sh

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
