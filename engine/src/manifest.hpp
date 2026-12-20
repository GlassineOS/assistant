// SPDX-License-Identifier: GPL-2.0-or-later
#pragma once
#include <cstdint>
#include <string>
#include <vector>

struct Language { std::string code, quality; };
struct Voice { std::string id, language; bool fast = false; };

// The model manifest (docs/service.md, "The model manifest"): where the model's files are and
// what the engine reports about it. File names are relative to the manifest's directory.
struct Manifest {
    std::string dir;  // directory of the manifest
    std::string text_model;                       // path, absolute after load()
    std::string vision, audio_in, speech_out;     // encoder files, empty = not installed
    std::vector<std::string> capabilities;        // empty = everything the files allow
    std::vector<Language> languages;
    std::vector<Voice> voices;
    uint64_t memory_bytes = 0;
    int threads = 0;              // 0 = number of online CPUs
    int speech_first_frames = 3;  // speech: the fewest frames (80 ms each) a sentence has made before it may go out (at most 12)
    int speech_chunk_frames = 6;  // speech: frames per piece of a sentence that has started (at most 50)
    bool speech_mixed = true;     // `answer` with `speak`: one generation of text and speech together (false: text, then speech)
    double speech_safety = 1.25;  // speech: margin on the time the rest of a sentence takes (docs/engine.md, "Speech without gaps")
    double speech_ms_per_frame = 250;   // speech: what a frame costs before the engine has measured it
    double speech_frames_per_char = 1.0; // speech: frames per character of text before the engine has measured it
    int speech_codec_threads = -1; // speech: threads of the codec thread that runs beside the backbone; 0 = the codec runs
                                   // in turn with it, -1 = the cores the backbone leaves free (at most 2)
    int speech_passes = 2;         // speech: depthformer passes per audio frame, 2 (6+6 codebooks) or 3 (4+4+4, the model's own)
    int64_t speech_seed = -1;      // speech: seed of the sampling of the audio codes, -1 = random (a fixed one for tests)
    bool threadpool = true;       // one thread pool kept for the engine (false: ggml starts threads for every graph)
    int poll = 0;                 // 0..100: how long a worker thread spins for work before it sleeps
    int context_tokens = 4096;    // per conversation / request
    int max_new_tokens = 1024;
    int max_step_ms = 200;
    int max_parallel = 4;
    int max_conversations = 4;
    uint64_t max_request_bytes = 8u << 20;
    int max_audio_seconds = 120;
    int image_max_tokens = 0;     // 0 = the encoder's own
    std::string default_language = "en";
    std::string default_voice;
    // text sampling (manifest "sampling"); the defaults are greedy with no penalties
    struct Sampling {
        float temperature = 0.0f;     // 0 = greedy (the most likely token after the penalties)
        int top_k = 0;                // 0 = off
        float top_p = 1.0f;
        float min_p = 0.0f;
        float repeat_penalty = 1.0f;  // 1 = off
        int repeat_last_n = 64;
        float presence_penalty = 0.0f;
        float frequency_penalty = 0.0f;
        float dry_multiplier = 0.0f;  // 0 = off
        float dry_base = 1.75f;
        int dry_allowed_length = 2;
        int dry_last_n = -1;          // -1 = the whole answer
        uint32_t seed = 0;            // with temperature > 0: the same seed gives the same answer
    } sampling;

    // Reads the manifest at path. Returns false with a message in err when it is missing or invalid.
    bool load(const std::string & path, std::string & err);
    bool has(const std::string & capability) const;
    // every file named exists and is readable
    bool files_present(std::string & err) const;
};
