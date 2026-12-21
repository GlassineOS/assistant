#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""Drafting must not change the answer (needs a model; CI has none, like make engine-test).

  tools/engine-draft-test.py ENGINE MODEL_DIR

Runs the engine twice per case, with GLASSINE_ENGINE_NO_DRAFT=1 and without, on fix and rewrite
requests, with the greedy sampling and with the sampling of the manifest (fixed seed), and
requires the same text. Drafts must also have been made and accepted (the verbose log), and a
request that is not fix or rewrite must not draft. MODEL_DIR holds a model.json and its files.
"""
import json, os, re, subprocess, sys, tempfile

ENGINE, MODEL_DIR = sys.argv[1], sys.argv[2]

FIX = ("The quick brown fox jumpd over the lazy dog. Yesterday we was going to the market "
       "and bought three apple, two bananas and a loaf of bread. The market was verry crowded "
       "and we had to wait for a long time. The quick brown fox jumpd over the lazy dog again.")
LONG = (FIX + " ") * 3
CASES = [
    ("fix-short", {"text": FIX}, {"transformation": "fix"}, {}),
    ("fix-long", {"text": LONG}, {"transformation": "fix"}, {}),
    ("rewrite", {"text": FIX}, {"transformation": "rewrite", "tone": "formal"}, {}),
    ("fix-greedy", {"text": FIX}, {"transformation": "fix"}, {"temperature": 0.0, "seed": 7}),
    ("rewrite-greedy", {"text": FIX}, {"transformation": "rewrite"}, {"temperature": 0.0, "seed": 7}),
    ("fix-stochastic", {"text": FIX}, {"transformation": "fix"}, {"temperature": 0.8, "seed": 42}),
    ("fix-capped", {"text": LONG}, {"transformation": "fix"}, {"max_new_tokens": 23}),
    ("summarize", {"text": FIX}, {"transformation": "summarize"}, {}),
]


def manifest(tmp, over):
    m = json.load(open(os.path.join(MODEL_DIR, "model.json")))
    m["text_model"] = os.path.realpath(os.path.join(MODEL_DIR, m["text_model"]))
    for k in ("encoders", "voices"):
        m.pop(k, None)
    m["capabilities"] = ["answer", "transform"]
    m["speech_mixed"] = False
    m["threads"] = min(m.get("threads", 4), 8)
    m["max_parallel"] = 1
    m["max_conversations"] = 0
    m["context_tokens"] = 2048
    if "max_new_tokens" in over:
        m["max_new_tokens"] = over["max_new_tokens"]
    s = m.setdefault("sampling", {})
    for k in ("temperature", "seed"):
        if k in over:
            s[k] = over[k]
    p = os.path.join(tmp, "m.json")
    json.dump(m, open(p, "w"))
    return p


def run(tmp, case, draft):
    name, inp, opt, over = case
    env = dict(os.environ, GLASSINE_ENGINE_VERBOSE="1")
    env.pop("GLASSINE_ENGINE_NO_DRAFT", None)
    if not draft:
        env["GLASSINE_ENGINE_NO_DRAFT"] = "1"
    msgs = [{"op": "hello", "id": 1, "version": 1}, {"op": "load", "id": 2},
            {"op": "begin", "id": 3, "request": "r1", "capability": "transform", "input": inp,
             "options": opt, "bounds": {}, "stream": False}]
    errf = tempfile.TemporaryFile("w+", errors="replace")  # a file: the log is long and a full pipe would stop the engine
    p = subprocess.Popen([ENGINE, "--manifest", manifest(tmp, over)], stdin=subprocess.PIPE,
                         stdout=subprocess.PIPE, stderr=errf, text=True, env=env)

    def send(m):
        p.stdin.write(json.dumps(m) + "\n"); p.stdin.flush()
        r = json.loads(p.stdout.readline())
        assert "error" not in r, (name, r)
        return r
    for m in msgs:
        send(m)
    text, n, reason = "", 4, None
    while True:
        r = send({"op": "step", "id": n, "request": "r1"}); n += 1
        text += "".join(x["text"] for x in r.get("pieces", []) if x["kind"] == "text")
        if r["state"] == "done":
            reason = r.get("reason"); break
    p.stdin.close(); p.wait(); errf.seek(0); err = errf.read()
    m = re.search(r"drafted (\d+) tokens, (\d+) accepted", err)
    toks = re.search(r"done: (\d+) tokens in (\d+) ms", err)
    return text, reason, (int(m[1]), int(m[2])) if m else None, (int(toks[1]), int(toks[2])) if toks else None


bad = 0
with tempfile.TemporaryDirectory() as tmp:
    for case in CASES:
        a = run(tmp, case, False)
        b = run(tmp, case, True)
        same = a[0] == b[0] and a[1] == b[1] and a[3][0] == b[3][0]
        want_draft = case[2]["transformation"] in ("fix", "rewrite")
        d = b[2]
        ok = same and a[2] is None and ((d is not None) == want_draft)
        if want_draft and case[0] != "fix-capped":
            ok = ok and d is not None and d[1] > 0
        print("%-16s %s  tokens %d  reason %s  drafted/accepted %s  ms/token %.0f -> %.0f"
              % (case[0], "ok  " if ok else "FAIL", b[3][0], b[1], d, a[3][1] / max(a[3][0], 1), b[3][1] / max(b[3][0], 1)))
        if not ok:
            bad += 1
            print("  plain :", repr(a[0][:200])); print("  drafts:", repr(b[0][:200]))
sys.exit(1 if bad else 0)
