#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# The live run of the tools (spec 003), inside the container (`WVKBD=checkout tools/live/run.sh
# tools`): the switches of a conversation, a tool that looks and one that asks, on the fake service.
. /w/tools/live/keys.sh

start
tap $TOOLS; shot tools-1-sheet; tap $SWITCH1; shot tools-2-on; tap $TOOLS
tap $FIELD .8; k 1 enter; tap $AWAY; answered0 1; shot tools-3-looked
ok "a tool that looks" "$(kept "*l[-1]['tools'], l[-1]['turns'][-1]['tools'][0]['state']")" "org.glassine.Calendar done"
tap $FIELD .8; k 2 enter; tap $AWAY; sleep 1.2; shot tools-4-asks
ok "nothing before the answer" "$(turns)" 1
tap $ALLOW; answered0 2; shot tools-5-done
ok "allowed" "$(kept "l[-1]['turns'][-1]['tools'][0]['state']")" done
echo "--- app log"; cat /tmp/app.log
exit $fail
