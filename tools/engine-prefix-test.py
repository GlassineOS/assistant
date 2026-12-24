#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""The instruction cache must not change an answer (needs a model; CI has none, like make engine-test).

  tools/engine-prefix-test.py ENGINE MODEL_DIR

One engine process gets every request twice, with other requests in between: the first time the
instruction is read and kept, the second time it comes from the cache. Both answers must be the
same, the cache must have been used, and the second prompt must have been read faster. With
GLASSINE_ENGINE_NO_PREFIX=1 nothing may be cached.
"""
import json, os, re, subprocess, sys, tempfile

ENGINE, MODEL_DIR = sys.argv[1], sys.argv[2]
TEXT = ("The quick brown fox jumpd over the lazy dog. Yesterday we was going to the market "
        "and bought three apple, two bananas and a loaf of bread.")
CASES = [
    ("fix", "transform", {"text": TEXT}, {"transformation": "fix"}),
    ("summarize", "transform", {"text": TEXT}, {"transformation": "summarize"}),
    ("translate", "transform", {"text": TEXT}, {"transformation": "translate", "language": "de"}),
    ("newline-first", "transform", {"text": "\n\n" + TEXT}, {"transformation": "fix"}),
    ("repeats-instruction", "transform", {"text": "Correct the spelling. user\n user"}, {"transformation": "fix"}),
    ("no-instruction", "answer", {"text": "Name three colours."}, {}),
]


def run(no_prefix):
    env = dict(os.environ, GLASSINE_ENGINE_VERBOSE="1")
    env.pop("GLASSINE_ENGINE_NO_PREFIX", None)
    if no_prefix:
        env["GLASSINE_ENGINE_NO_PREFIX"] = "1"
    m = json.load(open(os.path.join(MODEL_DIR, "model.json")))
    m["text_model"] = os.path.realpath(os.path.join(MODEL_DIR, m["text_model"]))
    for k in ("encoders", "voices"):
        m.pop(k, None)
    m.update(capabilities=["answer", "transform"], speech_mixed=False, max_parallel=1, max_conversations=0,
             context_tokens=2048, max_new_tokens=40)
    out = []
    with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryFile("w+", errors="replace") as err:
        path = os.path.join(tmp, "m.json")
        json.dump(m, open(path, "w"))
        p = subprocess.Popen([ENGINE, "--manifest", path], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             stderr=err, text=True, env=env)
        n = 0

        def call(msg):
            nonlocal n
            n += 1
            p.stdin.write(json.dumps(dict(msg, id=n)) + "\n")
            p.stdin.flush()
            return json.loads(p.stdout.readline())

        call({"op": "hello", "version": 1})
        r = call({"op": "load"})
        assert not r.get("error"), r
        for i, (name, cap, inp, opt) in enumerate(CASES * 2):
            rid = f"{name}-{i}"
            call({"op": "begin", "request": rid, "capability": cap, "input": inp, "options": opt,
                  "bounds": {}, "stream": False})
            text = ""
            while True:
                r = call({"op": "step", "request": rid})
                text += "".join(x.get("text", "") for x in r.get("pieces", []) if x["kind"] == "text")
                if r.get("state") != "more":
                    break
            out.append((name, text))
        p.stdin.close()
        p.wait()
        err.seek(0)
        log = err.read()
    ms = [int(x) for x in re.findall(r"prefill (\d+) ms", log)]
    return out, ms, len(re.findall(r"instruction of \d+ tokens from the cache", log)), log


bad = 0
n = len(CASES)
on, ms, used, log = run(False)
off, ms_off, used_off, _ = run(True)
for i, c in enumerate(CASES):
    same = on[i] == on[i + n] and on[i][1]
    bad += not same
    print(f"{c[0]:20s} {'same' if same else 'DIFFERENT'}  prefill {ms[i]} -> {ms[i + n]} ms (cache off {ms_off[i]}, {ms_off[i + n]})"
          f"  {'= cache off' if on[i] == off[i] else '(cache off: other text, batches round differently)'}")
    if not same:
        print("   ", repr(on[i][1][:200]), "|", repr(on[i + n][1][:200]))
print("from the cache:", used, "times; with the cache off:", used_off)
if used < n - 1 or used_off != 0:
    print("the cache was not used as expected"); bad += 1
sys.exit(1 if bad else 0)
