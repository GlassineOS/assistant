#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-or-later
"""A fake of the assistant service for the live run of the app (tools/live/run.sh): the lines of
docs/service.md on the socket, with canned behaviour. It answers a turn by echoing it word by
word (slowly, so a screenshot can catch it half way), counts the images it was given, turns a
recording into "heard N.N seconds" so a real capture is visible, and speaks with sine tones, one
audio piece per sentence. Usage: fake-service.py SOCKET_PATH"""
import base64, json, math, os, socketserver, struct, sys, threading, time

RATE = 24000


def tone(seconds, hz):
    n = int(RATE * seconds)
    return b"".join(struct.pack("<h", int(9000 * math.sin(2 * math.pi * hz * i / RATE))) for i in range(n))


def sentences(text):
    out, cur = [], ""
    for ch in text:
        cur += ch
        if ch in ".!?":
            out.append(cur.strip())
            cur = ""
    if cur.strip():
        out.append(cur.strip())
    return out


class Handler(socketserver.StreamRequestHandler):
    def setup(self):
        super().setup()
        self.lock = threading.Lock()
        self.stops = {}
        self.n = 0

    def send(self, obj):
        with self.lock:
            try:
                self.wfile.write((json.dumps(obj) + "\n").encode())
                self.wfile.flush()
            except OSError:
                pass

    def piece(self, rid, idx, **kw):
        self.send({"event": "piece", "request": rid, "index": idx, "kind": kw.pop("kind"), **kw})

    def end(self, rid, reason="finished"):
        self.send({"event": "end", "request": rid, "reason": reason, "compute_ms": 5})

    def speech(self, rid, idx, text, stop):
        for s in sentences(text):
            if stop.is_set():
                return idx, False
            secs = min(4.0, 0.5 + 0.06 * len(s))
            pcm = tone(secs, 440 + 40 * (idx % 4))
            self.piece(rid, idx, kind="audio", format="pcm_s16le", rate=RATE, channels=1,
                       data=base64.b64encode(pcm).decode(), text=s)
            idx += 1
            time.sleep(0.1)
        return idx, True

    def job(self, rid, cap, inp, opts, stop):
        time.sleep(0.4)
        self.send({"event": "state", "request": rid, "state": "running"})
        if cap == "transcribe":
            a = inp["audio"]
            secs = len(base64.b64decode(a["data"])) / 2 / a["rate"]
            time.sleep(0.8)
            if stop.is_set():
                return self.end(rid, "stopped")
            text = os.environ.get("FAKE_TRANSCRIPT", "what is the tallest mountain on earth")
            self.piece(rid, 0, kind="text", text=f"{text} ({secs:.1f} seconds heard)")
            return self.end(rid)
        if cap == "speak":
            _, ok = self.speech(rid, 0, inp["text"], stop)
            return self.end(rid, "finished" if ok else "stopped")
        # answer
        imgs = inp.get("images") or []
        said = inp.get("text", "")
        text = f"You asked: {said} "
        if imgs:
            sizes = ", ".join(f"{i['format']} of {len(base64.b64decode(i['data']))} bytes" for i in imgs)
            text += f"I can see {len(imgs)} image ({sizes}). A calm harbour under a pale sky. "
        text += "This is the fake service answering, one word at a time. It keeps going for a little while so that it can be stopped. Then it ends. "
        idx = 0
        for w in text.split(" "):
            if stop.is_set():
                return self.end(rid, "stopped")
            if w:
                self.piece(rid, idx, kind="text", text=w + " ")
                idx += 1
            time.sleep(float(os.environ.get("FAKE_WORD_MS", "120")) / 1000)
        if opts.get("speak"):
            idx, ok = self.speech(rid, idx, text, stop)
            return self.end(rid, "finished" if ok else "stopped")
        self.end(rid)

    def start(self, rid_resp, cap, inp, opts):
        self.n += 1
        rid = f"r{self.n}"
        stop = threading.Event()
        self.stops[rid] = stop
        self.send({"id": rid_resp, "result": {"request": rid, "priority": "foreground"}})
        threading.Thread(target=self.job, args=(rid, cap, inp, opts, stop), daemon=True).start()

    def handle(self):
        for line in self.rfile:
            try:
                m = json.loads(line)
            except ValueError:
                continue
            i, method, p = m.get("id"), m.get("method"), m.get("params", {})
            if method == "conversation.open":
                self.send({"id": i, "result": {"conversation": "c1"}})
            elif method == "conversation.turn":
                self.start(i, "answer", p["input"], p.get("options", {}))
            elif method == "request.start":
                self.start(i, p["capability"], p["input"], p.get("options", {}))
            elif method == "request.stop":
                s = self.stops.get(p["request"])
                if s:
                    s.set()
                self.send({"id": i, "result": {}})
            else:
                self.send({"id": i, "result": {}})


class Server(socketserver.ThreadingUnixStreamServer):
    daemon_threads = True


if __name__ == "__main__":
    path = sys.argv[1]
    os.makedirs(os.path.dirname(path), exist_ok=True)
    if os.path.exists(path):
        os.unlink(path)
    Server(path, Handler).serve_forever()
