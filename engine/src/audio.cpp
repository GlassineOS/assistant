// SPDX-License-Identifier: GPL-2.0-or-later
#include "audio.hpp"

#include <algorithm>
#include <cmath>
#include <map>

std::string language_name(const std::string & code) {
    static const std::map<std::string, std::string> N = {
        {"ar", "Arabic"}, {"da", "Danish"}, {"de", "German"}, {"el", "Greek"}, {"en", "English"},
        {"en-gb", "English"}, {"es", "Spanish"}, {"fi", "Finnish"}, {"fr", "French"}, {"he", "Hebrew"},
        {"it", "Italian"}, {"ja", "Japanese"}, {"ko", "Korean"}, {"nl", "Dutch"}, {"pl", "Polish"},
        {"pt", "Portuguese"}, {"sv", "Swedish"}, {"tr", "Turkish"}, {"zh", "Chinese"}, {"ru", "Russian"},
    };
    std::string c = code;
    std::transform(c.begin(), c.end(), c.begin(), [](unsigned char ch) { return (char) std::tolower(ch); });
    auto it = N.find(c);
    if (it == N.end()) {
        auto dash = c.find_first_of("-_");
        if (dash != std::string::npos) { it = N.find(c.substr(0, dash)); }
    }
    return it == N.end() ? code : it->second;
}

static size_t cp_len(unsigned char c) { return c < 0x80 ? 1 : c >= 0xF0 ? 4 : c >= 0xE0 ? 3 : c >= 0xC0 ? 2 : 1; }

size_t utf8_complete_prefix(const std::string & s) {
    size_t n = s.size();
    // look back over at most 3 continuation bytes for a lead byte whose character is not complete
    for (size_t back = 1; back <= 4 && back <= n; back++) {
        unsigned char c = (unsigned char) s[n - back];
        if ((c & 0xC0) == 0x80) { continue; }  // continuation byte
        return cp_len(c) > back ? n - back : n;
    }
    return n;
}

static bool ends_sentence(const std::string & s, size_t i) {
    // s[i] is the last byte of a candidate end
    char c = s[i];
    if (c == '\n') { return true; }
    if (c == '.' || c == '!' || c == '?') { return i + 1 == s.size() || s[i + 1] == ' ' || s[i + 1] == '\n' || s[i + 1] == '"'; }
    // full-width . ! ? and the ellipsis are 3 bytes: E3 80 82, EF BC 81, EF BC 9F
    if (i >= 2) {
        std::string t = s.substr(i - 2, 3);
        return t == "\xE3\x80\x82" || t == "\xEF\xBC\x81" || t == "\xEF\xBC\x9F";
    }
    return false;
}

std::vector<std::string> split_sentences(const std::string & text) {
    std::vector<std::string> raw;
    std::string cur;
    for (size_t i = 0; i < text.size(); i++) {
        cur += text[i];
        if (ends_sentence(text, i)) { raw.push_back(cur); cur.clear(); }
    }
    raw.push_back(cur);
    auto trim = [](std::string s) {
        size_t a = s.find_first_not_of(" \t\r\n");
        size_t b = s.find_last_not_of(" \t\r\n");
        return a == std::string::npos ? std::string() : s.substr(a, b - a + 1);
    };
    std::vector<std::string> out;
    std::string pending;
    for (auto & r : raw) {
        std::string t = trim(r);
        if (t.empty()) { continue; }
        pending = pending.empty() ? t : pending + " " + t;
        if (pending.size() >= 12) { out.push_back(pending); pending.clear(); }
    }
    if (!pending.empty()) {
        if (!out.empty() && pending.size() < 12) { out.back() += " " + pending; } else { out.push_back(pending); }
    }
    // cut very long sentences at a comma or a space
    std::vector<std::string> res;
    for (auto & s : out) {
        while (s.size() > 300) {
            size_t k = s.rfind(',', 300);
            if (k == std::string::npos || k < 100) { k = s.rfind(' ', 300); }
            if (k == std::string::npos || k < 100) { k = 300; while (k < s.size() && (s[k] & 0xC0) == 0x80) { k++; } }
            res.push_back(trim(s.substr(0, k + 1)));
            s = trim(s.substr(k + 1));
        }
        if (!s.empty()) { res.push_back(s); }
    }
    return res;
}

bool take_sentence(std::string & s, std::string & out) {
    for (size_t i = 0; i + 1 < s.size(); i++) {
        if (!ends_sentence(s, i) || i + 1 < 12) { continue; }
        out = s.substr(0, i + 1);
        size_t k = i + 1;
        while (k < s.size() && (s[k] == ' ' || s[k] == '\n' || s[k] == '\t' || s[k] == '\r')) { k++; }
        s.erase(0, k);
        return true;
    }
    return false;
}

std::vector<uint8_t> f32_to_s16le(const float * x, size_t n) {
    std::vector<uint8_t> o(n * 2);
    for (size_t i = 0; i < n; i++) {
        float v = std::max(-1.0f, std::min(1.0f, x[i]));
        int16_t s = (int16_t) std::lrintf(v * 32767.0f);
        o[2 * i] = (uint8_t) (s & 255);
        o[2 * i + 1] = (uint8_t) ((s >> 8) & 255);
    }
    return o;
}

size_t utf8_length(const std::string & s) {
    size_t n = 0;
    for (unsigned char c : s) { if ((c & 0xC0) != 0x80) { n++; } }
    return n;
}
