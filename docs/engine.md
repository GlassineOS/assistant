# The assistant engine contract (version 1)

<!-- SPDX-License-Identifier: GPL-2.0-or-later -->

The assistant service (spec 001) is two programs. The **front**, `glassine-assistant-service`,
owns the socket, who is calling, permissions, the usage list, scheduling and memory. The
**engine** holds the model and does the computing. It is a separate program behind this line
contract, so another model or engine can stand in (FR-011): nothing in the service interface
names the model, and this page is enough to write an engine without the front's code (the
real engine is written in C++ against this page; `glassine-assistant-engine-stub` is a
deterministic stand-in with no model that the front's tests run on).

The schema is `docs/engine.schema.json`.

## Running it

The front starts the engine, with the program and arguments of its configuration
(`engine_command`), as a child process and talks to it on **stdin and stdout**, one message
per line: UTF-8 JSON, one object per line, ending in `\n`. A line is at most 128 MiB. The
engine

- never opens a network socket (FR-006) and does not need the network;
- writes **nothing about requests on stderr** (no text, no audio, no names: stderr goes to the
  service's log; diagnostics about the engine itself are fine);
- never learns which app a request is from: it sees only the request and conversation ids the
  front made up;
- leaves with status 0 when its stdin closes, or on SIGTERM. The front releases the engine
  (idle, low memory) by closing its stdin and kills it after 3 seconds if it is still there.

The engine is started **without** the model loaded and holds no model until it is told to
(`load`). It is started for `hello` alone as well, so it must start fast and small.

## Lock step

The front sends **one message and waits for its reply** before it sends the next. Every message
has an `id` (a number, 1 or more, the front's own); the reply carries the same `id` and is
either

- `{"id": N, "ok": true, ...}`, or
- `{"id": N, "error": {"code": "...", "message": "..."}}`.

The error `code` is one of `bad-request`, `unsupported`, `no-model`, `out-of-memory`, `busy`,
`failed`. The front never passes the engine's `message` on to an app (it could name the model);
it tells the app a fixed sentence for the code. An engine that sends a line that is not a reply
to the message in flight, or that is not JSON, is treated as crashed.

Any reply may carry `"dropped": ["c3", ...]`: conversations the engine let go of (below).

Lock step keeps engines simple: an engine is a loop that reads a line, does the work, writes a
line. The work is therefore cut into **steps** (below), so the front can interleave the
requests of several apps, pause background work behind foreground work, and stop a request
(FR-014, FR-019).

## Time

The engine states `max_step_ms` in `hello`: the longest it takes to answer `step`, `begin`,
`input`, `stop` and `drop`. The front allows that plus a grace (configuration
`step_grace_seconds`, 2 s) and **kills the engine** when it is not answered in time; every
request then ends with the error `unavailable` and every conversation is reported dropped. The
service stops a request within one step of the request to stop it (`request.stop` reaches the
engine as `stop` after the step in flight): `max_step_ms` is the stated stop time, so an
engine keeps its steps short (about 100 to 200 ms; one decoding batch, one sentence of speech,
one chunk of audio).

`load` is not bound by `max_step_ms`: the front allows it `load_timeout_seconds` (120 s).
`begin` must be quick: it registers the request and does not compute.

## Messages from the front

### `hello`

```json
{"op": "hello", "id": 1, "version": 1}
{"id": 1, "ok": true, "version": 1, "capabilities": [{"name": "answer", "inputs": ["text", "image", "audio"], "outputs": ["text", "audio"]}, {"name": "transform", "inputs": ["text"], "outputs": ["text"]}, {"name": "transcribe", "inputs": ["audio"], "outputs": ["text"]}, {"name": "speak", "inputs": ["text"], "outputs": ["audio", "play"]}, {"name": "describe", "inputs": ["image", "text"], "outputs": ["text"]}], "languages": [{"code": "de", "quality": "good"}, {"code": "en", "quality": "good"}], "voices": [{"id": "voice-1", "language": "de", "fast": true}], "max_request_bytes": 8388608, "max_parallel": 4, "max_step_ms": 200}
```

The first message. The reply is what the model (that is installed) can do, without loading
it. The front passes `capabilities`, `languages`, `voices` and the smaller of `max_request_bytes`
and its own limit on to apps (FR-010); nothing in them may name the model or the engine.

- `capabilities`: the capabilities of spec 001 FR-012 it offers: `name` (`answer`,
  `transform`, `transcribe`, `speak`, `describe`), the input kinds (`text`, `image`, `audio`) and the output kinds
  (`text`, `audio`, and for `speak` also `play`: the engine plays the speech through the
  person's audio output itself). A capability the installed model does not carry is left out.
- `languages`: every language the model supports (FR-016) and how well it is served
  (`good`, `fair`, `basic`).
- `voices`: `id`, `language`, and `fast`: prepared faster than it plays, so it suits reading
  longer text aloud (FR-012).
- `max_parallel`: how many requests the engine can hold begun at once (below). 1 or more.
- `max_step_ms`: see Time.
- `memory_bytes` (optional): the memory the loaded model needs. The model manifest's
  `memory_bytes` is what the front goes by (FR-022); this is the fallback when the manifest has none.

The **model manifest** (configuration `model_manifest`, default
`/usr/share/glassine/assistant/model.json`) is a JSON object that belongs to the engine and
the model's package. The front reads exactly one thing from it: `memory_bytes`, the memory
needed to hold the model (FR-022). It also says whether a model is installed at all: no readable
manifest means the service answers every request with `no-model` (FR-024). An engine reads the
rest of it however it likes (file names, checksums, licence).

### `load`

```json
{"op": "load", "id": 2}
{"id": 2, "ok": true}
```

Load the model. The front checked that memory is available (`MemAvailable` against the
manifest's `memory_bytes` plus a margin) before it sent this. Errors: `no-model` (nothing
usable is installed or the files fail the engine's checks), `out-of-memory`, `failed`. After an
error the front releases the engine.

### `begin`

```json
{"op": "begin", "id": 3, "request": "r7", "capability": "transform", "input": {"text": "Hello world."}, "options": {"transformation": "translate", "language": "de"}, "bounds": {"max_chars": 500}, "stream": false}
{"id": 3, "ok": true}
```

Register a request. Fields:

- `request`: the front's id for it (a string of letters and digits, unique in the engine's
  life).
- `capability`, `input`, `options`: as the app sent them (docs/service.md, Capabilities).
  Audio and images are base64 strings (below). Unknown fields are ignored.
- `bounds` (FR-015): `max_chars` (the longest text result, characters), `max_seconds`
  (the longest audio result), `languages` (the languages the app accepts), `style` (an
  instruction about tone and form). The engine should stop at the bound itself; the front
  enforces `max_chars` and `max_seconds` on what it forwards in any case, and ends the request
  with the reason `length`. Bounds are in characters and seconds, never tokens.
- `stream`: `true` for a `transcribe` request whose audio arrives in `input` messages.
- `conversation` (answer only): the front's id of a conversation. The engine keeps what it
  needs from the earlier turns (FR-017) and uses it in this turn.
- `instruction`: the conversation's standing instruction, with every turn of it.

`begin` does not compute: no tokens, no encoding. The engine holds the request and does the
work in `step`s. It may hold at most `max_parallel` requests at a time; the front does not
send more (and the error `busy` is the answer if it did). **The engine must be able to keep
several begun requests resumable in any interleaving**: the front decides, step by step,
which one runs next, so one request's step may be followed by another's, and the first one's
next step follows later. Errors: `bad-request` (the input is not valid), `unsupported`.

### `step`

```json
{"op": "step", "id": 4, "request": "r7"}
{"id": 4, "ok": true, "pieces": [{"kind": "text", "text": "Hallo Welt."}], "state": "done", "reason": "finished"}
```

Do **one step** of the request's work (at most `max_step_ms`) and say what it made. The reply:

- `pieces`: zero or more result pieces (below), in order.
- `state`:
  - `more`: there is more to do; call `step` again. With no pieces this is "working, nothing yet" (reading
    the prompt, encoding an image).
  - `input`: nothing to do until more streamed audio arrives (`input`); the front does not step
    the request again until an `input` message for it has been answered.
  - `done`: the request is complete and the engine has let go of it. `reason` is `finished`,
    `length` (the engine stopped at a bound) or `refused` (the model declined to answer).

The front forwards the pieces to the app as they come and makes the order between requests.

### `input`

```json
{"op": "input", "id": 5, "request": "r8", "audio": "AAAA", "last": false}
{"id": 5, "ok": true}
```

Streamed audio for a request begun with `stream: true` (FR-012: "worked on while it arrives").
`audio` is base64 of raw audio in the format the request said (`input.audio.format`, and `rate`);
`last` says no more follows. The engine works on what it has in the following steps: partial
transcriptions as `partial` pieces, then the final `text` once `last` is in. It may answer with
errors `bad-request` (the request takes no streamed audio).

### `stop`

```json
{"op": "stop", "id": 6, "request": "r7"}
{"id": 6, "ok": true}
```

Let go of the request, whatever its state, at once. For a request the engine no longer knows
(it finished) this is `ok` as well. `stop` does not touch the request's conversation.

### `drop`

```json
{"op": "drop", "id": 7, "conversation": "c3"}
{"id": 7, "ok": true}
```

Let go of a conversation's kept state (the app closed it). Unknown ids are `ok`.

A conversation the engine must give up on its own (memory, FR-017) is reported in the `dropped`
list of any later reply; the front tells the app, which can send the earlier turns again.

## Result pieces

A piece is an object with a `kind`:

| `kind` | Fields | Meaning |
|---|---|---|
| `text` | `text` | text that continues the result, in the order of the pieces |
| `partial` | `text` | a provisional transcription of the audio so far; the next `partial` or the final `text` replaces it |
| `audio` | `format` (`pcm_s16le`), `rate`, `channels`, `data` (base64), `text` (the sentence it says) | audio for one sentence, in order; sentences are prepared faster than they play when the voice is `fast` |
| `played` | `text` | the engine played this sentence through the audio output (`speak` with `options.output` `play`) |

The front numbers the pieces (`index`) and forwards them; it cuts a text piece at `max_chars`.

## Binary data

Audio and images are **base64** (RFC 4648, padded) inside the JSON strings, in both directions
(requests, pieces, `input`). The interface needs no second channel (FR-009), at the price of a
third more bytes; images and recorded audio are the largest messages, bounded by
`max_request_bytes`. Pieces of audio are small (a sentence).

## Memory

The front decides when the model is loaded (`load`) and when it is released. To release it the
front **ends the engine process** (closes stdin): the memory comes back with the process
(FR-021: idle, or at once when the system is short of memory and nothing is being computed).
The engine therefore needs no unload message and must free everything on exit; it must not
hold the model in memory before `load`.

## Errors and failure

- An engine that exits, hangs past its time, or breaks the lock step has failed: the front
  ends every request of it with the error `unavailable`, reports every conversation dropped,
  and starts a new engine on the next request.
- The engine does not retry or guess: an error code, and the front tells the app.
