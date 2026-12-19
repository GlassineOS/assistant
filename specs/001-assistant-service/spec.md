# Feature Specification: The assistant service

**Feature Branch**: `001-assistant-service`
**Status**: Draft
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
leaves it.

## User scenarios

### Scenario 1 – The keyboard takes dictation (Priority: P1)

**Given** the on-screen keyboard in a text field, **When** the person holds the microphone key
and speaks a sentence in German, **Then** the words appear in the field after they let go, in
German, and the keyboard never loads a model or starts a program itself. [NEEDS CLARIFICATION:
should words already appear while the person speaks? Not shown to be possible on the slowest
supported device yet.]

### Scenario 2 – Any text field offers summary, translation and correction (Priority: P1)

**Given** a selected paragraph in any app, **When** the person picks Summarize, Translate or
Fix spelling from the selection menu, **Then** the result appears beside the selection as it
is written, the person can stop it at any point, and accepting it replaces the selection.

### Scenario 3 – Reading aloud (Priority: P2)

**Given** an article in a reader app, **When** the person picks Read aloud, **Then** speech
starts within a few seconds, continues sentence by sentence while the rest is prepared, and
stops at once when the person taps Stop. [NEEDS CLARIFICATION: on the slowest supported device
speech is prepared several times slower than it plays, so it pauses between sentences; is that
acceptable, or does reading aloud need a faster voice than the model's own?]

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

### Scenario 7 – The person stays in control (Priority: P1)

**Given** an app the person doesn't want to use the assistant, **When** they turn it off for
that app in Settings, **Then** every request of that app is refused with a distinct answer,
and Settings shows which apps used the assistant recently and for what kind of work.

## Requirements

### Identity, access and privacy

- **FR-001**: An app is identified by the operating system: the calling process's user and,
  for a sandboxed app, its sandbox application id. A name an app gives itself is a label only
  and never decides access. The service answers only callers in the person's own session.
- **FR-002**: Sandboxed apps can use the interface with one documented sandbox permission and
  no other hole.
- **FR-003**: Every app may use the service until the person turns it off for that app. The
  person can turn any app off and on again in Settings; a request from an app turned off is
  refused with a distinct answer, never an empty or made-up result. [NEEDS CLARIFICATION: allowed
  until turned off, or asked once per app as handwriting does? One request takes most of the
  memory and processor, so the default decides what an unknown app can cost the person.]
- **FR-004**: The service keeps no record of what apps sent or received once a request or
  conversation (FR-016) ends, beyond a usage list per app (which app, when, which capability,
  how long it computed) that the person sees in Settings and can clear.
- **FR-005**: The service never uses the network. Models, voices and everything it needs are
  on the device.
- **FR-006**: An app can mark a request private; nothing of a private request is kept, not even
  in the usage list.
- **FR-007**: One app can never see, continue, cancel or learn about another app's requests or
  conversations.

### The interface

- **FR-008**: The interface is a local request and reply interface with notifications, in a
  widely supported text data format with a published schema. Binary data (audio, images) is
  carried in a documented way that needs no second channel.
- **FR-009**: It is versioned. An app learns before use what the running system offers: the
  capabilities (FR-011), the input and output kinds, the languages, the voices and the largest
  request it takes. An older app keeps working on a newer system.
- **FR-010**: It is documented for app developers outside the project, with the schema,
  examples for every capability and at least one client library. The interface describes
  capabilities, not a model: no part of it names the model or engine behind it, and another
  model or engine can stand in.

### Capabilities

- **FR-011**: The service offers these capabilities:
  - **answer**: a reply to a prompt that may combine text, images and recorded speech, as
    text, optionally also spoken;
  - **transform**: a named transformation of a text the app supplies, with the result in the
    same language unless one is asked for: summarize, shorten, bullet list, fix spelling and
    grammar, rewrite in a given tone, translate into a given language, and a free instruction;
  - **transcribe**: speech to text, in the language spoken or one the app names, from recorded
    audio or from audio streamed while the person speaks [NEEDS CLARIFICATION: with partial text
    while it streams?];
  - **speak**: text to speech in a chosen language and voice, returned as audio or played
    through the person's audio output, sentence by sentence as it is prepared;
  - **describe**: an image to text: a description, the text written in it, or an answer to a
    question about it.
- **FR-012**: Results that take more than a moment are delivered as they are produced: text in
  pieces, partial transcriptions, audio sentence by sentence. Each piece says what it is and
  where it belongs; the last says the result is complete and why it ended (finished, length
  limit, stopped, refused).
- **FR-013**: An app can stop any of its requests at any time; the service stops computing for
  it at once. A request whose app goes away is stopped.
- **FR-014**: An app can bound a request: the longest result, the languages it accepts, and for
  answers an instruction about tone and form. The service never exceeds the bound.
- **FR-015**: Languages: every language the model supports is offered; none is removed to save
  space or time. The capabilities list (FR-009) names them and how well each is served.
- **FR-016**: Conversations: an app can open a conversation, send turns to it and close it. The
  service keeps what it needs to answer the next turn without reading the earlier turns again,
  for as long as the conversation is open and memory allows. A conversation the service had to
  drop is reported to its app, which can send the earlier turns again. Kept history beyond an
  open conversation is the app's, never the service's.

### Sharing the model

- **FR-017**: One service holds one copy of the model for all apps.
- **FR-018**: Requests are served by priority: a request the person is waiting for in the
  foreground (dictation, a question just asked, reading aloud) goes before work an app does in
  the background. Background work pauses while foreground work runs and continues afterwards.
  Within one priority, requests are served in turn so no app starves another.
- **FR-019**: While the service computes, the device stays responsive: the pen, the screen, the
  keyboard and the app in front keep their speed.
- **FR-020**: The model is loaded on the first request and released after a while unused, and
  at once when the system is short of memory and nothing is being computed. Requests that arrive
  while it loads wait and are told it is loading.
- **FR-021**: The service loads the model only when the system can hold it without pushing other
  programs out of memory. Otherwise it answers with a distinct "not enough memory" (Scenario 6).
- **FR-022**: Ways of making answers faster never let through anything the model itself would
  not have produced: guessed words are kept only when the model confirms them. [NEEDS
  CLARIFICATION: identical text, or identical up to the small differences any change in the order
  of computation causes? Batched and single-step computing already differ slightly in their last
  digits, which can change a word late in a long answer.]

### Power

- **FR-023**: The model ships with the system or the person installs one themselves, as with
  handwriting models (GlassineOS/handwriting spec 006). [NEEDS CLARIFICATION: does the base
  model's licence allow shipping a modified version of it with the system?]

- **FR-024**: When nothing is asked, the service costs no processor time and no memory for the
  model; it does not keep the device awake.
- **FR-025**: When the device goes to sleep, running requests pause and continue after it wakes,
  or end with a reason the app can tell apart.

## Key entities

- **App identity**: the system's id of the calling app (FR-001).
- **Capability**: answer, transform, transcribe, speak or describe, with its input and output
  kinds and languages (FR-011).
- **Request**: one use of a capability by one app, with its bounds, priority and privacy mark.
- **Result piece**: part of a result delivered as it is produced (FR-012).
- **Conversation**: an app's sequence of turns the service keeps ready while it is open (FR-016).
- **App setting**: whether the person allows an app to use the service (FR-003).
- **Usage entry**: which app used which capability, when and for how long (FR-004).

## Contracts

| Contract | Owned / consumed | Version | Spec location |
|---|---|---|---|
| Assistant service interface (capabilities, requests, result pieces, conversations, app settings) | owned | new, version 1 | this spec; its schema and documentation in this repository |
| Client library | owned | follows the interface version | this repository |
| Sandbox app identity and permissions | consumed (the sandbox's app id) | — | — |
| App settings and usage page | consumed by the shell's settings app | — | shell specs |
| Dictation key and selection actions | consumers: the keyboard and the shell | — | their own specs |
| Audio output and input | consumed (the person's audio session) | — | — |

## Device scope and risk

Device-neutral; the model, its memory need and its speed per device are device configuration.
No device risk: the service flashes and partitions nothing and touches no user data beyond the
usage list it owns.

## Acceptance

Host level:

- a sandboxed test app with only the documented permission gets an answer, a transcription, a
  spoken sentence and a description through the client library;
- an app claiming another app's name can't see, continue or stop that app's requests;
- an app turned off gets the distinct refusal for every capability;
- a foreground request arriving during a long background answer starts first, and the background
  answer then completes;
- stopping a request stops its computing within a short, stated time;
- with every speed-up on and off, the same requests give the same results within the tolerance
  FR-022 settles;
- with too little free memory the first request gets "not enough memory" and the model is not
  loaded;
- after the idle time the model's memory is returned;
- a private request leaves no usage entry;
- the schema validates every example in the documentation.

Product level: in the images acceptance suite, the person dictates a sentence with the keyboard
while the assistant app answers a question; the dictation appears first and the answer
completes.

## Out of scope

- Network access, remote models, accounts.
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
  gets its first words within [NEEDS CLARIFICATION: target], and ten seconds of dictation show
  their text within [NEEDS CLARIFICATION: target] of the person stopping.
- **SC-004**: From not loaded, the first result of a request starts within [NEEDS CLARIFICATION:
  target] on the slowest supported device when memory allows.
- **SC-007**: A question about one image is answered within [NEEDS CLARIFICATION: target] on the
  slowest supported device.
- **SC-005**: While the service computes in the background, pen ink appears as fast as with the
  service idle, judged by feel on the device.
- **SC-006**: Idle, the service adds no measurable power draw.
