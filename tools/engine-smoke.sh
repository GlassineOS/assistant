#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# Smoke test of the engine without a model (CI has none): the answers when nothing is installed,
# when the manifest points nowhere, when the file is not a model, and the exit on a closed stdin.
#   tools/engine-smoke.sh path/to/glassine-assistant-engine
set -eu
bin=${1:?usage: engine-smoke.sh ENGINE}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fail() { echo "engine-smoke: $*" >&2; exit 1; }
ask() { "$bin" --manifest "$1" 2>/dev/null; }

out=$(printf '{"op":"hello","id":1,"version":1}\n{"op":"load","id":2}\n' | ask "$tmp/missing.json")
echo "$out" | sed -n 1p | grep -q '"code":"no-model"' || fail "hello without manifest: $out"
echo "$out" | sed -n 2p | grep -q '"code":"no-model"' || fail "load without manifest: $out"

echo '{"text_model":"nothing.gguf"}' > "$tmp/m1.json"
out=$(printf '{"op":"hello","id":1,"version":1}\n' | ask "$tmp/m1.json")
echo "$out" | grep -q '"code":"no-model"' || fail "hello with a missing file: $out"

echo 'not a model' > "$tmp/bad.gguf"
echo '{"text_model":"bad.gguf","memory_bytes":1000}' > "$tmp/m2.json"
out=$(printf '{"op":"hello","id":1,"version":1}\n{"op":"load","id":2}\n{"op":"begin","id":3,"request":"r1","capability":"answer","input":{"text":"x"}}\n{"op":"nonsense","id":4}\n' | ask "$tmp/m2.json")
echo "$out" | sed -n 1p | grep -q '"ok":true' || fail "hello: $out"
echo "$out" | sed -n 1p | grep -q '"name":"answer"' || fail "hello lists answer: $out"
if echo "$out" | sed -n 1p | grep -q '"name":"speak"'; then fail "hello lists speak without a voice file"; fi
echo "$out" | sed -n 2p | grep -q '"error"' || fail "load of a bad file: $out"
echo "$out" | sed -n 3p | grep -q '"error"' || fail "begin before load: $out"
echo "$out" | sed -n 4p | grep -q '"code":"bad-request"' || fail "unknown op: $out"

"$bin" --manifest "$tmp/m2.json" </dev/null 2>/dev/null || fail "no clean exit on closed stdin"
echo "engine-smoke: ok"
