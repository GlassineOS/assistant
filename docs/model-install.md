# Installing the model

<!-- SPDX-License-Identifier: GPL-2.0-or-later -->

No model weights travel with the system: not in this repository, not in a package, not in an
image. The model is too large to carry and its licence asks the person to agree to it. So on the
first start without a model the assistant app offers a download, the service fetches it, checks
it and installs it (spec 001 FR-024, FR-027 to FR-034; spec 002 Scenario 7). Everything on this
page is the service's; the app only uses the public interface (`model.*`, `docs/service.md`).

```
app: Download tapped ──► model.install {accept_license: true, license_url}
service: fetch (HTTPS, resumable) ──► check sha256 ──► split the projector ──► write the manifest ──► installed
```

## What the person sees and what is recorded

Before anything is fetched the app shows the entry's **name**, the size to download and the size
on the device, the **source**, the **licence name**, a short plain summary, and a button that
opens the full text (the link points at the licence file of the pinned revision). The Download
button is the person's statement that they have seen the licence. The service refuses to start
without it (`accept_license: true`; the licence address that was shown goes along and must be the
entry's, so a changed licence is shown again). The acceptance is written next to the model, in
`<model dir>/<id>/install.json`: which model, which licence (name and link) and when.

## The catalog

A catalog is a JSON file. The service reads, in this order, a later entry replacing an earlier one
of the same id:

1. `/usr/share/glassine/assistant/models.json`, shipped with the package (`data/models.json`);
2. every `*.json` in `/etc/glassine/assistant/models.d/`;
3. every `*.json` in `$XDG_DATA_HOME/glassine/assistant/models.d/` (the person's own).

(`catalog_files` and `catalog_dirs` in the service configuration change these.) It is read again at
every `model.state`, so a file that is dropped in is there at once. A file with an entry that is not
valid is ignored whole, with the reason in the service's log.

```json
{
  "format": 1,
  "models": [{
    "id": "lfm3-omni-2b-q4",
    "name": "LFM3-Omni 2B (4-bit, Q4_0)",
    "rank": 5,
    "arch": ["aarch64", "x86_64"],
    "source":  {"name": "Hugging Face, LiquidAI/LFM3-Omni-2B-GGUF (Liquid AI)", "url": "https://huggingface.co/LiquidAI/LFM3-Omni-2B-GGUF"},
    "license": {"name": "LFM Open License v1.0", "url": "https://…/resolve/<revision>/LICENSE", "summary": "A few plain sentences."},
    "files": [
      {"name": "text.gguf",   "url": "https://…/resolve/<revision>/LFM3-Omni-2B-Q4_0.gguf",        "sha256": "…", "size": 1049617920, "role": "text"},
      {"name": "mmproj.gguf", "url": "https://…/resolve/<revision>/mmproj-LFM3-Omni-2B-Q4_0.gguf", "sha256": "…", "size": 270576544,  "role": "mmproj"}
    ],
    "post": ["split-mmproj"],
    "manifest": { "format": 1, "text_model": "text.gguf", "encoders": {"vision": "mm-vision.gguf", "audio_in": "mm-audio_in.gguf", "speech_out": "mm-speech_out.gguf"}, "memory_bytes": 2147483648, "…": "…" }
  }]
}
```

| Field | |
|---|---|
| `id` | letters, digits, `. _ -`; names the model's directory |
| `rank` | among the entries that suit the device, the highest is the one on offer (the person's own catalog can outrank the shipped one by a higher rank) |
| `arch` | `x86_64`, `aarch64` or `*`: where the entry is offered (`std::env::consts::ARCH`) |
| `files[]` | `name` (as installed), `url` (HTTPS), `sha256` (lower case), `size` (bytes), `role` (`text`, `mmproj`, or none) |
| `post` | steps after the checksums are right: `split-mmproj` (below) |
| `manifest` | the model manifest the engine reads (`docs/engine.md`, "The manifest fields"), with the paths of the files relative to the entry's directory; the installer puts the entry's directory in front of them and adds what is the machine's (`threads`) |

URLs are pinned to a revision (a commit of the Hugging Face repository), never to a branch: the
checksum in the entry is the one of exactly that file. Sizes and checksums come from the host's file
listing (`https://huggingface.co/api/models/<repo>/tree/<revision>`, `lfs.oid` and `size`).

### Adding our own model later

Add a catalog entry (a file in `models.d`, or a new entry in the shipped catalog) with its own `id`,
its licence, its files at our host, `rank` above the others for the architectures it is for, and a
`manifest`. If the model's files are already the three encoders and the language model, list them as
files with the names the manifest uses and leave `post` out; if the projector is one combined file,
`split-mmproj` does what it did for this one. Nothing in the service, the interface or the app
changes: the app shows whatever entry is on offer.

## The installation

1. **Room.** Before the first byte the service checks that the device has room for the downloads
   and the split (`peak_bytes`: the downloads plus the projector once more while it is split) and
   what was fetched earlier counts. Otherwise the state is `failed` with `no-space`.
2. **Fetch.** One file at a time over HTTPS (rustls with the bundled web roots, no OpenSSL), into
   `<model dir>/.install/<id>/<name>.part`. A restart, a stop or a dropped connection continues with
   a `Range` request from the byte that is there (the hash goes on from the file's contents). A server
   that ignores `Range` starts the file again. Connection failures are retried with growing pauses
   (six times) before the state is `failed` with `no-connection`. The request carries the file's address
   and a program name and nothing else.
3. **Check.** The file's SHA-256 must equal the entry's. If not, the file is deleted and the state is
   `failed` with `checksum-mismatch`: no file that did not match is ever used.
4. **Split** (`split-mmproj`, below), **manifest**, **switch.** The model's directory
   `<model dir>/<id>/` is built in the work directory, with `install.json`, and renamed into place;
   then `model.json` is written to a temporary file and renamed over the old one. Until that last
   rename there is no model (or the old one); from it on the new one is complete. An interrupted
   installation leaves work files, never something that looks installed. They are removed by the next
   `model.remove`, or continued by the next start.

The service keeps running for as long as an installation does, with no client connected. State is
`none`, `downloading`, `verifying` (a partial file from before is being checked), `installing`,
`installed` or `failed` (`docs/service.md`, `model.state`).

An installed model has its own place: the person's model directory,
`$XDG_DATA_HOME/glassine/assistant/` (the directory of `model_manifest`, which is
`~/.local/share/glassine/assistant/model.json` by default). `model.json` there is what the service
and the engine read (the service passes its manifest to the engine as
`GLASSINE_ASSISTANT_MODEL_MANIFEST`); a model the system itself ships in
`/usr/share/glassine/assistant/model.json` is used when there is none of the person's. A model the
person put there by hand counts as installed and is never replaced or removed by the service.
`model.remove` deletes only what the service installed.

## The split (`split-mmproj`)

The engine takes three encoder files, the vision encoder, the audio encoder and the speech
decoder. Liquid AI publishes them as **one** projector file, `mmproj-LFM3-Omni-2B-<quant>.gguf`.
The service cuts it into the three on the device (`crates/service/src/gguf.rs`, a small reader and
writer for the GGUF format) and deletes the combined file.

- **Tensors**: `v.*` and the vision projector `mm.*` (not `mm.a.*`) go to `mm-vision.gguf`; `a.*`
  (not `a.gen.*`) and the audio projector `mm.a.*` to `mm-audio_in.gguf`; `a.gen.*` to
  `mm-speech_out.gguf`. Every tensor goes to exactly one part, in the order of the original, each at the next
  aligned offset, its stored bytes copied unchanged. A file that does not split by this rule
  (a tensor no part takes, or a part without tensors) is refused, not split wrongly.
- **Key/values**: the whole set of the original, in its order and byte for byte, except the three
  booleans `clip.has_vision_encoder`, `clip.has_audio_encoder` and `clip.has_gen_audio_encoder`:
  each part has the one of its encoder `true` and the other two `false`.
- **Verified** against a reference split made by hand from `mmproj-LFM3-Omni-2B-Q4_0.gguf`: all three
  parts are **byte-identical** to the reference files (`cargo test -p glassine-assistant-service
  --lib gguf`, with `GLASSINE_TEST_MMPROJ` naming the combined file and `GLASSINE_TEST_MM_DIR` the
  directory with `mm-vision.gguf`, `mm-audio_in.gguf`, `mm-speech_out.gguf`; skipped without them).
  The `Q4_K_M` projector has the same 458 tensors with the same names and the same key/values (only
  `general.file_type` differs), so the same rule applies to it; the catalog uses the `Q4_0` projector,
  the one the engine was tried with.

## Machine values

`threads` is the number of **physical** processor cores (the number of different
`thread_siblings_list` of the online cores in sysfs; every core counts, fast or slow, because the
decoder runs best on all of them; at most 16), written into the manifest at installation. It is not in the catalog.
`memory_bytes` (what the front's memory rule goes by, FR-022) is the catalog's estimate for the
model: the weights plus the context and working memory.

## Commands

```
glassine-assistant model                      # the state, the offer, the licence address
glassine-assistant model catalog
glassine-assistant model install --accept-license [--wait] [ID]
glassine-assistant model cancel
glassine-assistant model remove
```

`--accept-license` is the person's statement that they have read the licence (`model` shows its
address); `--wait` follows the installation and exits 0 when the model is installed.
