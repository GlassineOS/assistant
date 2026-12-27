# The model log

<!-- SPDX-License-Identifier: GPL-2.0-or-later -->

What we did to the model and its runtime, what we measured, and what we decided, newest
last. Every row is a measurement we took; a guess says so. The model is
**LFM3-Omni-2B** (Liquid AI, LFM Open License): one backbone for text, speech in, speech
out and images. Our derived weights stay on the device and are never published
(licences decision, docs 0002); this repository holds the code and this log only, no
training data and no weights.

The reference tablet: SDM636 (4 fast + 4 slow arm64 cores, ARMv8.0 NEON, no dotprod),
4 GB RAM, fast cores up to 1804.8 MHz and slow cores up to 1612.8 MHz (since §9; 1401.6 MHz
before), memory read about 8 GB/s. Text decoding is bound by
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
- **Decision (revised in §13):** n-gram drafting only for the `fix` and `rewrite`
  transformations; the draft head stays off.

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

The microphone also vanished now and then: at boot the sound server can start before the
card is routed; WirePlumber's first open fails and it drops the card for good. The session's
sound start-up now restarts WirePlumber (up to 6 times) while a card exists that it does not
list (shell #126).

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
  8.0 GB/s at 1401.6 MHz (8 threads), and no higher above that (§9).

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
  **Decision:** keep the 4-row layout and add 2- and 3-token kernels to it (fork #3, done);
  replaced as the default by the lookup tables of §10.

## 10. Lookup-table kernels for the 2-bit layers (2026-12-21)

T-MAC idea: instead of unpacking every 2-bit weight and multiplying, precompute for each
group of 4 activations the 16 possible signed sums once per token, and let the weight bits
pick the sums by table lookup (one `TBL` instruction per bit plane). Our fork, #5.

- **Exact tables (16-bit sums)** match the old kernel bit for bit, but bring no gain in the
  whole model: they beat the old 1-token kernel, but not our 4-row kernel (4 rows 10.1 vs
  9.4 ms on one core), and batches above 4 rows got slower.
- **8-bit tables** (`round(T/4)`, ties to even; the factor 4 goes into the scale). A first
  version rounded half up: the bias had the same sign everywhere and gave 20–58 % output
  error. Ties to even: 1.4–2.3 % relative error per matrix product.
- **Accuracy in the model** (vs 16-bit, 512-token chunks): mean KL German 0.33347 → 0.33410
  (35 chunks), English 0.31874 → 0.31900 (30 chunks), both ±0.005. Perplexity and same-top
  token unchanged within noise.

One 2-bit layer (7680×2048), tablet, ms:

| | Old 4-row | Exact tables | 8-bit tables |
|---|---|---|---|
| 1 token, one fast core | 3.19 | 2.75 | 1.96 |
| 4 tokens, one fast core | 9.28 | 9.90 | 6.37 |
| 1 token, 4 fast cores | 1.34 | 1.18 | 1.10 |
| 2 tokens, 4 fast cores | 1.79 | 1.78 | 1.35 |
| 4 tokens, 4 fast cores | 2.78 | 3.03 | 2.08 |

Whole model M, 8 threads, tokens per second (two rounds):

| Kernels | Generate | 2 tokens | 3 tokens | 4 tokens | Prompt, 64-token batches |
|---|---|---|---|---|---|
| old 4-row | 9.2 / 8.7 | 15.5 / 14.0 | 17.5 / 15.9 | 21.7 / 18.6 | 23.1 / 21.7 |
| exact tables | 9.3 / 7.7 | 14.8 / 14.8 | 15.6 / 15.2 | 14.9 / 18.4 | 21.0 / 20.7 |
| 8-bit for 2–4 tokens only | 9.2 / 8.8 | 16.5 / 15.7 | 20.0 / 20.0 | 21.6 / 22.3 | – |
| **8-bit everywhere** | **9.6 / 9.6** | **17.1 / 16.2** | **20.5 / 19.8** | **23.3 / 23.0** | **27.3 / 28.0** |

- **Decision:** 8-bit tables for every row count are the default (fork #5, engine #20).
  `GGML_QS_TMAC_I8=auto` = only 2–4 rows, `=0` = exact tables, `GGML_QS_TMAC=0` = the old
  4-row kernels (all for A/B tests without a rebuild).
- Only about half of the kernel gain reaches the model: the 2/3-bit layers are about half
  the work per token; the 4-bit attention and the output layer are unchanged.
- With all 8 cores the kernel gain is noisier (0 to −36 %), probably the slow cores.

## 11. The output layer at 5 bits (2026-12-21)

The 128k×2048 output layer (also the input embedding) was 6-bit. Tested on the PC, packed
model M:

| Output layer | Mean KL (de, 8 chunks) | Perplexity | Size |
|---|---|---|---|
| 6-bit (Q6_K) | 0.2979 | 23.75 | 790 MB |
| **5-bit (Q5_K)** | **0.3025** | **23.69** | **755 MB** |
| 4-bit (Q4_K) | +7 % | – | −68 MB |

- **Decision:** 5-bit (the owner's choice): within noise, −35 MB read per token. Installed on
  the tablet as `text.gguf` (the 6-bit file kept as `text.gguf.before-h5`).
- **Activation sparsity rejected:** zeroing the smallest 25 % of the inputs costs +10 % KL,
  and no 32-value block is ever all zero, so nothing can be skipped.

## 12. Kernel differences below 0.5 % perplexity are noise (2026-12-21)

On the tablet the old 4-row kernel measured +0.57 % perplexity against the reference
`vec_dot` (28.2046 vs 28.0455, 4 chunks). Searched for a bug, found none:

- On real activations the 4-row results match `vec_dot` to ~3·10⁻⁷ relative (float
  summation order). No int16 overflow is possible (4 × 7 × 127 = 3556).
- The model amplifies such noise: random relative jitter of 10⁻⁷ on the 2-bit products moves
  perplexity by −0.3 to −0.7 %; with 64-token chunks by up to 4 %. The sign is not fixed: in
  the emulator the 4-row kernel came out *better* than `vec_dot`.
- The exact tables matched `vec_dot` to the digit only because they sum in the same order.
- **Rule:** compare kernel variants by mean KL against the 16-bit logits over many chunks
  (≥ 30), not by perplexity over a few.

## 13. Drafting again (2026-12-21)

**Why checking several tokens was expensive.** Per step size, llama-server on the tablet
(model E, 1.8 GHz, multi-token 2-bit kernels): 1 token 119 ms, 2 tokens 174–187, 3 tokens
262, 4 tokens 306–309. `llama-bench` (logits only for the last token) needs ~138 / 182 / 202
for 2 / 3 / 4: about **35 ms per extra token went into the output layer**, which computed
each extra token's logits separately (re-unpacking the 5/6-bit weights per token).

**Fix:** a multi-column dot product for Q5_K/Q6_K (fork #4): each weight block is unpacked
once for up to 4 tokens. Output layer, 8 threads: 1 token 23.9 ms (unchanged), 2 tokens
42.6 → 27.8, 3 tokens 63.8 → 35.2, 4 tokens 82.4 → 43.6. Results bit-identical.

**Settings sweep**, llama-server, model E + its draft head, 10 prompts, ms per token, then
the best rows again, alternating, two rounds:

| Setup | Sweep | Repeat (2 rounds) | Corrections de / en |
|---|---|---|---|
| no drafting | 137.8 | 142.9 / 140.1 | 130 / 145–161 |
| draft head, confidence ≥ 0.8 | 145.5 | – | – |
| draft head, confidence ≥ 0.9 | 130.3 | 134.8 / 133.1 | 122 / 126–128 |
| draft head, 1 token per step | 132.0 | – | – |
| n-gram + head ≥ 0.8 | 120.0 | 145.9 / 132.2 | 93 / 100–156 |
| n-gram + head ≥ 0.9 | – | 129.8 / 124.2 | 91–92 / 93–96 |

**With the installed model M** (the head was trained on E), two alternating rounds:

| Setup | Round 1 | Round 2 | Corrections de / en |
|---|---|---|---|
| no drafting | 127.1 | 138.5 | 122–132 |
| n-gram + head ≥ 0.9 | 136.6 | 127.2 | 86–129 (unstable) |
| **n-gram (3 tokens)** | 130.5 | 131.0 | **92–99 / 100–106** |
| draft head ≥ 0.9 | 127.4 | 142.3 | 119–147 |

- With model M no setup beats no drafting overall; the head's guesses are accepted as often
  as with E (~77 %), but the checking eats the gain. Only n-gram on corrections wins, in
  every run.
- Summaries get slower with any drafting.
- Run-to-run noise is about ±10 ms per token, with sporadic outliers (171, 240, 299); the
  baseline drifted 123 → 140 ms over the day (warmth, not checked). Compare only setups run
  in alternation.
- **Why drafting pays so little here:** with drafts of 3 tokens accepted with probability p,
  a step yields 1 + p + p² + p³ tokens, and that must beat the cost of checking 4 tokens
  (2.2× one token before §10, ~1.8× after). On GPUs that cost is ~1.1×, so even 30 %
  acceptance wins there.
- **Decision:** the engine drafts with n-gram (3 tokens) only for the `fix` and `rewrite`
  transformations (engine #16). On the tablet, German correction, 70 tokens: 8.3 / 8.8 s →
  7.2 / 8.1 s; with the 8-bit tables of §10: 5.8 s. Answers are identical with and without
  drafting (8 test cases on the PC). No measurable cost on answers without drafting.
- Not done: the head retrained on M; a draft length that follows the guesser's confidence
  per step.

## 14. Runtime faults found on the tablet (2026-12-21)

- **Written-only answers that never ended.** In a request without speech, the model sometimes
  opens a spoken answer by itself (`<|mixed_start|>`), writes a few words, closes the text
  part (`<|text_end|>`) and repeats `<|text_end|>` waiting for speech, until the length
  bound: German `rewrite` and `summarize` took ~150 s for three words. The engine now never
  samples the four switching tokens in written-only requests (engine #19): 70–83 tokens,
  ~15 s.
- **The last word of an answer came late.** The app shows whole words only; the last word
  waited for the end of the request, which with read-aloud is after the speech (up to
  ~15 s). The app now shows the last word as soon as it ends in sentence punctuation
  (app #15).
- **Still open:** with model M a `rewrite` can come back wrapped in a tool-call block
  (`<tool_call><function=translation>…`), and summaries are barely shorter than the input.
  Prompt or model; not looked into.

## 15. The PC (x86) (2026-12-21)

- No own weights on the PC: the service downloads Liquid AI's own files on first start after
  the person accepts the licence (service #18, `docs/model-install.md`): text Q4_K_M + the
  encoders' Q4_0 file, ~1.37 GB, pinned to one revision. Our 2/3-bit types only have fast
  kernels for ARM NEON; on x86 they would run on the generic code.
- Liquid AI ships the three encoders as one file; the service splits it after the download.
  The split reproduces our three files byte for byte (vision: `v.*` and `mm.*` except
  `mm.a.*`; audio in: `a.*` except `a.gen.*`, plus `mm.a.*`; speech out: `a.gen.*`; only the
  three `clip.has_*_encoder` flags differ).
- The engine package carries one CPU backend per x86 instruction-set level and picks the
  best at start (AVX2/FMA on the reference PC); only tested on a Ryzen so far.

## 16. Three bits everywhere, one scale per 256 weights: run G, then run H (2026-12-24)

**Why.** Model M reads and writes fast enough, but its text got worse: more drift from the
original, invented words, and 2–5× the drift of plain Q4_0 in languages without training rows.

**Run G.** All feed-forward layers at 3 bits with one scale per 256 weights instead of 32
(`QS3_256`, 3.06 bits per weight, `docs/glassine.md` in the llama.cpp fork). That costs 56 MB
more than M and lets one lookup table serve a whole group. Training as before, block by block
against the original, now with web text in all 16 languages (40 rows for each of the 14 besides
German and English). No end-to-end pass.

**Output-layer screen.** The file also carries a 2-bit copy of the output layer (82 MB). It scores
all words, then the best 64 are computed exactly: 20.5 → 10.8 ms per token on the tablet.

**Run H.** G trained again around better rounding of the attention and convolution layers: same
Q4_0 format and size, but rounded with error feedback on real text (GPTQ style) instead of by
nearest value. Alone, that rounding takes plain Q4_0 from 0.108 / 0.210 to 0.075 / 0.142
(en / de); on G most of it was already compensated by the training.

| Drift from the original (KL, 24 chunks) | en | de |
|---|---|---|
| M | 0.317 | 0.328 |
| G | 0.172 | 0.213 |
| H | 0.172 | 0.202 |
| plain Q4_0 | 0.108 | 0.210 |

- **16 languages** (16 × 512 tokens each), H against G: −0.9 % on average, 9 of 16 better. Better
  beyond chance: Hindi, Japanese, Arabic. Italian (+18 %) and Thai (+10 %) are worse, within the
  error range, from single passages. The rounding saw 1 Italian and 2 Thai rows of 112.
- **Invented German words**, 200 free answers with the shipped sampling, dictionary check plus a
  blind check by hand, per 1000 words: original 6.8, G 13.3, **H 9.6** (H − G −3.7, 95 % range
  −6.5 to −0.6). Better rounding can win at most the rest down to 6.8.
- **No difference beyond chance** between G and H: transcription (150 recordings per language:
  de 7.2 / 7.3 %, en 6.4 / 6.6 %), reading aloud (de 5.3 / 5.3 %, en 3.9 / 3.3 %), corrections
  (159 texts).
- An earlier check with 4 chunks per language said "Thai +58 %"; it was two passages. Small
  samples misled us in both directions here: decide on at least 16 chunks and 150 texts.
- **Tablet speed** (G, same format as H): read 32.1, write 10.6 tokens/s (M: 31.1 / 9.9).

**Decision:** H replaces M.

## 17. Faults around the model (2026-12-24)

- **The phrase-repeat penalty (DRY) was never on.** Our manifest's `dry_last_n: -1` means "the
  whole answer"; llama.cpp now reads a negative length as "off". The engine translates it. With
  it no answer of 800 got stuck in repetition (without: 6 of 600), and invented words stay the
  same. It is off for `fix` and `translate`: a text that repeats three sentences three times was
  "corrected" into one twice as long, because the penalty forbids the repeats.
- **Answers in the wrong language.** Asked in English to work on a text in another language, the
  model often answers in English; the original does it too. Model H through the engine, 110 texts
  in German, French, Spanish, Italian, Portuguese and Polish, answers in English: `summarize` 69,
  `rewrite` 21, `fix` 6, `bullets` 0. The engine now finds the text's language and names it.
  - Naming it in the system message is not enough: summaries then came as a call of a translation
    tool (66 of 110). With the token that opens a call blocked, 12 of 100 were still in English.
  - The same instruction in one message with the text: 0 of 100. Hints after the text (11–13 of
    100) or in the text's own language (7 of 100) were worse. "Do not translate it" does not help.
  - Blocking the tool-call token also ends the wrapped rewrites of §14.
- **Tried and dropped:** always the likeliest word, or a stricter `min_p`: no fewer invented words.
- **Drafting with model G:** four tokens cost 1.74× one (M: 2.0×), but the trained head guesses
  right only half the time and costs 35–50 ms per token around it: still no gain (§13).

## 18. Balanced training texts: run J, and what it broke (2026-12-26)

- **Training texts.** Up to run H most chat rows came from a few fixed app instructions, in few
  languages. Run J uses varied prompts written by people (Aya, OpenAssistant; both Apache-2.0), balanced over
  16 languages and answered by the original, for the rounding samples and the training alike.
- **Closer to the original in every language:** KL on unseen chats −18.8 % against H (95 % range
  −22.5 to −15.5), on unseen web text −15.2 % (−18.6 to −12.2). Invented German words: no clear
  change with the shipped sampling (J − H −0.7 per 1000, −2.4 to +1.0).
- **The makers' sampling** (always the likeliest word, no penalties) invents fewer words but gets
  stuck in long answers: more than 30 % repeated phrases in 16 of 100 German and 3 of 100
  English answers of up to 1024 tokens (the original: 7 and 1); with our sampling 0 and 0. Ours stays.
- **Found only on the tablet:** a short German sentence to correct came back in English. 150 short
  sentences (25 to 90 characters) with typos, answers in English: H 7, J 14, original 6. All of
  them were texts whose language the engine did not find; where it did, 0 of 118. The correction
  test had only paragraphs. **Test short texts too.**
- **Fix in the engine:** longer word lists and the letters only one language writes. Short
  sentences with typos recognized, before and after: German 72 and 88 %, French 56 and 77 %,
  Spanish 50 and 67 %, Italian 69 and 81 %, Portuguese 50 and 90 %, Polish 48 and 93 %. Answers in
  English with J: 14 before, 3 after.

**Decision:** J replaces H, with the engine fix.

## 19. Tools (2026-12-27)

- The engine offers the model tools in its own format and holds it to the declared names and
  arguments with a grammar (`docs/engine.md`). Tested on the PC with run J, the shipped sampling and ten tools
  (calendar, light, text size, Wi-Fi, status), 32 requests in German and English each, a made-up result
  given back.
- **Right tool for 35 of 38 requests that needed one** (German 17 of 19, English 18). The three
  misses picked a neighbour: "Schalte das WLAN ein" → off, "Mach das Licht aus" → darker.
- **A call nobody asked for in 5 of 26 ordinary messages**, one a harmless look into the calendar; the
  others wanted to change something ("My friend switched off his Wi-Fi yesterday" → on).
  So nothing changes without the person's yes, and the question is the provider's own words.
- **The model changes words and times** ("halb zehn" → 12:30, "morgen" → "tomorrow"): providers read
  times from what the person said.
- **The whole chain on the PC** (service, engine, the calendar's and the settings' real programs, made-up
  data): 24 of 26 requests did the right thing; both misses were "turn the light off", which had no
  tool of its own (with one: 12 of 12 light requests). Of 6 messages that needed no tool or had none, 4 led to a call; none changed
  anything without a yes.
- **After a failure or a no the model gets no further call:** it otherwise tried the next tool, even
  the opposite one. It is told to say that nothing was done, and did in 11 of 12 answers; once it said
  the Wi-Fi was off when it wasn't. The app's own line under the question is what counts.
- Tools answer in English; with the person's language named behind the result, German answers no
  longer mix the two.
- The tools add about 500 tokens in front, read once and kept.

## Open

- **Next for the training data:** a clean image set (charts and documents we render
  ourselves, questions answered by the original) to replace ChartQA and OCRBench-v2 (§8).
  No new retraining run until the alternatives to the current method are discussed.
- The weak summaries (§14).
- The attention layers (4-bit, 24 % of the bytes per token) at fewer bits.
- Fewer invented words: below the original's own rate only with a check outside the model (a
  dictionary while writing).
- Short texts whose language stays unclear still go without a name (§18).
- The engine's `max_step_ms` promise (200 ms) does not hold on the tablet: a step of 8 tokens
  takes ~1 s; the service tolerates it (grace period). Either promise less or step shorter.
- Power: the top clocks always on; gating them by the power profile is not built.
