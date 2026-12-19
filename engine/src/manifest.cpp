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
