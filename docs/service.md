# The assistant service

<!-- SPDX-License-Identifier: GPL-2.0-or-later -->

`glassine-assistant-service` (spec 001, `specs/001-assistant-service/spec.md`) holds one
language model for every app in the person's session and offers it through one public,
versioned interface: **answer**, **transform**, **transcribe**, **speak** and **describe**.
Everything runs on the device: what apps and the person send never leaves it, and there is no telemetry (FR-006). The service's only network use is fetching the model, on the person's confirmation (`docs/model-install.md`).

It is the **front**: the socket, who is calling, permissions, the usage list, scheduling and
memory. The model lives in the **engine**, a separate program behind a line contract
(`docs/engine.md`), so another model or engine can stand in (FR-011): nothing here names a
model. The schema of the interface is `docs/service.schema.json`; every example of this page
is a file in `docs/examples/`, checked against the schema by the tests. A client library for
Rust and a command line client are in `crates/client` (`glassine-assistant`).

## The interface in one minute

Socket: `$XDG_RUNTIME_DIR/glassine-assistant/service`. One JSON object per line, UTF-8,
ending in `\n`. A client sends **requests**, the service sends **responses** (same `id`) and
**events** (for the requests the client started, no `id`).

```
→ {"id": 1, "method": "request.start", "params": {"capability": "transform", "input": {"text": "Guten Tag."}, "options": {"transformation": "translate", "language": "en"}}}
← {"id": 1, "result": {"request": "r3", "priority": "foreground"}}
← {"event": "piece", "request": "r3", "index": 0, "kind": "text", "text": "Good day."}
← {"event": "end", "request": "r3", "reason": "finished", "compute_ms": 410}
```

An app learns what the system offers with `hello` before it uses anything (FR-010).

## Who is calling (FR-001)

The service asks the operating system who is calling (`SO_PEERCRED`). The caller's process id
and user id are the system's answer, never the caller's.

- Only the person's own user is answered; a connection of another user is closed without a word.
- The **app id** (a reverse-DNS name such as `org.example.Notes`, decision 0019) is, in this order:
  1. a Flatpak sandbox: the `name` in `[Application]` of `/proc/<pid>/root/.flatpak-info`;
  2. else the app's own control group: the last name of the process's cgroup path,
     `app-<launcher>-<App.Id>-<n>.scope` (or `...@<n>.service`), where a `-` inside an id is
     written `\x2d`. The launch helper starts every app in such a group; the background manager
     keeps the name wherever it moves the process (`/glassine-bg/app-...scope`).
- A process in neither has no app id: its first request is answered `unknown-caller` and the
  connection is closed.
- A name an app gives itself in a request (`label`, an `app` field, anything) is ignored; it
  never decides access. The group name is a convention between launcher and services, not a
  boundary: only a **sandbox** keeps one app from starting as another, so an app that has to
  be told apart from the person's own programs belongs in one.
- `sandboxed` (`hello`) says whether a `.flatpak-info` record exists. It fails closed: a
  record that can't be read counts as a sandbox. The person's own tools (below) are for
  unsandboxed callers only.

One app can never see, continue, stop or learn about another app's requests or conversations
(FR-008): every id is made by the service for the app that asked, and an id that belongs to
another app is answered exactly as an id that does not exist (`not-yours`).

## Permissions (FR-003, FR-004)

Per app, the person decides two things:

- `use`: the app may make requests while it is in front;
- `background`: it may also make requests while it is not in front.

Each is `allowed`, `refused` or `unasked`. The choices are kept in
`$XDG_CONFIG_HOME/glassine/assistant-apps.json`. Parts of the system itself, listed one id
per line in `/usr/share/glassine/assistant/system-apps` (the keyboard, the assistant app),
have `use` allowed without being asked. Background is never on unless the person turns it on
in Settings. The person's choice wins over the system list.

**In front or not** is decided from the caller's control group, read at every request: a
process below `glassine-bg` (the background manager's groups, `/glassine-bg/` and
`/glassine-bg/frozen/`) is in the background; every other group is in front. A group that
can't be read counts as background (the stricter answer). A request may say
`"priority": "background"` to lower its own priority; it can never raise it.

**Asking.** The first request of an app whose `use` is `unasked` is answered
`permission-needed` at once. When the configuration has an `ask_command`, the service also
starts it, without waiting for it, with the app id and `use` appended to its arguments, once
per app while the service runs; that program draws the person's prompt and answers it with
`permission.set`. The app asks again after the person has answered.

A request that lacks a permission is answered with an error that names it (FR-004), never with an
empty or made-up result:

| Situation | `code` | `permission` | `state` |
|---|---|---|---|
| a third-party app, never asked | `permission-needed` | `use` | `unasked` |
| the person refused the app | `not-allowed` | `use` | `refused` |
| not in front, background not turned on | `permission-needed` | `background` | `unasked` |
| not in front, background refused | `not-allowed` | `background` | `refused` |

The same holds for every capability, and for `conversation.open`. Nothing is computed and no
engine is started for a refused request.

**The Flatpak permission (FR-002).** A sandboxed app reaches the service with one
permission and no other hole:

```
flatpak run --filesystem=xdg-run/glassine-assistant org.example.Notes
```

(in a manifest: `finish-args: --filesystem=xdg-run/glassine-assistant`). To let the client
library start the service when it is not running (Starting the service, below) the app also
needs `--talk-name=org.glassine.Assistant1`; without it the app finds the socket only while
the service runs, which the system's own apps keep true.

## The methods

| Method | Params | Result | Who |
|---|---|---|---|
| `hello` | | `version` (1), `tools` (the installed model can use tools), `app` (who the service takes the caller for), `sandboxed`, `permissions` (`use`, `background`, `tools`), `capabilities` (`name`, `inputs`, `outputs`), `languages` (`code`, `quality`: `good`, `fair`, `basic`), `voices` (`id`, `language`, `fast`), `max_request_bytes`, `max_result_chars` | any |
| `status` | | `engine`: `running`, `pid`, `starts`, `loaded`, `loads` | any |
| `permission.get` | | the caller's `use`, `background`, `tools` | any |
| `permission.set` | `app`, `use`, `background`, `tools` (each `allowed`, `refused`, `unasked`; one or more) | that app's states | unsandboxed only |
| `permission.list` | | `apps`: every app with a choice, and the system's, with its states | unsandboxed only |
| `usage.list` | `app` (optional) | `entries`: `app`, `capability`, `started` (unix seconds), `compute_ms` | unsandboxed only |
| `usage.clear` | `app` (optional) | `{}` | unsandboxed only |
| `model.state` | | `state` (`none`, `downloading`, `verifying`, `installing`, `installed`, `failed`), `installed` (`id`, `name`, `by_service`, `disk_bytes`, `license`), `offer` (name, sizes, `source`, `license` for this device), `progress` (`done_bytes`, `total_bytes`, while working), `error` (`code`, `message`) | any |
| `model.catalog` | | `models`: every offer for this device, the suggested first | any |
| `model.install` | `accept_license` (true: the person has seen and accepted the licence), `model` (catalog id; default the offer), `license_url` (the address shown) | the state | unsandboxed only |
| `model.cancel` | | the state | unsandboxed only |
| `model.remove` | | the state | unsandboxed only |
| `request.start` | `capability`, `input`, `options`, `bounds`, `private`, `priority`, `tools` | `request` (id), `priority` | any with `use` |
| `request.input` | `request`, `audio` (base64), `last` | `{}` | the request's app |
| `request.stop` | `request` | `{}` | the request's app |
| `conversation.open` | `instruction` (optional) | `conversation` (id) | any with `use` |
| `conversation.turn` | `conversation`, `input`, `options`, `bounds`, `priority`, `tools` | like `request.start` | the conversation's app |
| `conversation.close` | `conversation` | `{}` | the conversation's app |
| `tools.list` | | `providers`: `id`, `name`, `description`, `tools` (`name`, `title`, `changes`) | any |
| `tool.answer` | `request`, `call`, `allow` | `{}` | the request's app |

`hello` is where an app learns what the running system offers: the capabilities with their
input and output kinds, every language with how well it is served (FR-016), the voices (and
which are `fast`: prepared faster than they play, so they suit reading longer text aloud), and
the largest request. Without an installed model `hello` still answers; a capability the
installed model does not carry is not listed and is answered `unsupported`. **An older app
keeps working on a newer system**: version 1 only ever gains optional fields and new `kind`s of
piece, which clients ignore when they don't know them.

`status`, `model.*` and the person's tools (`permission.*`, `usage.*`) do not count as use of the model:
they neither start the engine nor keep it from being released.

## Installing the model (FR-027 to FR-034)

With no model installed, every request is answered `no-model` and `model.state` says what is on offer
for this device: the model's name, how much it downloads and takes, where it comes from and its licence
(name, link, summary), so an app can show all of it before the person agrees. `model.install` starts
the installation: only the person's own tools can (as with permissions, a sandboxed app is answered
`not-allowed`), and only with `accept_license: true`, which means the person has seen and accepted the
licence; the service records that next to the model. The service fetches, checks and installs the model
on its own thread and keeps running for it with no client connected; `model.state` (any app) follows it
(`done_bytes` of `total_bytes`) and `model.cancel` stops it (a second `model.install` continues from the
byte where it stopped). A failure is the state `failed` with a code: `no-space`, `no-connection`,
`download-failed`, `checksum-mismatch` or `install-failed`. `model.remove` deletes a model the service
installed (not one the person placed there) and everything fetched for an installation; it is
answered `busy` while a request runs. A model that is installed already is refused by `model.install`
(`bad-request`: remove it first). How it works, the catalog and how to add a model: `docs/model-install.md`.

## Capabilities (FR-012)

`request.start` with a `capability`, an `input` object and `options`:

| Capability | `input` | `options` | Pieces |
|---|---|---|---|
| `answer` | `text`, `images` (list of `{format, data}`), `audio` (`{format, rate, data}`): at least one | `speak` (also answer with speech, see below), `voice` | `text`; with `speak` also `audio`, interleaved with the text |
| `transform` | `text` | `transformation`: `summarize`, `shorten`, `bullets`, `fix`, `rewrite`, `translate`, `free`; `language` (`translate`: required), `tone` (`rewrite`), `instruction` (`free`: required) | `text` |
| `transcribe` | `audio`: `{format, rate, data}` recorded, or `{format, rate, stream: true}` and then `request.input` | `language` | `partial`, then `text` |
| `speak` | `text` | `voice`, `language`, `output`: `audio` (default) or `play` | `audio` (a sentence in one or more pieces), or `played` |
| `describe` | `image`: `{format, data}` | `task`: `describe` (default) or `read` (the text written in it); `question` | `text` |

**Speech with an answer.** `answer` with `speak` is one request: the `text` pieces and the `audio`
pieces of the answer come together, in the order the engine made them (a block of text, speech for a
while, more text, ...), not the text first and the speech after it. An app that plays audio as it
arrives needs one player and nothing else: the engine sends a sentence's speech only when the rest
of it is sure to arrive before the playback gets there, so a sentence plays without gaps (between
sentences a pause is possible, the voice is slower than real time on small hardware). The `text` of
such `audio` pieces is empty, the words are the `text` pieces; the first piece of a sentence has no
`continued`. `request.stop` ends both.

The result of `transform` is in the language of the text unless `translate` names one.
Binary data is **base64** (RFC 4648, with padding, no line breaks) inside the JSON strings, in
both directions: the interface needs no second channel (FR-009). A request line is at most
`max_request_bytes` (`hello`); a longer one is answered `too-large`.

**Bounds (FR-015)**, `bounds` of a request, never exceeded by the service: `max_chars` (the
longest text result, counted in characters), `max_seconds` (the longest audio result),
`languages` (the languages the app accepts), `style` (an instruction about tone and form, for
`answer`). When a bound is reached the result ends with the reason `length`.

**Private (FR-007).** `"private": true` marks a request nothing of which is kept, not even a
usage entry. A conversation turn can't be private.

### Streamed audio

`transcribe` with `"stream": true` takes its audio while the person speaks: the app sends
`request.input` with consecutive chunks of audio (`last: true` on the final one). The service
passes each chunk on at once, so the text is ready soon after the person stops. The result is
`partial` pieces (a provisional text of everything so far; the next replaces it) and, after
`last`, the final `text`.

### Conversations (FR-017)

`conversation.open` (with an optional standing `instruction`) returns a conversation id;
`conversation.turn` sends one turn of `answer` into it (`input`: `text`, `images`, `audio`);
`conversation.close` ends it. The service keeps what it needs to answer the next turn without
reading the earlier turns again, for as long as the conversation is open and memory allows. A
conversation the service had to drop (the engine gave it up, or was released after being idle)
is reported with the event `conversation.dropped`; the app opens a new one and sends the earlier
turns again. Kept history beyond an open conversation is the app's. One turn runs at a time
(`busy`).

## Results as they are produced (FR-013)

A request's result arrives as **events** on the same connection:

| Event | Fields | Meaning |
|---|---|---|
| `state` | `request`, `state` | `loading`: the model is being loaded and the request waits (FR-021); `running`: it has loaded. Sent only to requests that were told `loading`. |
| `piece` | `request`, `index`, `kind`, ... | part of the result; `index` numbers the pieces 0, 1, 2, ... in the order they belong |
| `end` | `request`, `reason`, `compute_ms` | the last event of a request: `finished`, `length` (a bound was reached), `stopped`, `refused` (the model declined) |
| `error` | `request`, `error` | the last event of a request that failed after it had started |
| `conversation.dropped` | `conversation` | see Conversations |

Pieces by `kind`:

| `kind` | Fields |
|---|---|
| `text` | `text`: continues the result |
| `partial` | `text`: a provisional transcription; replaced by the next `partial` or the final `text` |
| `audio` | `format` (`pcm_s16le`), `rate`, `channels`, `data` (base64), `text` (the sentence it says; empty on a continuation), `continued` (optional, `true`: the piece continues the sentence of the piece before; a sentence can come in several pieces) |
| `played` | `text`: the service played this sentence through the person's audio output |

An app ignores a `kind` or an event it does not know.

## Stopping (FR-014)

`request.stop` ends a request at any time; its `end` event with the reason `stopped` follows.
The service stops computing for it **within one step of the engine** (`max_step_ms`, which the
engine states; about 100 to 200 ms for a real engine, 20 ms for the stub, whose tests hold
the whole stop, request to `end`, to under 200 ms). What the engine makes meanwhile is not
delivered. A request whose connection closes is stopped the same way, as are its app's
conversations.

## Sharing the model (FR-018 to FR-021)

One engine process, one copy of the model, for every client.

- **Priority (FR-019).** A request the person is waiting for (the app is in front) goes before
  background work. The service decides **step by step** (`docs/engine.md`, Steps) which
  request the engine works on next, so background work pauses while foreground work runs and
  continues afterwards. Within one priority the apps take turns, and one app's requests take
  turns among themselves, so no app starves another. A request that arrives during a long
  background answer is served first.
- **A client that stops reading** does not hold the engine back for the others: its request
  waits (up to 64 lines) until it reads again.
- **Limits.** Per app: 8 requests and 8 conversations at a time (`busy`); configuration
  `max_requests_per_app`, `max_conversations_per_app`.
- **Responsiveness (FR-020).** The service itself costs next to nothing while it computes:
  one thread decides, a few others wait on sockets, and the model's work is the engine's. The engine's own scheduling (a low priority, the processor
  cores it uses) is the engine's and its package's business.

## Memory (FR-021, FR-022, FR-025)

- The engine is started on the first request and loads the model then; requests that arrive
  while it loads wait and are told (`state: loading`).
- **The memory rule.** Before the model is loaded, the service reads `MemAvailable`
  (`/proc/meminfo`) and the model manifest's `memory_bytes` (`model_manifest`). It loads only
  when `MemAvailable >= memory_bytes + memory_margin` (configuration `memory_margin_mb`,
  default 512). Otherwise the request is answered `not-enough-memory`, the engine is not
  started and the model is not loaded. A model that is already loaded is never refused for the
  memory it holds itself.
- **No model installed** (no readable manifest, or the engine says so): `no-model`.
- **Release.** The model's memory is returned by ending the engine process (it leaves when its
  input closes): after `idle_seconds` (default 300) without use, and **at once** when
  nothing is being computed and `MemAvailable` drops below `low_memory_mb` (default 256) or the
  memory pressure (`some avg10`) rises above `low_memory_psi` (default 10 %). Asking
  `status` or the settings does not count as use. Open conversations go with the engine and
  are reported dropped.
- **Idle service (FR-025).** With nothing asked the service costs no processor time and no
  memory for the model, and does not keep the device awake (it waits on its sockets and one
  timer). It leaves by itself `service_idle_seconds` (default 60) after its last client
  and its engine are gone.
- A hung or crashed engine ends every request with `unavailable`; the next request starts a
  new one.

## Starting the service

The session bus starts the service on demand: it owns `org.glassine.Assistant1` (a start and
liveness handle only; nothing is said over the bus) from the activation file
`/usr/share/dbus-1/services/org.glassine.Assistant1.service` (`data/` in this repository).
The client library connects to the socket, and when nobody answers there it asks the bus to
start the service (`StartServiceByName`, through `dbus-send`) and waits up to 10 seconds. With no
session bus the service can be started by hand (`glassine-assistant-service`, `--no-bus`).
Only one service answers on a socket: a second one finds it taken and leaves.

The socket's directory is `0700`, the socket `0600`.

## Usage list and privacy (FR-005, FR-007)

The service keeps nothing of what apps send or receive once a request or conversation ends.
The one exception is the usage list, `$XDG_STATE_HOME/glassine/assistant-usage.json`: per
request, which app, when (`started`), which capability, and for how long the engine computed
(`compute_ms`). It keeps the last 1000 entries. A private request leaves no entry. Settings
reads it with `usage.list` and clears it with `usage.clear` (all, or one `app`).

## Tools

An `answer` (alone or as a turn) may use tools that other parts of the system offer: the calendar,
the settings (spec 003; how a part offers them: `docs/tools.md`). The app names the **providers**
in `tools`, by the ids of `tools.list`; without it the request has none. They count for this one
request, so an app can switch them from turn to turn. The app needs the permission `tools`
besides `use`; the person gives it in Settings, and the system's own Assistant has it.

The model decides whether to call one. The service checks the call, runs the provider's program and
gives the model the result; the app sees it in `tool` events with the same `call`:

| `state` | Meaning |
|---|---|
| `running` | the provider is at work |
| `ask` | the tool changes something: show `summary` to the person and answer with `tool.answer` |
| `done` | it was done (`summary` for a change) |
| `failed` | it did not work or did not fit; nothing was changed; `summary` says why |
| `refused` | the person said no, or didn't answer within 10 minutes |

`summary` is the provider's own text, not the model's, and what is then done is what it says.
**An app shows it as it is and answers only by what the person did.** It also shows `done`, `failed`
and `refused`: what a small model then writes about it is sometimes wrong. A request makes at most 4
calls, and none after one that failed or was refused; then the model answers in words. Its text can come before, between and after the calls.
`request.stop` ends a call too; a change that is already being made may still be made. `speak: true`
together with tools is `unsupported`: use `speak` on the finished answer. A request in the
background can use tools too, but nobody may be there to answer an `ask`.

## Errors

An error response is `{"id": ..., "error": {"code", "message", "permission", "state"}}`;
`permission` and `state` appear with a missing permission. The same object is in the `error`
event of a request that failed after it had started. `message` is plain words for a person to
read; programs go by `code`. The engine's own messages are never passed on (they could name
the model).

| `code` | Meaning |
|---|---|
| `bad-request` | the line or the parameters are not valid; `message` says which |
| `unknown-method` | no such method |
| `unknown-caller` | the system can't tell which app this is (no Flatpak record, no app group) |
| `permission-needed` | the person has not been asked (`use`) or has not turned it on (`background`) |
| `not-allowed` | the person said no, or the caller may not do this (a sandboxed app calling the person's tools) |
| `not-yours` | no request, conversation or id of the caller with that id |
| `not-enough-memory` | the model can't be loaded now (the memory rule); nothing was started |
| `no-model` | no usable model is installed |
| `unsupported` | the installed model doesn't offer this capability, input or output |
| `too-large` | the request line is larger than `max_request_bytes` |
| `busy` | too many requests or conversations of the app, or a conversation turn still running |
| `unavailable` | the engine could not be started, stopped or hung |
| `failed` | the engine failed |

## Configuration

`$XDG_CONFIG_HOME/glassine/assistant-service.json`, else `/etc/glassine/assistant/service.json`
(or `--config FILE`): one JSON object, every key optional, an unknown key is an error.

| Key | Default | |
|---|---|---|
| `engine_command` | `["/usr/libexec/glassine-assistant/engine"]` | the engine: program and arguments |
| `model_manifest` | `$XDG_DATA_HOME/glassine/assistant/model.json`, else the system's `/usr/share/glassine/assistant/model.json` when only that exists | read for `memory_bytes` and whether a model is installed; its directory is where an installed model goes; the real engine reads the rest (docs/engine.md, "The manifest fields") and gets the same path in `GLASSINE_ASSISTANT_MODEL_MANIFEST` (an `--manifest` in `engine_command` wins) |
| `catalog_files`, `catalog_dirs` | `["/usr/share/glassine/assistant/models.json"]`, `["/etc/glassine/assistant/models.d", "$XDG_DATA_HOME/glassine/assistant/models.d"]` | the model catalog (docs/model-install.md); later entries replace earlier ones of the same id |
| `catalog_arch`, `cpu_sysfs` | the running architecture, `/sys/devices/system/cpu` | the architecture the catalog is read for; where the cores are counted (tests give their own) |
| `memory_margin_mb` | 512 | kept free beyond the model's need |
| `idle_seconds` | 300 | the engine leaves after this long without use |
| `service_idle_seconds` | 60 | the service leaves after this long without clients and engine |
| `ask_command` | none | program and arguments, with the app id and `use` appended |
| `system_apps_file` | `/usr/share/glassine/assistant/system-apps` | |
| `permissions_file`, `usage_file` | under `$XDG_CONFIG_HOME` / `$XDG_STATE_HOME` | |
| `low_memory_mb`, `low_memory_psi` | 256, 10 | release an idle engine below / above |
| `max_request_bytes` | 33554432 | the engine may state less |
| `max_result_chars` | 1048576 | the longest text result of any request |
| `max_requests_per_app`, `max_conversations_per_app` | 8, 8 | |
| `step_grace_seconds` | 2 | allowed beyond the engine's `max_step_ms` |
| `load_timeout_seconds` | 120 | for `hello` and `load` of the engine |
| `meminfo`, `psi` | the `/proc` files | where memory is read (tests give their own) |
| `poll_seconds` | 1 | memory check while the engine idles |

A client library call for each model method is in `crates/client` (`model_state`, `model_install`, ...), and
`glassine-assistant model` is the command line for them.

The service never reads a fake `/proc`: the keys that would let a caller be taken for another
process (`proc_root`, `test_sockets`) exist only in a build with the `test-hooks` feature, which
the tests use and no installed build has.

## Not in this version

- **Sleep (FR-026).** The service does not yet pause requests across the device's sleep: a
  request that spans one ends with `unavailable` when the engine does not survive it. Waiting for
  the system's sleep notification belongs with the engine's real implementation.
- **Speed and memory per device** are device configuration (the model manifest and the engine),
  not part of this interface.
