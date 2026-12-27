# Feature Specification: The assistant app

**Feature Branch**: `002-assistant-app`
**Status**: Accepted 2026-12-19
**Input**: An app where the person talks with the assistant: asking by typing, writing with
the pen or speaking, showing it an image, and getting the answer written and, if they want,
spoken; with conversations kept on the device under the person's control. Built only on the
public assistant service interface (spec 001).

## Context

The assistant service (spec 001) offers the model to the whole system. The person also needs a
place to talk with it directly: to ask a question, to continue a conversation, to show it a page
or a photo. This app is that place.

The app has no private way into the service. It uses the public interface exactly as a
third-party app would, so what it can do, any app can, and every gap the app finds is a gap in
the interface.

On an e-ink screen every redraw costs. The app shows answers as they are produced, redrawing
only what changed, and leaves pacing the screen's updates to the display.

## User scenarios

### Scenario 1 – A typed question (Priority: P1)

**Given** the app is open, **When** the person types a question and sends it, **Then** the
answer appears below it within seconds, grows in readable steps (whole words, then whole lines)
without the screen flashing, and the person can stop it at any point.

### Scenario 2 – A handwritten question (Priority: P1)

**Given** the app is open, **When** the person writes the question with the pen in the input
area, **Then** it is read as text, shown for checking, and sent when they confirm, as with any
handwriting field of the system.

### Scenario 3 – A spoken question with a spoken answer (Priority: P1)

**Given** the app is open, **When** the person holds the microphone button and asks in English,
**Then** their words appear as they speak, the question is sent when they let go, the answer is
written and read aloud in English, and tapping Stop silences it at once.

### Scenario 4 – Showing an image (Priority: P2)

**Given** a photo, a screenshot or a page of a document the person picks through the system's
file and screenshot dialogs, **When** they ask about it, **Then** the answer refers to what the
image shows, and the image is shown small beside the question.

### Scenario 5 – Continuing and finding conversations (Priority: P2)

**Given** earlier conversations, **When** the person opens one from the list, **Then** they can
continue it where it ended; **When** they delete one, or all, **Then** nothing of it is left on
the device.

### Scenario 6 – The assistant can't start (Priority: P1)

**Given** too little free memory, **When** the person asks something, **Then** the app says in
plain words that the assistant needs more free memory, names what would free it (closing other
apps), and keeps the question so the person can send it again with one tap.

### Scenario 7 – The first start has no model (Priority: P1)

**Given** no model is installed, **When** the person opens the app, **Then** instead of the
conversation it shows one clear screen: the name of the model on offer, how much it downloads
and takes on the device, where it comes from, a short statement of its licence with the link
to the full text, and a Download button that also means "I have read the licence". **When**
they tap it, **Then** the screen shows a progress bar and the bytes done, updated about once a
second, and a Stop button; **When** the download ends, **Then** the normal conversation
screen replaces it with no restart. **Given** the download failed (no connection, no space,
a file that did not match), **Then** the screen says why in plain words and offers Try again;
a stopped or interrupted download continues from where it was.

## Requirements

- **FR-001**: The app uses only the public assistant service interface (spec 001) for anything
  the model does. It is a native app of the system, started like the other system apps; it uses
  nothing of the service that a sandboxed app with only the documented permission could not.
- **FR-002**: Input: typing (with the system keyboard), writing with the pen (the system's
  handwriting for apps), and speaking (push to talk, with the words shown while speaking). The
  three can be mixed in one question.
- **FR-003**: Images: the person can add photos, screenshots and document pages through the
  system's dialogs. The app never reads the screen or files by itself.
- **FR-004**: Answers are shown as they are produced, growing by whole words, with only the
  changed lines redrawn and no full-screen refresh asked for during an answer. How often the
  screen shows the changes is the display's concern, not the app's.
- **FR-005**: Answers can be read aloud: on request per answer, or every answer as it is
  given (a setting, off by default). Reading aloud follows the language of the answer.
- **FR-006**: Every running answer, transcription and reading aloud can be stopped with one tap,
  and stops at once.
- **FR-007**: Conversations are kept on the device by the app, in the person's own data, only if
  the person keeps history on (on by default). The person can delete one conversation or all of
  them; deleted means gone. Private conversations (a toggle per conversation) are never kept.
- **FR-008**: Continuing a kept conversation works after the app, the service or the device
  restarted.
- **FR-009**: The app speaks the person's language: its own text follows the system language, and
  the assistant answers in the language the person used unless they ask for another.
- **FR-010**: Every refusal of the service (permission refused, not enough memory, loading, stopped) is
  shown in plain words with what the person can do, never as an empty answer.
- **FR-011**: The person can copy an answer, share it to another app through the system's share
  dialog, or insert it where they came from when the app was opened from another app.
- **FR-012**: No accounts, no telemetry. The app itself uses no network: when no model is
  installed it asks the service to install the one on offer, and the service fetches it (spec 001,
  FR-027 to FR-034) after the person has seen name, size, source and licence and confirmed.
- **FR-013**: The installation screen (Scenario 7) follows the app's style, is still while
  nothing changes (no animation, progress redrawn at most once a second, only the changed
  part), shows the state the service reports (no model, downloading, checking, installing,
  failed) and survives the app being closed and reopened during the download, which goes on in the
  service.

## Key entities

- **Conversation**: questions and answers, with their images, kept by the app (FR-007).
- **Question**: typed, written or spoken text, optionally with images.
- **Answer**: text produced by the service, optionally spoken.

## Contracts

| Contract | Owned / consumed | Version | Spec location |
|---|---|---|---|
| Assistant service interface | consumed | 1 | spec 001 |
| Handwriting for apps (pen interface) | consumed | 1 | GlassineOS/handwriting spec 004 |
| File, screenshot and share dialogs | consumed (the system's portals) | — | — |

## Device scope and risk

Device-neutral. No device risk. User data: the conversations the app keeps, deleted on request
(FR-007).

## Acceptance

Host level:

- a sandboxed test app with only the documented permission performs every request the app makes
  (typed, written and spoken questions, images, conversations, reading aloud, stopping);
- a typed, a handwritten (stand-in pen) and a spoken (recorded audio) question each get an
  answer through the public interface only;
- with history off, or in a private conversation, nothing is written to the person's data;
- a deleted conversation leaves nothing on disk;
- every service refusal maps to its plain-words message;
- stopping an answer stops it at the service;
- with no model installed the app shows the model offer, with the service reporting an offer;
  confirming starts the installation through the public interface, the progress follows the
  service's report, a failure shows its reason with Try again, and after the model is
  installed the conversation screen appears without restarting the app.

Product level: in the images acceptance suite, the person asks a spoken question, gets a written
and spoken answer, and stops the speech; the screen shows no full-screen flash during the
answer.

## Out of scope

- The assistant acting on other apps or the system (added by spec 003, with the person's yes).
- Syncing conversations between devices.
- Choosing between models, updating or removing the model from the app (the first-start offer
  of the one model the service suggests is in scope).

## Success criteria

- **SC-001**: A spoken question gets its first written words within 6 s of the person letting
  go, with the model loaded, on the slowest supported device.
- **SC-002**: During an answer the screen shows no full-screen refresh, and redraws touch only
  the lines that changed, measured by the display's update log.
- **SC-004**: The model offer is understandable without reading anything else: name, sizes,
  source and licence are on the one screen, and one tap starts the download.
- **SC-003**: The app itself, without the model, uses less memory than any other app the system
  ships with a text view.
