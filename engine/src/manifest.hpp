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

    // Reads the manifest at path. Returns false with a message in err when it is missing or invalid.
    bool load(const std::string & path, std::string & err);
    bool has(const std::string & capability) const;
    // every file named exists and is readable
    bool files_present(std::string & err) const;
};
