# Feature Specification: Tools

**Feature Branch**: `003-tools`
**Status**: Draft 2026-12-27
**Input**: Infrastructure with which any app can let the assistant do things with the system: parts
of the system offer tools (first the calendar and the settings), the assistant service offers them
to the model and carries out what it asks for, and in the assistant app the person switches each
provider on or off for a conversation.

## Context

The model can only write. What it could do for the person (look into the calendar, turn the Wi-Fi
off) lives in other parts of the system. This feature is the plumbing between them; what the tools
of a part of the system do belongs to that part.

A small model picks the right tool most of the time, not always: it mixes up on and off, invents
details and turns times into other times. So the model never changes anything by itself, and what
the person confirms is written by the provider, not by the model.

## User scenarios

### Scenario 1 – Asking the calendar (Priority: P1)

**Given** a conversation with the calendar switched on, **When** the person asks what is on
tomorrow, **Then** the app shows that the calendar was asked, and the answer uses its entries.

### Scenario 2 – A change is confirmed (Priority: P1)

**Given** the calendar is switched on, **When** the person asks for a dentist appointment tomorrow at
half past nine, **Then** the app shows what would be entered, with the date and time worked out by
the calendar, and nothing is entered until the person allows it. **When** they decline, **Then**
nothing is changed and the assistant says so.

### Scenario 3 – Switching a provider off (Priority: P1)

**Given** a conversation with two providers on, **When** the person switches one off, **Then** from the
next question on the model isn't offered its tools, other conversations keep their own choice, and the
choice is there again when the conversation is reopened.

### Scenario 4 – Another app (Priority: P2)

**Given** an app the person has allowed to use tools, **When** it asks the service with the calendar's
tools named, **Then** it gets the answer without the assistant app being open. **When** the person has
not allowed it, **Then** the request is refused and nothing runs.

### Scenario 5 – A tool fails (Priority: P2)

**Given** a tool that fails, hangs or answers nonsense, **When** the model calls it, **Then** the
request ends within a bounded time with an answer or a plain error, and the service goes on working.

## Requirements

- **FR-001**: A part of the system offers tools by installing a declaration: who it is, and for each
  tool its name, what it does, its arguments, and whether it changes anything. Nothing of the
  provider runs until one of its tools is used.
- **FR-002**: Only declarations installed with the system count. An app can't add one at run time.
- **FR-003**: Any app can ask which providers there are, and names the providers a request may use. With
  none named the model is offered no tools and behaves as before.
- **FR-004**: Using tools is a permission of its own, off for every app until the person allows it; the
  assistant app has it.
- **FR-005**: A call is checked against the declaration before anything runs: a tool that was not offered,
  a missing or unknown argument, a wrong type or value is never passed on.
- **FR-006**: A tool that changes something runs only after the person allowed this one call. What they
  are asked is the provider's own words for the checked call. No answer counts as no.
- **FR-007**: A provider gets the person's own words with the call, so times and amounts are read from
  them and not from the model's version.
- **FR-008**: Calls of one request are limited in number, and each in time and size of its result.
- **FR-009**: The app that asked is told about each call: which tool, what for, and how it ended.
- **FR-010**: What a tool returns is information for the model. It can't switch on tools, raise a
  permission or stand in for the person's confirmation.
- **FR-011**: Nothing a tool was given or returned is kept or logged by the service.
- **FR-012**: In the assistant app each provider has its own switch, per conversation, kept with the
  conversation. A new conversation starts with the choice made last; the first with none.
- **FR-013**: The calendar offers: showing the entries of a day or period, and adding an event.
- **FR-014**: The settings offer: the screen light, the size of text, the Wi-Fi, and how the device is
  doing (battery, light, Wi-Fi).
- **FR-015**: What the person reads of a tool (its provider's name and purpose, what is done, what is
  asked) is in the device's language where the provider has it, else English. What the model is told
  stays English.

## Success criteria

- **SC-001**: With no provider switched on, requests take as long and answer the same as before.
- **SC-002**: No change to the calendar or a setting happens in any test without an allowed confirmation.
- **SC-003**: A provider that never answers delays its request by at most 20 seconds.

## Out of scope

- Moving or deleting events, accounts, permissions, updates, bulk changes.
- Tools of sandboxed apps, and tools over the network.
- Uses of this in the planner or other apps.
