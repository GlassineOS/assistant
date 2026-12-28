# Tools (contract version 1)

<!-- SPDX-License-Identifier: GPL-2.0-or-later -->

How a part of the system offers tools to the assistant (spec 003), for who writes a provider. How an
app uses them is in `docs/service.md`, Tools.

A provider is two files of a package: a **declaration** and a **program**. The program runs once per
call and ends; nothing is resident.

## The declaration

`/usr/share/glassine/tools/<id>.json`, where `<id>` is a reverse-DNS name:

```json
{
  "version": 1,
  "id": "org.glassine.Calendar",
  "name": "Calendar",
  "description": "Shows your events and adds new ones",
  "command": ["/usr/libexec/glassine-pim/tools"],
  "tools": [
    {
      "name": "add_event",
      "title": "Add an event",
      "description": "Add an event to the calendar.",
      "changes": true,
      "parameters": {
        "type": "object",
        "properties": {
          "title": {"type": "string", "description": "what it is"},
          "when": {"type": "string", "description": "the day and time, in the user's own words"}
        },
        "required": ["title", "when"]
      }
    }
  ]
}
```

- `id` is the file's name. `name` and `description` are for the person (the app's switches), `title`
  too (what the app shows of a call). Each of the three may have translations beside it, as desktop files
  do: `"name[de]": "Kalender"`. The service gives the app the one in the device's language.
- A tool's `name` is `[a-z][a-z0-9_]*`, at most 48 characters, and its `description` and the
  arguments' are for the model: short and plain. Everything in them is read at the start of every
  conversation that uses the provider, which takes seconds on a small device.
- `changes`: `true` for anything that is different afterwards. It decides whether the person is asked.
- `parameters` is a JSON Schema object of this subset: `properties` of `type` `string` (with `enum`),
  `integer` (with `minimum`, `maximum`), `number` (the same) or `boolean`, and `required`. A declaration
  with anything else is ignored as a whole.
- Prefer several tools without arguments (`wifi_on`, `wifi_off`) to one with a value to fill in: small
  models mix values up. Leave out optional arguments: they get invented.

## The program

It is started with the declaration's `command`, gets **one JSON object on stdin**, writes **one JSON
object on stdout** and exits 0. It has 15 seconds and 64 KiB. stderr goes nowhere. It runs as the
person, in their session (the session bus is in its environment).

```json
{"version": 1, "op": "prepare", "tool": "add_event", "arguments": {"title": "Dentist", "when": "tomorrow at 10:30"}, "said": "Trag morgen um halb zehn den Zahnarzt ein"}
```

- `arguments` match the declaration. `said` is what the person wrote or said last, `""` when there is
  nothing; where it is clearer than the arguments (times), use it.
- `op` is `prepare` or `run`.

**`prepare`** comes first for a tool that `changes` something. It works out what would happen and changes
nothing:

```json
{"ok": true, "summary": "Add “Zahnarzt” on Mon 28 Dec 2026, 09:30–10:30", "arguments": {"title": "Zahnarzt", "when": "2026-12-28T09:30"}}
```

`summary` is what the person is asked, one line, with everything that matters worked out, in the device's
language (`LANG` of the environment). `arguments` are
what `run` will be given (they need not match the declaration; leave them out to keep the call's).

**`run`** does it, for a tool that changes something only after the person allowed it:

```json
{"ok": true, "result": "Added “Zahnarzt” on Mon 28 Dec 2026, 09:30–10:30."}
```

`result` is for the model: plain text, short, at most 4000 characters (more is cut).

Either can fail: `{"ok": false, "error": "I can't tell which day “soon” is."}`. The error goes to the model,
which tells the person or asks. Anything else (no JSON, another exit status, too late, too long) is a
failure without words.
