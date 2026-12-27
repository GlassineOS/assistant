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

Rules on the wire, for an implementer who has only this page:

- Each line is one complete JSON object, written compactly with no raw newline inside (a
  newline in a string is the escape `\n`), then `\n`. Flush after every line.
- stdout carries messages and nothing else (no banner, no logging); a stray byte is a
  broken contract and the front treats the engine as crashed. Logging goes to stderr.
- The engine sends **nothing of its own accord**: every line it writes is the reply to the one
  message in flight, with the same `id`. It does not start with a greeting.
- Numbers are JSON numbers; `id` is an integer the engine returns unchanged. Unknown fields in
  a message are ignored; unknown values of known fields (an `op` it does not know) are answered
  with the error `bad-request`.
- The engine is single threaded as far as the contract goes: it may use as many threads as it
  likes to compute inside one message, but it answers one message before it reads the next.

## Lock step

The front sends **one message and waits for its reply** before it sends the next. Every message
has an `id` (a number, 1 or more, the front's own); the reply carries the same `id` and is
either

- `{"id": N, "ok": true, ...}`, or
- `{"id": N, "error": {"code": "...", "message": "..."}}`.

The error `code` is one of `bad-request`, `unsupported`, `no-model`, `out-of-memory`, `busy`,
`failed`. What the front tells the app for each: `bad-request` (`bad-request`), `unsupported`
(`unsupported`), `no-model` (`no-model`), `out-of-memory` (`not-enough-memory`), `busy` (`busy`),
anything else (`failed`). An error in reply to `begin`, `input` or `step` **ends that request**
(the engine lets go of it); an error in reply to `hello` or `load` ends the engine. The front never passes the engine's `message` on to an app (it could name the model);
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

`hello` and `load` are not bound by `max_step_ms`: the front allows each `load_timeout_seconds`
(120 s).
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
- `tools` (optional): `true` when the engine takes tools with `begin`; without it the front answers a
  request that names some with `unsupported`.
- `memory_bytes` (optional): the memory the loaded model needs. The model manifest's
  `memory_bytes` is what the front goes by (FR-022); this is the fallback when the manifest has none.

The **model manifest** (configuration `model_manifest`, default
`/usr/share/glassine/assistant/model.json`) is a JSON object that belongs to the engine and
the model's package. The front reads exactly one thing from it: `memory_bytes`, the memory
needed to hold the model (FR-022). It also says whether a model is installed at all: no readable
manifest means the service answers every request with `no-model` (FR-024). The engine reads the
rest of it; the fields of the real engine are below. The model's files are not part of this
repository: the service installs the model from the catalog and writes the manifest
(`docs/model-install.md`), or the person places a model and its manifest by hand.

## The real engine (`glassine-assistant-engine`)

The program in `engine/` implements this contract on llama.cpp (the GlassineOS fork, libllama
and libmtmd, linked statically) for the LFM3-Omni model family. It finds its manifest through
`--manifest PATH`, else the environment variable `GLASSINE_ASSISTANT_MODEL_MANIFEST`, else
`/usr/share/glassine/assistant/model.json`. The service puts the manifest it goes by in that
variable, so the two read the same file. `--threads N` overrides the manifest's `threads`;
`--verbose` (or `GLASSINE_ENGINE_VERBOSE=1`) writes timings (numbers, never content) to stderr.

**Builds.** The default is one static program (`make engine`, the tablet's `engine-aarch64`).
A distribution package builds it with `-DENGINE_SHARED=ON`: libllama, libmtmd and ggml are shared
libraries installed beside the engine (its rpath is `$ORIGIN`, so the engine and its libraries
go in one directory, `/usr/libexec/glassine-assistant`). On x86_64 it adds `-DENGINE_BACKEND_DL=ON`:
the CPU backend is built once per instruction set (`libggml-cpu-*.so`, ggml's
`GGML_CPU_ALL_VARIANTS`) and the engine loads the best one for the processor at the first `load`,
so one build runs on any x86_64 and uses AVX2 and FMA (or AVX-512, AMX) where they exist. It
writes the chosen features on stderr (`engine: CPU backend features: …`).

### The manifest fields

File names are relative to the directory of the manifest (an absolute path is used as is).
Everything but `text_model` is optional.

| Field | Default | Meaning |
|---|---|---|
| `format` | 1 | the manifest format |
| `text_model` | (needed) | the language model, a GGUF file |
| `encoders.vision` | none | the image encoder (`describe`, and `answer` with images) |
| `encoders.audio_in` | none | the audio encoder (`transcribe`, and `answer` with audio) |
| `encoders.speech_out` | none | the speech decoder and its voices (`speak`, and `answer` with `speak`) |
| `capabilities` | all the files allow | limits the offered capabilities (`answer`, `transform`, `transcribe`, `describe`, `speak`) |
| `languages` | `en` good | what `hello` reports (code and `good`/`fair`/`basic`) |
| `voices` | `female`, `male` | what `hello` reports (`id`, `language`, `fast`); the `id` is the voice name the model knows; `"*"` as `language` means every language of `languages` |
| `memory_bytes` | 0 | the memory the loaded model needs: the front's memory rule goes by it |
| `threads` | online CPUs | threads for computing (decoding and encoding) |
| `speech_mixed` | true | `answer` with `speak` is one generation of text and speech (below); `false`: the text first, the speech after it, sentence by sentence |
| `speech_first_frames` | 3 | the fewest frames (80 ms) a sentence has made before it may start (at most 12) |
| `speech_chunk_frames` | 6 | frames in each piece of a sentence that has started (at most 50). Before the start rule (below) a manifest set both to 100000 to send whole sentences only; the values are limited to their maximum now |
| `speech_safety` | 1.25 | margin on the time the rest of a sentence takes to make (1 to 4) |
| `speech_ms_per_frame` | 250 | what a speech frame costs before the engine has measured it |
| `speech_frames_per_char` | 1.0 | frames per character of text before the engine has measured it (German about 1.0) |
| `speech_codec_threads` | -1 | threads of the codec thread that runs beside the backbone (ggml's thread pools spin at their barriers, so two groups of compute threads on the same cores stall each other: several times slower per frame). -1 = the cores the process may use minus `threads`, at most 2; 0 = the codec runs in turn with the backbone. A value above the free cores is lowered to 0 |
| `speech_passes` | 2 | depthformer passes per audio frame of the speech decoder: 2 (6 + 6 codebooks, the default) or 3 (4 + 4 + 4, the model's own schedule, one more pass per frame, no audible difference in listening tests). Anything but 3 means 2 |
| `speech_seed` | -1 | seed of the sampling of the audio codes, -1 = random (a fixed one makes the speech repeatable, for tests) |
| `threadpool` | true | `false`: no thread pool, ggml starts its threads for every graph (the engine before it had one) |
| `poll` | 0 | 0 to 100: how long a compute thread spins for work before it sleeps (0 sleeps at once; the thread pool lives as long as the engine) |
| `context_tokens` | 4096 | tokens per conversation or request; more makes the conversation drop |
| `max_new_tokens` | 1024 | the longest text answer (then `length`) |
| `max_step_ms` | 200 | the step time `hello` promises (see below) |
| `max_parallel` | 4 | requests begun at once |
| `max_conversations` | 4 | conversations kept besides the running requests |
| `max_request_bytes` | 8388608 | what `hello` reports |
| `max_audio_seconds` | 120 | longer audio is `bad-request` |
| `image_max_tokens` | the encoder's | caps the tokens one image costs (less time and memory) |
| `default_language` | `en` | for `transcribe`, `speak` and `answer` with `speak` when the request names none |
| `default_voice` | first of `voices` | |
| `sampling` | greedy, no penalties | how text answers pick their words, see below |

`sampling` holds: `temperature` (0 = greedy: always the most likely word after the
penalties; above 0 a draw from `seed`, so the same seed and input give the same answer),
`top_k`, `top_p`, `min_p` (the draw's filters), `repeat_penalty` with `repeat_last_n`,
`presence_penalty`, `frequency_penalty` (penalise words used recently), and `dry_multiplier`,
`dry_base`, `dry_allowed_length`, `dry_last_n` (penalise continuing a phrase that already
appeared in the answer, the longer the stronger; `dry_last_n` -1 = the whole answer). The
penalties look at the answer only, not at the question, so a correction or rewrite that copies
the input is not pushed away from it. Small models tend to loop under plain greedy decoding;
a mild DRY and repeat penalty keeps them moving.

`data/model.example.json` is an example. A capability is offered when the files for it are
there: an encoder file that is missing is a capability that is left out of `hello`.

### What it does, and where it deviates

- **Capabilities.** `answer` (text, images or one recording in; text out, and speech with
  `options.speak`), `transform`, `transcribe`, `describe`, `speak`. Images and audio together in
  one `answer` are `unsupported`. `speak` with `output: "play"` is `unsupported` (the engine has
  no audio output; `hello` lists only `audio`).
- **Text** follows the manifest's `sampling` (greedy with no penalties when it has none). The chat template is the model's own, with its hidden
  reasoning switched off; the literal `<think>` tags are removed from the stream.
- **Conversations** keep the model's state per conversation (a slot with its own context): a new turn
  only computes what is new. The slot count is `max_parallel + max_conversations`; the least
  recently used idle conversation is given up when all are taken, one that no longer fits
  `context_tokens` is given up and the turn runs on its own; both are reported in `dropped`. A
  changed `instruction` or a template that formats the earlier turns differently makes the
  engine start the sequence again from the turns as text (images and audio of earlier turns
  become the word `[media]`). A turn that is stopped keeps what the app has seen; one that is
  stopped while the prompt is still being read gives the conversation up (`dropped`).
- **Steps.** Decoding runs in the step itself (about `max_step_ms` * 0.6, at most 16 tokens). Work
  that cannot be cut into steps (reading the prompt with its images or audio, one sentence of
  speech) runs on a worker thread; `step` answers `more` with no pieces until it is done, so a
  step stays within `max_step_ms` while the model is busy; other requests wait their turn
  meanwhile (one such job at a time). `stop` of a request in such a job returns at once and
  aborts the computation at its next check; a single encoder pass cannot be aborted and still
  runs to its end.
  On slow hardware a single token can take longer than `max_step_ms`: the manifest's value has
  to be at least that.
- **Drafting for `fix` and `rewrite`.** The text of these two transformations is mostly the input
  text again, so the engine looks the last three tokens up in the request's own tokens (the prompt
  with the input, then what it has written) and, when they occur before, takes the up to three
  tokens that followed them as a draft. The draft is checked in the same decoding step as the token
  before it, with the sampler of the request token by token, so the text is the one the engine
  would write without drafting (same sampling settings and seed, same text); a token that differs
  ends the check, and the rest of the draft is cut from the sequence again. Checking several tokens
  costs about 1.4 to 2.2 times one on an SDM636 class CPU, so drafting pays only where the
  drafts are nearly always right: corrections are about a fifth faster, summaries and free
  answers are not (equal or slower), and the other capabilities and transformations, speech and
  prompts with media do not draft. `GLASSINE_ENGINE_NO_DRAFT=1` in the engine's environment turns it off
  (no rebuild); `GLASSINE_ENGINE_VERBOSE` logs the tokens drafted and accepted per request.
- **The instruction is read once.** What stands before the person's text is the same for every
  request of a kind. The engine keeps its state after the first one (up to 8 instructions, about
  1.4 MB each), and later requests start from it. The answers are the same.
  `GLASSINE_ENGINE_NO_PREFIX=1` in the engine's environment turns it off.
- **`fix`, `rewrite`, `summarize`, `shorten` and `bullets` name the text's language** in the
  instruction ("the following German text … Answer in German."), found from its script, its
  common words and the letters only that language writes, and send it in one message with the text. Without that the model often answers in
  English. English and unclear texts get the instruction as a system message without a name, and
  so do requests that carry `bounds.languages`.
- **Tool calls only where tools are offered** (`begin`, `tools`). Everywhere else the token that opens
  one is never sampled: small quantizations otherwise wrap a rewrite or summary in a call. With
  tools, the text up to that token follows `sampling`; behind it a grammar made from the
  declarations takes over, always the likeliest token, so a call names a tool that was offered,
  with its own arguments and values of their type. The model's own format is used: the tools as
  JSON lines in the system message, the result as a message of the role `tool`. The control
  tokens of that format are taken apart in a result, so text from a calendar can't open a call or
  a message of its own. The list of tools is read once like every instruction (above).
- **`fix` and `translate` run without the phrase penalty** (`dry_*`): their answer has to repeat what
  the text repeats.
- **Streamed `transcribe`** collects the audio and transcribes it when `last` arrives: there
  are no `partial` pieces yet (the contract allows none).
- **`speak`** returns the audio of a sentence in consecutive `audio` pieces as it is made
  (`pcm_s16le`, mono, the voice's rate: 24000 Hz). The sentence starts when the rest of it is
  sure to arrive in time (below), then pieces of `speech_chunk_frames` frames follow, the rest at
  the end. The first piece of a sentence carries its `text`, the following ones carry
  `"text": ""` and `"continued": true`; joined in order the pieces are the sentence's PCM.
  `max_seconds` is honoured (`length`).
- **Written-only requests never switch mode.** Without `speak`, the sampler never picks the four
  switching tokens (`<|text_start|>`, `<|text_end|>`, `<|mixed_start|>`, `<|mixed_end|>`, logit
  bias −∞): small quantizations otherwise open a spoken answer by themselves and then repeat
  `<|text_end|>` up to the length bound. The fallback of a mixed answer to text-only does the same.
- **`answer` with `speak`** is one generation of text and speech (the model's interleaved mode,
  `<|mixed_start|>`: a block of text, then a block of speech, and so on, through the fork's
  `mtmd_helper_gen_audio` with `MTMD_HELPER_GEN_AUDIO_OUT_MIXED`; the system prompt asks for
  "interleaved text and audio" and names voice and language). `text` pieces come as the tokens are
  written, `audio` pieces in between as the start rule allows; the audio of the answer is one stream, cut
  into the sentences of the text (below). The `text` of an `audio` piece of a mixed answer is
  empty (the words are the `text` pieces); the first piece of a sentence has no `continued`.
  The sequence of such an answer holds speech frames, not its text: the conversation goes on
  from the turns as text (the next prompt is read again). A model that stops speaking before it
  stops writing (it happens with the smallest quantizations) has the sentences it did not get to
  read by the speech pass after the text, as `speak` does. With `speech_mixed` false, or a model
  whose speech pipeline cannot run on the text context, the answer is written first and read after.

### Speech without gaps

The voice is made slower than it plays (on the tablet one 80 ms frame takes 190 to 230 ms: 0.4
times real time), so playing a sentence from its first frames runs dry before the end, and a gap
in a word is worse than a pause between sentences. The engine therefore holds the frames of a
sentence back and sends them when the rest is sure to be there when the playback needs it
(`engine/src/playout.hpp`, tested in `engine/test/playout_test.cpp`).

- The playback is modelled as gapless from the first piece: `end` is when everything sent will
  have played (`max(now, end) + duration` on every piece sent).
- A sentence that starts at `S = max(now, end)` needs its frame `i` at `S + i * 80 ms`. The
  frames come one after the other, slower than they play, so the last one is the one at risk. The
  sentence may start when `now + (total - made) * ms_per_frame * safety <= S + (total - 1) * 80 ms`,
  with at least `speech_first_frames` made (a sentence the voice has finished always goes).
  What was sent before and still plays gives the next sentence room (`S` later).
- `total` is estimated from the text: `frames_per_char * 1.1 * characters`, never less than
  `made + 6` while the voice has not finished; a sentence of a mixed answer whose end has not
  been written yet is assumed 40 characters longer. `ms_per_frame` is the measured wall time per
  frame of the request (text steps and waiting included), blended with the prior until 24 frames
  are made. Both are recalibrated from what finished (half and half with the earlier value),
  `frames_per_char` from the whole answer or sentence.
- In a mixed answer the audio is one stream while the text is in sentences: the audio is cut
  where the estimate says a sentence ends (`frames_per_char` times its characters, the text is
  written well ahead of the speech), at the quietest 10 ms within 0.5 s of that point, so a cut
  that is a little off does not land inside a word. Audio is not sent beyond 0.5 s before the
  estimated end of a sentence whose text is complete, until it is cut.
- **Errors** found in the media (a file that is not an image, audio that cannot be decoded) are
  `bad-request` in reply to the first `step`, not to `begin` (`begin` does not compute).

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
- `tools` (answer only, optional): what the model may call: `name`, `description`, `parameters`
  (the subset of JSON Schema of `docs/tools.md`). Not together with `options.speak`. `call: false`
  keeps them in the prompt but lets the model only write.

**A tool call ends the request**: the last step has the piece `{"kind": "tool_call", "name",
"arguments"}`, `state` `done` and the reason `tool`. The front runs the tool and goes on with a
new `begin` in the same conversation, with the same `tools` and the input `{"tool_result": {"name",
"text"}}`; the engine answers from there or calls again. The front always gives a request with
tools a conversation, one of its own when the app opened none.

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
    `length` (the engine stopped at a bound), `refused` (the model declined to answer) or `tool` (above).

The front forwards the pieces to the app as they come and makes the order between requests.

### `input`

```json
{"op": "input", "id": 5, "request": "r8", "audio": "AAAA", "last": false}
{"id": 5, "ok": true}
```

Streamed audio for a request begun with `stream: true` (FR-012: "worked on while it arrives").
`audio` is base64 of raw audio in the format the request said (`input.audio.format`, and `rate`);
`last` says no more follows. The engine works on what it has in the following steps: partial
transcriptions as `partial` pieces, then the final `text` once `last` is in. It answers `bad-request` when the request takes no streamed audio (see Steps in detail).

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

### What `begin` carries, by capability

`input` and `options` are what the app sent (docs/service.md, Capabilities), unchanged; the
engine reads these fields and ignores the rest:

| `capability` | `input` | `options` |
|---|---|---|
| `answer` | `text`; `images`: `[{format, data}]`; `audio`: `{format, rate, data}` (at least one) | `speak` (bool: also produce `audio` pieces), `voice` |
| `transform` | `text` | `transformation` (`summarize`, `shorten`, `bullets`, `fix`, `rewrite`, `translate`, `free`), `language` (`translate`), `tone` (`rewrite`), `instruction` (`free`) |
| `transcribe` | `audio`: `{format, rate, data}`, or `{format, rate, stream: true}` and then `input` messages | `language` |
| `speak` | `text` | `voice`, `language`, `output` (`audio` or `play`) |
| `describe` | `image`: `{format, data}` | `task` (`describe` or `read`), `question` |

`input.audio.format` is `pcm_s16le` (little-endian signed 16-bit, mono, at `rate`) or a
container the engine reads (`wav`, `ogg`, ...); an engine that can't read a format answers
`bad-request`. The front has already checked that the capability, and the input and output
kinds the request uses, are in the engine's `hello`; the engine checks the rest of the content.

## Steps in detail

A request's life in the engine: `begin`, then `step` until a reply says `done` (or the front
sends `stop`, or the request fails).

- A `step` reply is `{"id": N, "ok": true, "pieces": [...], "state": "more" | "input" | "done"}`;
  `reason` goes with `done`. `pieces` (a list, empty when nothing was made) and `state` are always there.
- After `done` (and after any error) the engine has already forgotten the request: a later
  `step` or `input` for it is `bad-request`; a later `stop` is `ok`.
- The front does not send `step` to a request that last said `input` until its next `input`
  message has been answered, and it steps requests in whatever interleaving the scheduler
  chooses: a request's state lives entirely in the engine, between steps.
- Pieces of one request are delivered in the order of the replies and, inside a reply, in the
  order of the list. The front numbers them. Text is cut on the front's side at `max_chars`
  (the engine should stop there as well, with `done` and `reason: "length"`).
- A `text` piece is a **continuation**: the app concatenates them. They may split anywhere,
  also inside a word (a token at a time is typical), and must be valid UTF-8 pieces (never half
  a character). An answer's text is exactly the words the model confirmed: with a speed-up such as
  speculative decoding the engine sends a word only once the model itself has accepted it
  (spec 001 FR-023); nothing a draft guessed and the model did not confirm is ever sent.
- For `transcribe` the `partial` pieces are provisional and are replaced as a whole by the next
  `partial` or by the final `text` (sent once, with `done`, when `last` has been seen).
- For `speak` with `options.output` `audio`, one `audio` piece per sentence, in order, each
  with the sentence's text in `text`; with `play` one `played` piece per sentence, sent after
  that sentence has been played. For `answer` with `options.speak`, the `text` and `audio` pieces
  come interleaved, in the order the engine made them (a mixed answer, "Speech without gaps"); an
  engine that cannot write and speak at once sends the text first and the audio after it.
- A piece of a `kind` not in the table below is dropped by the front.
- `max_step_ms` is a promise: a step that can't finish in it returns with `more` (and fewer or no
  pieces) instead.

### Streamed audio

For `begin` with `"stream": true`, `input` carries audio chunks: base64 of raw audio of the
`format` and `rate` given in `begin`'s `input.audio`, in order, any size (at most a few seconds
each). The engine answers `input` at once (it queues the audio) and works on it in the
`step`s that follow: `more` while it has work, `input` when it has consumed everything it has and
waits for more. After a chunk with `"last": true` the engine finishes: the final `text` and
`done` with `finished`. A chunk after `last`, or for a request that is not streamed, is
`bad-request`.

## An example session

```
front → {"op":"hello","id":1,"version":1}
engine→ {"id":1,"ok":true,"version":1,"capabilities":[...],"languages":[...],"voices":[...],"max_request_bytes":8388608,"max_parallel":4,"max_step_ms":200}
front → {"op":"load","id":2}
engine→ {"id":2,"ok":true}
front → {"op":"begin","id":3,"request":"r1","capability":"answer","input":{"text":"Hi"},"options":{},"bounds":{},"stream":false}
engine→ {"id":3,"ok":true}
front → {"op":"begin","id":4,"request":"r2","capability":"transform","input":{"text":"Guten Tag."},"options":{"transformation":"translate","language":"en"},"bounds":{},"stream":false}
engine→ {"id":4,"ok":true}
front → {"op":"step","id":5,"request":"r2"}
engine→ {"id":5,"ok":true,"pieces":[{"kind":"text","text":"Good "}],"state":"more"}
front → {"op":"step","id":6,"request":"r1"}
engine→ {"id":6,"ok":true,"pieces":[{"kind":"text","text":"Hello"}],"state":"more"}
front → {"op":"stop","id":7,"request":"r1"}
engine→ {"id":7,"ok":true}
front → {"op":"step","id":8,"request":"r2"}
engine→ {"id":8,"ok":true,"pieces":[{"kind":"text","text":"day."}],"state":"done","reason":"finished"}
front closes the engine's stdin; the engine exits with status 0
```

## Result pieces

A piece is an object with a `kind`:

| `kind` | Fields | Meaning |
|---|---|---|
| `text` | `text` | text that continues the result, in the order of the pieces |
| `partial` | `text` | a provisional transcription of the audio so far; the next `partial` or the final `text` replaces it |
| `audio` | `format` (`pcm_s16le`), `rate`, `channels`, `data` (base64), `text` (the sentence it says; empty on a continuation), `continued` (optional, `true`: more of the same sentence as the piece before) | audio of a sentence, in order; a sentence may come in several consecutive pieces (a first short one so playback starts early), each a seamless continuation of the PCM before it; sentences are prepared faster than they play when the voice is `fast`. In a mixed answer (`answer` with `speak`) `text` is empty and the pieces are in between the `text` pieces, the sentence's pieces seamless one after the other. A consumer that plays pieces as they come needs nothing more; one that wants whole sentences joins a piece with `continued` to the one before |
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
