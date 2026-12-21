# The model log

<!-- SPDX-License-Identifier: GPL-2.0-or-later -->

What we did to the model and its runtime, what we measured, and what we decided, newest
last. Every row is a measurement we took; a guess says so. The model is
**LFM3-Omni-2B** (Liquid AI, LFM Open License): one backbone for text, speech in, speech
out and images. Our derived weights stay on the device and are never published
(licences decision, docs 0002); this repository holds the code and this log only, no
training data and no weights.

The reference tablet: SDM636 (4 fast + 4 slow arm64 cores, ARMv8.0 NEON, no dotprod),
4 GB RAM, CPUs capped at 1.4016 GHz, memory read about 8 GB/s. Text decoding is bound by
memory: every weight is read once per token.

## How we test

Every run gets the same four tests, so runs compare directly:

- **KL and perplexity** against the 16-bit original on German and English Wikipedia text
  (24 chunks of 512 tokens). KL = mean KL divergence of the next-token distribution.
- **Transcription**: word error rate (WER) on 40 German + 40 English FLEURS test
  recordings, empty answers counted.
- **Speech round trip**: the model speaks 10 FLEURS test sentences, plain 4-bit
  transcribes them; WER + runaways (speech that does not end).
- On the tablet: tokens per second (`llama-bench`), and for speech the time per frame
  (one frame = 80 ms of audio), with a fixed seed so the outputs are identical.

Reference: the original at 16 bits, perplexity en 18.3 / de 22.5.

## 1. Fewer bits without dropping languages (2026-12-18 to 12-19)

**Problem:** the official 4-bit file (Q4_0, 1050 MB) runs at ~7 tokens/s and leaves little
memory. Dropping languages or the vocabulary was rejected: speech and German must stay.

**Method:** the feed-forward weights (48 % of the bytes) go to 2 bits, a few layers to
3 bits; everything else stays Q4_0. Groups of 32 weights, a symmetric grid, one learned
scale per group. Trained one layer at a time to imitate the original layer's output
(inputs = the previous trained layers' outputs), 4 → 3 → 2 bits, 2 epochs per step, on one
consumer GPU (12 GB, 4 GB used). Training rows (512 tokens each): chat turns with the
original's answers, FLEURS transcriptions, image questions (ChartQA, OCRBench-v2), the
original speaking FLEURS sentences, FineWeb text (de/en).

| Run | Change | KL en | KL de | PPL en | PPL de | WER de / en | Round trip |
|---|---|---|---|---|---|---|---|
| Q4_0 | official 4-bit | 0.108 | 0.210 | 20.1 | 26.1 | 7.1 / 7.1 | – |
| A | 2-bit FFN, 3-bit layers 0,1,22,23 | 0.416 | 0.446 | 26.7 | 30.4 | 9.1 / 7.5 | 3.9 %, 0 |
| B | A + random-sign Hadamard rotation | 0.350 | 0.354 | 26.1 | 27.3 | 8.5 / 7.3 | 2.4 %, 0 |
| C | B, 3-bit layers by sensitivity scan (0–3) | 0.364 | 0.361 | 27.4 | 28.6 | 8.4 / 7.4 | 3.4 %, 0 |
| D | C + end-to-end scale pass | 0.314 | 0.323 | 23.2 | 24.5 | 8.8 / 7.6 | 2.9 %, 0 |
| E | B + end-to-end scale pass | 0.312 | 0.321 | 22.9 | 24.2 | 9.0 / 7.8 | – |

- The rotation is a clear gain (KL −16 % en, −21 % de).
- The single-layer sensitivity scan picks worse 3-bit layers than the fixed choice: it
  misses how much the last layers matter once trained.
- The end-to-end pass (integer codes frozen, group scales trained against the original's
  final output, 1 epoch) is the largest single gain.
- **Decision: E** is the model.

## 2. A file format the tablet can run (2026-12-19)

New ggml types **QS2** (2.5 bits per weight) and **QS3** (3.5) in our llama.cpp fork:
group 32, fp16 scale, planar bits, generic and NEON kernels (no dotprod needed). The
rotation uses the runtime Hadamard support; its random signs are folded into neighbouring
weights offline. Packed file: **790 MB** (−260 MB against Q4_0). KL is the same as the
training result (0.3162 vs 0.3156).

Tablet, 8 threads:

| Model | Prompt t/s | Generate t/s |
|---|---|---|
| Q4_0 | 24.4 | 7.17 |
| E, QS2/QS3, per-row kernels | 9.45 | 3.96 |
| E, QS2/QS3, 4-row interleaved kernels | 21.1 | 8.58 |

**Decision:** the packed file with interleaved kernels. It is faster than Q4_0 because it
reads less memory. Below ~1.6 GB free memory it slows to 3.5–4 t/s (page faults).

## 3. Drafting (2026-12-19 to 12-20)

Guess several tokens cheaply, check them in one model step.

| Setup (tablet, 10 prompts × 128 tokens) | ms/token | Accepted |
|---|---|---|
| no drafting | 125–130 | – |
| n-gram (copies from the context) | 126 | 71 % |
| trained draft head (EAGLE-3), best setup | 163 | 57 % |

- n-gram helps only where the answer copies the input (corrections +25–34 %), and loses
  on summaries (−8 to −22 %).
- The draft head costs ~17 ms per call on this CPU (its output layer over a 32k vocabulary,
  no dotprod), plus ~19 ms per token outside the head.
- The real limit: checking 2 tokens costs 181 ms instead of 115 for one, because the 2-bit
  kernels do not reuse a weight read for several tokens.
- **Decision:** drafting is off until the 2-bit kernels handle several tokens per weight read
  (work started 2026-12-21).

## 4. Speech out (2026-12-19 to 12-20)

LFM3 speaks natively. Each audio frame costs one backbone step, the sound-code sampler
(MaskGIT) and the codec. On the tablet one frame took 216 ms, against 80 ms of audio, so
speech cannot be real time here; the app buffers and plays whole stretches.

- MaskGIT passes 3 → 2: no audible difference in a listening test, sampler 62.6 →
  48.3 ms per frame. **Decision: 2 passes.**
- A higher memory clock floor did not change anything (7.5–7.8 GB/s and 8.1–8.4 t/s at every
  floor).

## 5. Mixed mode back into the 2-bit model: run M (2026-12-20 to 12-21)

**Problem:** in mixed mode (text and speech from one generation, 6 text tokens then
12 frames, repeated) model E wrote a few words, then junk, then stopped. The training rows
had no mixed sequences.

**Method:** 236 mixed answers made by Q4_0 at home (de/en; everyday questions, questions on
paragraphs and on FLEURS sentences). Answers where Q4_0 itself stopped speaking were
dropped. They were added to the rows, and one end-to-end epoch was run from run E's scales.

| Run | KL en | KL de | PPL en | PPL de | WER de / en | Round trip |
|---|---|---|---|---|---|---|
| E | 0.312 | 0.321 | 22.9 | 24.2 | 9.0 / 7.8 | – |
| M | 0.317 | 0.328 | 23.3 | 24.1 | 8.1 / 7.5 | 3.9 %, 0 |

Mixed mode, 6 new questions: E broke off 3 of the 4 German answers after one frame;
**M spoke all 6 with complete text.** One M answer did not end its speech (4029 frames for
36 characters), so the engine got a runaway guard (#9), which stops such an answer after
134 frames.

**Decision: M replaces E**, mixed mode on.

## 6. Microphone (2026-12-21)

Recognition on the tablet was very poor although the model's WER was fine. The cause: the
sound server opened the microphone as 24-bit, and the DSP then delivered loud broadband
noise (rms 3000–5800 of 32768 in a quiet room, the card itself ~50). Fixed by pinning the
microphone to 16-bit in the images repository. Recognition improved a lot (first listening test).

## 7. Speed levers for speech (2026-12-21)

Tablet, model M, one mixed answer (17 tokens, 89 frames), fixed seed, identical output in
every row. Times per frame, in ms:

| Engine, threads | Frame | Backbone speech step | Sampler | Codec | Text step |
|---|---|---|---|---|---|
| before, 8, codec in turn | 224 | 135 | 43.6 | 19.9 | 126 |
| no LM head on speech steps, 8 | 189–195 | 103–105 | 42–43 | 16–17 | 142–151 |
| same, 7 + codec thread 1 | 198 | 123 | 46 | own thread | 140 |
| same, 6 + codec thread 2 | 237 | 156 | 50.5 | own thread | 150 |

- **Lever 1, kept.** The speech steps no longer compute the 128k-row text output layer,
  unless the next step is text: −13 to −16 % per frame. Change in our llama.cpp fork
  (`llama_set_logits`).
- **Lever 2, rejected.** Giving the codec its own cores slows the backbone more than the
  codec gains. Six threads instead of eight makes the backbone step 50 % slower: at
  1.4 GHz the backbone is partly bound by compute, not only by memory.
- **Memory bandwidth follows the CPU clock.** Read speed is 6.3 GB/s at 1113.6 MHz and
  8.0 GB/s at 1401.6 MHz (8 threads). The fast cores' top step (1804.8 MHz) is not enabled
  in the kernel yet (a kernel task). Unlocking it should help text and speech; we will
  measure.

## 9. Higher CPU clocks, multi-token kernels (2026-12-21)

The tablet's kernel now runs the CPUs' top steps (fast cores 1804.8 MHz, slow cores 1612.8,
was 1401.6 for both) at the manufacturer's voltages, with throttling at 70 °C. Packed model M,
8 threads, tokens per second:

| CPU clock | 2-bit kernels | 1 token | 2 tokens | 4 tokens | Generate 32 |
|---|---|---|---|---|---|
| 1.4 GHz | 4-row (current) | 8.26 | 10.05 | 17.74 | 7.92 |
| 1.4 GHz | 16-row (new) | 8.13 | 12.25 | 16.75 | – |
| 1.8 GHz | 4-row (current) | 9.74 | 12.29 | 20.56 | 8.54 |
| 1.8 GHz | 16-row (new) | 8.69 | 14.60 | 18.83 | – |

- The higher clock: one token 121 → 103 ms, generation +8 %, two tokens 199 → 163 ms.
- **Memory bandwidth does not rise above 1.4 GHz** (8.0 GB/s at both): from there the
  memory is the limit for reading. The gain comes from compute (the multi-token steps are
  bound by multiplications, not by reading).
- The new 16-row weight layout makes two tokens faster (163 → 137 ms) but one and four
  tokens slower. A weight layout is chosen once per matrix, so it can't change per call.
  **Decision:** keep the 4-row layout and add 2- and 3-token kernels to it (in progress).

## Open

- **Next for the training data:** a clean image set (charts and documents we render
  ourselves, questions answered by the original) to replace ChartQA and OCRBench-v2 (§8).
  No new retraining run until the alternatives to the current method are discussed.
- 2-bit kernels that reuse a weight read for several tokens, then drafting again.
- Higher CPU clocks (kernel), then measure text and speech again.
- The attention and output layers at fewer bits (24 % and 27.5 % of the bytes read per
  token).

## 8. Training data licences (2026-12-21)

Checked before any publishing of our weights (the licences decision, docs 0002: a derived
model keeps the stricter of the base model's and the training data's licences).

| Source | Used for | Licence | Verdict |
|---|---|---|---|
| FLEURS (google/fleurs) | transcription rows, spoken sentences, run M questions | CC-BY-4.0 | ok, attribution |
| FineWeb (en), FineWeb-2 (de) | web text rows, paragraphs for chat and run M questions | ODC-By 1.0 + Common Crawl terms | ok, attribution |
| Answers of LFM3-Omni-2B itself, our own instructions | chat and mixed rows | LFM Open License | ok |
| Wikipedia | tests only, not training | – | – |
| ChartQA (HuggingFaceM4/ChartQA), 105 images | image rows | GPL-3.0; charts from Statista, Pew, OWID, OECD | **not clean** |
| OCRBench-v2 (lmms-lab), 110 images | image rows | none given; a test benchmark built from many sources, some research-only (FUNSD, SROIE) | **not clean** |

The current models (E, M) are fine on the owner's device; they are not published. Before
publishing, retrain without the two image sources.
