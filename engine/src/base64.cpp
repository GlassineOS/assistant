// SPDX-License-Identifier: GPL-2.0-or-later
#include "base64.hpp"

static const char ALPHA[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

std::string b64_encode(const uint8_t * d, size_t n) {
    std::string o;
    o.reserve((n + 2) / 3 * 4);
    size_t i = 0;
    for (; i + 2 < n; i += 3) {
        uint32_t v = d[i] << 16 | d[i + 1] << 8 | d[i + 2];
        o += ALPHA[v >> 18 & 63]; o += ALPHA[v >> 12 & 63]; o += ALPHA[v >> 6 & 63]; o += ALPHA[v & 63];
    }
    if (i + 1 == n) {
        uint32_t v = d[i] << 16;
        o += ALPHA[v >> 18 & 63]; o += ALPHA[v >> 12 & 63]; o += "==";
    } else if (i + 2 == n) {
        uint32_t v = d[i] << 16 | d[i + 1] << 8;
        o += ALPHA[v >> 18 & 63]; o += ALPHA[v >> 12 & 63]; o += ALPHA[v >> 6 & 63]; o += '=';
    }
    return o;
}

bool b64_decode(const std::string & s, std::vector<uint8_t> & out) {
    static int8_t T[256];
    static bool init = false;
    if (!init) {
        for (auto & t : T) { t = -1; }
        for (int i = 0; i < 64; i++) { T[(uint8_t) ALPHA[i]] = (int8_t) i; }
        init = true;
    }
    out.clear();
    if (s.size() % 4 != 0) { return false; }
    out.reserve(s.size() / 4 * 3);
    for (size_t i = 0; i < s.size(); i += 4) {
        int pad = 0;
        uint32_t v = 0;
        for (int k = 0; k < 4; k++) {
            char c = s[i + k];
            if (c == '=') {
                if (i + 4 != s.size() || k < 2) { return false; }
                pad++;
                v <<= 6;
            } else {
                if (pad || T[(uint8_t) c] < 0) { return false; }
                v = v << 6 | (uint32_t) T[(uint8_t) c];
            }
        }
        out.push_back(v >> 16 & 255);
        if (pad < 2) { out.push_back(v >> 8 & 255); }
        if (pad < 1) { out.push_back(v & 255); }
    }
    return true;
}
