// SPDX-License-Identifier: GPL-2.0-or-later
#include "manifest.hpp"

#include <nlohmann/json.hpp>

#include <algorithm>
#include <cstdio>
#include <fstream>
#include <sstream>
#include <unistd.h>

using json = nlohmann::json;

static std::string join(const std::string & dir, const std::string & p) {
    if (p.empty() || p[0] == '/') { return p; }
    return dir + "/" + p;
}

bool Manifest::load(const std::string & path, std::string & err) {
    std::ifstream f(path);
    if (!f) { err = "cannot read the manifest"; return false; }
    std::stringstream ss;
    ss << f.rdbuf();
    json j = json::parse(ss.str(), nullptr, false);
    if (!j.is_object()) { err = "the manifest is not a JSON object"; return false; }
    auto slash = path.rfind('/');
    dir = slash == std::string::npos ? "." : path.substr(0, slash);

    auto str = [&](const json & o, const char * k) -> std::string {
        return o.contains(k) && o[k].is_string() ? o[k].get<std::string>() : std::string();
    };
    auto num = [&](const json & o, const char * k, int64_t def) -> int64_t {
        return o.contains(k) && o[k].is_number_integer() ? o[k].get<int64_t>() : def;
    };
    text_model = join(dir, str(j, "text_model"));
    if (text_model == dir + "/" || text_model.empty()) { err = "the manifest names no text_model"; return false; }
    if (j.contains("encoders") && j["encoders"].is_object()) {
        const json & e = j["encoders"];
        if (!str(e, "vision").empty()) { vision = join(dir, str(e, "vision")); }
        if (!str(e, "audio_in").empty()) { audio_in = join(dir, str(e, "audio_in")); }
        if (!str(e, "speech_out").empty()) { speech_out = join(dir, str(e, "speech_out")); }
    }
    if (j.contains("capabilities") && j["capabilities"].is_array()) {
        for (auto & c : j["capabilities"]) { if (c.is_string()) { capabilities.push_back(c); } }
    }
    if (j.contains("languages") && j["languages"].is_array()) {
        for (auto & l : j["languages"]) {
            if (l.is_object() && !str(l, "code").empty()) {
                std::string q = str(l, "quality");
                if (q != "good" && q != "fair" && q != "basic") { q = "good"; }
                languages.push_back({str(l, "code"), q});
            }
        }
    }
    if (j.contains("voices") && j["voices"].is_array()) {
        for (auto & v : j["voices"]) {
            if (v.is_object() && !str(v, "id").empty()) {
                voices.push_back({str(v, "id"), str(v, "language").empty() ? "*" : str(v, "language"),
                                  v.contains("fast") && v["fast"].is_boolean() && v["fast"].get<bool>()});
            }
        }
    }
    memory_bytes = (uint64_t) std::max<int64_t>(0, num(j, "memory_bytes", 0));
    threads = (int) num(j, "threads", 0);
    poll = (int) num(j, "poll", 0);
    threadpool = !(j.contains("threadpool") && j["threadpool"].is_boolean() && !j["threadpool"].get<bool>());
    speech_codec_threads = (int) std::clamp<int64_t>(num(j, "speech_codec_threads", -1), -1, 16);
    speech_passes = num(j, "speech_passes", 2) == 3 ? 3 : 2;
    speech_seed = std::clamp<int64_t>(num(j, "speech_seed", -1), -1, 0xfffffffe);
    // (manifests that set these to 100000 to send whole sentences only: the start rule does that job now)
    speech_first_frames = (int) std::clamp<int64_t>(num(j, "speech_first_frames", 3), 1, 12);
    speech_chunk_frames = (int) std::clamp<int64_t>(num(j, "speech_chunk_frames", 6), 1, 50);
    speech_mixed = !(j.contains("speech_mixed") && j["speech_mixed"].is_boolean() && !j["speech_mixed"].get<bool>());
    auto dbl = [&](const char * k, double def, double lo, double hi) -> double {
        return j.contains(k) && j[k].is_number() ? std::clamp(j[k].get<double>(), lo, hi) : def;
    };
    speech_safety = dbl("speech_safety", 1.25, 1.0, 4.0);
    speech_ms_per_frame = dbl("speech_ms_per_frame", 250, 10, 5000);
    speech_frames_per_char = dbl("speech_frames_per_char", 1.0, 0.2, 3.0);
    context_tokens = (int) std::max<int64_t>(256, num(j, "context_tokens", 4096));
    max_new_tokens = (int) std::max<int64_t>(1, num(j, "max_new_tokens", 1024));
    max_step_ms = (int) std::max<int64_t>(20, num(j, "max_step_ms", 200));
    max_parallel = (int) std::max<int64_t>(1, num(j, "max_parallel", 4));
    max_conversations = (int) std::max<int64_t>(0, num(j, "max_conversations", 4));
    max_request_bytes = (uint64_t) std::max<int64_t>(1, num(j, "max_request_bytes", 8 << 20));
    max_audio_seconds = (int) std::max<int64_t>(1, num(j, "max_audio_seconds", 120));
    image_max_tokens = (int) std::max<int64_t>(0, num(j, "image_max_tokens", 0));
    if (!str(j, "default_language").empty()) { default_language = str(j, "default_language"); }
    default_voice = str(j, "default_voice");
    if (j.contains("sampling") && j["sampling"].is_object()) {
        const json & o = j["sampling"];
        auto fl = [&](const char * k, float def, float lo, float hi) -> float {
            if (!o.contains(k) || !o[k].is_number()) { return def; }
            return std::clamp((float) o[k].get<double>(), lo, hi);
        };
        Sampling & s = sampling;
        s.temperature = fl("temperature", s.temperature, 0.0f, 2.0f);
        s.top_k = (int) std::clamp<int64_t>(num(o, "top_k", s.top_k), 0, 1000);
        s.top_p = fl("top_p", s.top_p, 0.0f, 1.0f);
        s.min_p = fl("min_p", s.min_p, 0.0f, 1.0f);
        s.repeat_penalty = fl("repeat_penalty", s.repeat_penalty, 1.0f, 2.0f);
        s.repeat_last_n = (int) std::clamp<int64_t>(num(o, "repeat_last_n", s.repeat_last_n), 0, 1 << 16);
        s.presence_penalty = fl("presence_penalty", s.presence_penalty, 0.0f, 2.0f);
        s.frequency_penalty = fl("frequency_penalty", s.frequency_penalty, 0.0f, 2.0f);
        s.dry_multiplier = fl("dry_multiplier", s.dry_multiplier, 0.0f, 5.0f);
        s.dry_base = fl("dry_base", s.dry_base, 1.0f, 4.0f);
        s.dry_allowed_length = (int) std::clamp<int64_t>(num(o, "dry_allowed_length", s.dry_allowed_length), 1, 64);
        s.dry_last_n = (int) std::clamp<int64_t>(num(o, "dry_last_n", s.dry_last_n), -1, 1 << 16);
        s.seed = (uint32_t) std::clamp<int64_t>(num(o, "seed", s.seed), 0, 0xfffffffe);
    }
    if (threads <= 0) {
        long n = sysconf(_SC_NPROCESSORS_ONLN);
        threads = n > 0 ? (int) n : 4;
    }
    if (languages.empty()) { languages.push_back({"en", "good"}); }
    if (voices.empty()) { voices.push_back({"female", "*", false}); voices.push_back({"male", "*", false}); }
    return true;
}

bool Manifest::has(const std::string & c) const {
    return capabilities.empty() || std::find(capabilities.begin(), capabilities.end(), c) != capabilities.end();
}

bool Manifest::files_present(std::string & err) const {
    for (const std::string * p : {&text_model, &vision, &audio_in, &speech_out}) {
        if (!p->empty() && access(p->c_str(), R_OK) != 0) { err = "a model file is missing"; return false; }
    }
    return true;
}
