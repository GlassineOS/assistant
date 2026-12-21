# Feature Specification: The assistant service

**Feature Branch**: `001-assistant-service`
**Status**: Accepted 2026-12-19
**Input**: One local service that holds a multimodal language model for the whole system and
offers it to the operating system and to any app, including sandboxed third-party apps,
through one public, versioned interface: answering, transforming text, transcribing speech,
speaking text and understanding images. Each app is identified by the system rather than by
its own claim. The assistant app (spec 002) is a client of this interface like any other.

## Context

A model that reads and writes text, listens and speaks and looks at images fits on the
device, but only once: it needs more memory than any other program, it needs most of the
processor while it works, and loading it takes seconds. If each app that wants it carried
its own copy, two apps would not fit, and every app would pay the loading time again.

Much of what the model can do is useful to the system itself rather than to one app: the
keyboard can take dictation, any text field can be summarized, translated or corrected,
any text can be read aloud, a photo or a page can be described. These services belong to the
operating system in the way handwriting does (GlassineOS/handwriting spec 004): one service
holds the model for everyone, apps reach it through a public interface, and the person
decides what each app may do.

The assistant app is the first and most visible client. It uses only the public interface,
so everything it can do, another app can do too, and the interface is proven by its own
first user.

Everything runs on the device. Nothing the person says, writes or shows to the assistant
leaves it. The one thing that comes in from outside is the model itself: it is too large and
too restrictively licensed to travel with the system, so the service fetches it once, after the
person has seen its licence and agreed (Scenario 8).

## User scenarios

### Scenario 1 – The keyboard takes dictation (Priority: P1)

**Given** the on-screen keyboard in a text field, **When** the person holds the microphone key
and speaks a sentence in German, **Then** the words appear in the field soon after they let go,
in German, and the keyboard never loads a model or starts a program itself.

### Scenario 2 – Any text field offers summary, translation and correction (Priority: P1)

**Given** a selected paragraph in any app, **When** the person picks Summarize, Translate or
Fix spelling from the selection menu, **Then** the result appears beside the selection as it
is written, the person can stop it at any point, and accepting it replaces the selection.

### Scenario 3 – Reading aloud (Priority: P2)

**Given** an article in a reader app, **When** the person picks Read aloud, **Then** speech
starts within a few seconds, continues sentence by sentence while the rest is prepared, and
stops at once when the person taps Stop, without pauses between sentences.

### Scenario 4 – A sandboxed app asks about an image (Priority: P2)

**Given** a sandboxed notes app with a photo of a whiteboard, **When** it asks what the photo
shows, **Then** it receives a description written as it is produced, using only the one
documented sandbox permission.

### Scenario 5 – Two apps at once (Priority: P1)

**Given** the assistant app answering a long question, **When** the person dictates into
another app's text field, **Then** the dictation is served first, the long answer pauses and
continues afterwards, and the model is held in memory once.

### Scenario 6 – Not enough memory (Priority: P1)

**Given** the device is short of memory because of the apps the person has open, **When** an
app asks the service for something and the model is not loaded, **Then** the app gets a
distinct answer saying the assistant can't start now for lack of memory, and the device does
not slow down from loading it anyway.

### Scenario 7 – The person decides which apps may use it (Priority: P1)

**Given** a third-party app asks for the assistant for the first time, **When** the request
arrives, **Then** the person is asked once, in plain words, and can allow or refuse; the answer
is remembered for that app, shown in Settings and can be changed there. Settings also shows which
apps used the assistant recently and for what kind of work.

**Given** an app asks for work while it is not in front, **When** the person has not allowed it
background use, **Then** the request is refused with a distinct answer.

### Scenario 8 – The first start has no model (Priority: P1)

**Given** a system on which no model is installed, **When** the person opens the assistant
app, **Then** it shows the model on offer with its size, source and licence, and a Download
button; **When** they confirm, **Then** the model is fetched, checked and installed while
they watch the progress, the assistant is usable at once afterwards, and no model files
were part of the system, its packages or its images.

**Given** the connection drops or the device restarts during the download, **When** the person
starts it again, **Then** it continues where it stopped rather than from the beginning; **Given**
the downloaded file does not match what the catalog promises, **Then** nothing of it is installed and
the person is told.

## Requirements

### Identity, access and privacy

- **FR-001**: An app is identified by the operating system: the calling process's user and,
  for a sandboxed app, its sandbox application id. A name an app gives itself is a label only
  and never decides access. The service answers only callers in the person's own session.
- **FR-002**: Sandboxed apps can use the interface with one documented sandbox permission and
  no other hole.
- **FR-003**: Per app, the person decides two things: **use** (the app may make requests while
  it is in front) and **background** (it may also make requests while it is not). Parts of the
  system itself (the keyboard, the system's selection actions, the assistant app) have use
  without being asked; every other app is asked for use on its first request (Scenario 7).
  Background is never on unless the person turns it on for that app in Settings. Both can be
  changed in Settings at any time.
- **FR-004**: A request the calling app lacks a permission for is answered with a distinct
  answer saying which permission is missing and whether the person was never asked or refused,
  never with an empty or made-up result.
- **FR-005**: The service keeps no record of what apps sent or received once a request or
  conversation (FR-017) ends, beyond a usage list per app (which app, when, which capability,
  how long it computed) that the person sees in Settings and can clear.
- **FR-006**: The service never uses the network for the person's requests: what an app or
  the person sends, receives, says, writes or shows never leaves the device. Its only network
  use is fetching a model the person confirmed (FR-027), which sends nothing of the person's
  but the address of the file asked for. No telemetry, no accounts.
- **FR-007**: An app can mark a request private; nothing of a private request is kept, not even
  in the usage list.
- **FR-008**: One app can never see, continue, cancel or learn about another app's requests or
  conversations.

### The interface

- **FR-009**: The interface is a local request and reply interface with notifications, in a
  widely supported text data format with a published schema. Binary data (audio, images) is
  carried in a documented way that needs no second channel.
- **FR-010**: It is versioned. An app learns before use what the running system offers: the
  capabilities (FR-012), the input and output kinds, the languages, the voices and the largest
  request it takes. An older app keeps working on a newer system.
- **FR-011**: It is documented for app developers outside the project, with the schema,
  examples for every capability and at least one client library. The interface describes
  capabilities, not a model: no part of it names the model or engine behind it, and another
  model or engine can stand in.

### Capabilities

- **FR-012**: The service offers these capabilities:
  - **answer**: a reply to a prompt that may combine text, images and recorded speech, as
    text, optionally also spoken;
  - **transform**: a named transformation of a text the app supplies, with the result in the
    same language unless one is asked for: summarize, shorten, bullet list, fix spelling and
    grammar, rewrite in a given tone, translate into a given language, and a free instruction;
  - **transcribe**: speech to text, in the language spoken or one the app names, from recorded
    audio or from audio streamed while the person speaks; streamed audio is worked on while it
    arrives, so the text is ready soon after the person stops;
  - **speak**: text to speech in a chosen language and voice, returned as audio or played
    through the person's audio output, sentence by sentence as it is prepared. Voices for
    reading longer text aloud are prepared faster than they play; the capabilities list says
    which voices those are. Which engine produces a voice is never part of the interface;
  - **describe**: an image to text: a description, the text written in it, or an answer to a
    question about it.
- **FR-013**: Results that take more than a moment are delivered as they are produced: text in
  pieces, partial transcriptions, audio sentence by sentence. Each piece says what it is and
  where it belongs; the last says the result is complete and why it ended (finished, length
  limit, stopped, refused).
- **FR-014**: An app can stop any of its requests at any time; the service stops computing for
  it at once. A request whose app goes away is stopped.
- **FR-015**: An app can bound a request: the longest result, the languages it accepts, and for
  answers an instruction about tone and form. The service never exceeds the bound.
- **FR-016**: Languages: every language the model supports is offered; none is removed to save
  space or time. The capabilities list (FR-010) names them and how well each is served.
- **FR-017**: Conversations: an app can open a conversation, send turns to it and close it. The
  service keeps what it needs to answer the next turn without reading the earlier turns again,
  for as long as the conversation is open and memory allows. A conversation the service had to
  drop is reported to its app, which can send the earlier turns again. Kept history beyond an
  open conversation is the app's, never the service's.

### Sharing the model

- **FR-018**: One service holds one copy of the model for all apps.
- **FR-019**: Requests are served by priority: a request the person is waiting for in the
  foreground (dictation, a question just asked, reading aloud) goes before work an app does in
  the background. Background work pauses while foreground work runs and continues afterwards.
  Within one priority, requests are served in turn so no app starves another.
- **FR-020**: While the service computes, the device stays responsive: the pen, the screen, the
  keyboard and the app in front keep their speed.
- **FR-021**: The model is loaded on the first request and released after a while unused, and
  at once when the system is short of memory and nothing is being computed. Requests that arrive
  while it loads wait and are told it is loading.
- **FR-022**: The service loads the model only when the system can hold it without pushing other
  programs out of memory. Otherwise it answers with a distinct "not enough memory" (Scenario 6).
- **FR-023**: Ways of making answers faster never let through anything the model itself would
  not have produced: a guessed word is kept only when the model confirms it. The answer is the
  same as without them, up to the small differences any change in the order of computation
  causes (computing several words at once rounds differently from computing one), which can
  change a word late in a long answer.

### Power

- **FR-024**: The model ships with the system only when its licence allows the system to carry
  it in the form the service uses. Otherwise the service installs it on the person's
  confirmation from the model catalog (FR-027 to FR-034), or the person installs one they
  obtained themselves, as with handwriting models (GlassineOS/handwriting spec 006): it is
  checked before use, and the service says plainly when no usable model is installed.

- **FR-025**: When nothing is asked, the service costs no processor time and no memory for the
  model; it does not keep the device awake.
- **FR-026**: When the device goes to sleep, running requests pause and continue after it wakes,
  or end with a reason the app can tell apart.

### Installing the model

- **FR-027**: The service can install the model itself. A **model catalog** shipped with the
  system lists the models that can be installed: for each its name, its licence (name and a
  link to the licence text), where it comes from, the files to fetch (address, size and a
  checksum for each), the architectures of the device it suits and what is done to the files
  after fetching. The service offers the entry that suits the device it runs on. Further
  catalogs can be added in a directory of the person's or of the system, which is how another
  model is offered later; the interface (FR-028) does not change for it.
- **FR-028**: Any app can ask the service whether a model is installed and, if not, which
  model is on offer with what the person must see before agreeing: name, size on disk, size to
  download, source, licence name and link. The person's own tools (as for permissions) can
  start the installation, stop it and remove the installed model. An app that is not one of the
  person's own tools can see the state and the offer but changes nothing.
- **FR-029**: Installing starts only with the explicit statement that the person has seen and
  accepted the licence of that entry. The service records the acceptance (which model, which licence
  link, when) with the installed model and never starts a download without it.
- **FR-030**: The installation state is always one of: no model, downloading (bytes done and
  total), checking, installing, installed, failed (with a reason in plain words and a code a
  program can tell apart, such as no space, no connection, checksum mismatch). Progress is
  readable at any time; the service does not need a client to stay connected for the
  installation to go on.
- **FR-031**: A download can be stopped by the person and continues from where it stopped when
  started again, also after the service or the device restarted. Before it starts the service
  checks that the device has room for the model and says so if it has not.
- **FR-032**: A file counts only when its checksum equals the catalog's. A file that does not
  match is deleted, the installation fails with that reason and nothing of it becomes usable.
- **FR-033**: The model becomes usable all at once: either the previous state (no model, or the
  previous model) is unchanged or the new model is complete and described. An interrupted
  installation, at any point, never leaves something that looks installed but is not.
- **FR-034**: Machine-specific values of the model's description, such as the number of
  compute threads, come from the device the model is installed on, not from the catalog.
  Removing the model frees all its space and leaves the catalog and the person's other data
  alone. The model files are never part of the repository, the packages or the system images.

## Key entities

- **App identity**: the system's id of the calling app (FR-001).
- **Capability**: answer, transform, transcribe, speak or describe, with its input and output
  kinds and languages (FR-012).
- **Request**: one use of a capability by one app, with its bounds, priority and privacy mark.
- **Result piece**: part of a result delivered as it is produced (FR-013).
- **Conversation**: an app's sequence of turns the service keeps ready while it is open (FR-017).
- **Permission**: per app, use and background, each allowed, refused or never asked (FR-003).
- **Usage entry**: which app used which capability, when and for how long (FR-005).
- **Catalog entry**: a model that can be installed, with licence, files, checksums and the
  devices it suits (FR-027).
- **Installation**: the state of fetching, checking and installing one catalog entry, and its
  record of the licence acceptance (FR-029, FR-030).

## Contracts

| Contract | Owned / consumed | Version | Spec location |
|---|---|---|---|
| Assistant service interface (capabilities, requests, result pieces, conversations, permissions) | owned | new, version 1 | this spec; its schema and documentation in this repository |
| Client library | owned | follows the interface version | this repository |
| Sandbox app identity and permissions | consumed (the sandbox's app id) | — | — |
| Permissions and usage page | consumed by the shell's settings app | — | shell specs |
| Dictation key and selection actions | consumers: the keyboard and the shell | — | their own specs |
| Audio output and input | consumed (the person's audio session) | — | — |
| Model catalog (entries, files, checksums, licence) | owned | new, version 1 | this spec; format and examples in this repository |
| Model downloads (HTTPS) | consumed (the model's upstream host) | — | — |

## Device scope and risk

Device-neutral; the model, its memory need and its speed per device are device configuration.
No device risk: the service flashes and partitions nothing and touches no user data beyond the
usage list it owns.

## Acceptance

Host level:

- a sandboxed test app with only the documented permission gets an answer, a transcription, a
  spoken sentence and a description through the client library;
- an app claiming another app's name can't see, continue or stop that app's requests;
- an app the person refused, a third-party app never asked, and a background request without
  background permission each get their distinct refusal, for every capability;
- a foreground request arriving during a long background answer starts first, and the background
  answer then completes;
- stopping a request stops its computing within a short, stated time;
- with every speed-up on and off, every word of an answer is one the model confirmed, and
  short answers are identical;
- with too little free memory the first request gets "not enough memory" and the model is not
  loaded;
- after the idle time the model's memory is returned;
- a private request leaves no usage entry;
- the schema validates every example in the documentation;
- with no model installed, the state says so and names the offer for the device's architecture;
  starting without the licence statement is refused; with it, a model served by a local test
  host is fetched, checked and installed, and a request is then answered by the engine;
- a download stopped half way, or cut off, continues from the byte where it stopped; a file
  whose checksum differs installs nothing and leaves no partial file behind; a full disk is
  reported before the download starts;
- a sandboxed app can read the state and the offer but can neither start, stop nor remove;
- splitting the multimodal projector file of the catalog's model into its three parts gives
  exactly the files the engine takes (byte for byte against a reference split).

Product level: in the images acceptance suite, the person dictates a sentence with the keyboard
while the assistant app answers a question; the dictation appears first and the answer
completes.

## Out of scope

- Network access other than fetching a confirmed model (FR-006), remote models, accounts.
- Updating an installed model automatically, or choosing among several models in the app.
- The assistant acting on the system on the person's behalf (opening apps, changing settings,
  sending messages).
- Reading the screen, the camera, files or other apps' data by itself: an app passes what it
  wants read.
- Training or adapting the model on the device.

## Success criteria

- **SC-001**: A third-party developer adds summarize and dictation to an app from the
  documentation and the client library in under a day.
- **SC-002**: With three apps using the assistant at once, the model's memory is held once.
- **SC-003**: With the model loaded, on the slowest supported device, a short typed question
  gets its first words within 3 s, and ten seconds of dictation show their text within 5 s of
  the person stopping.
- **SC-004**: From not loaded, the first result of a request starts within 10 s on the slowest
  supported device when memory allows.
- **SC-007**: A question about one image is answered within 30 s on the slowest supported device.
- **SC-008**: Reading a page aloud plays without pauses between sentences on the slowest
  supported device.
- **SC-005**: While the service computes in the background, pen ink appears as fast as with the
  service idle, judged by feel on the device.
- **SC-006**: Idle, the service adds no measurable power draw.
- **SC-009**: From the first start without a model to the first answer, the person needs no tool
  but the assistant app: one confirmation, then waiting for the download.
