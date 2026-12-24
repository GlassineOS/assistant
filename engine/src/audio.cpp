// SPDX-License-Identifier: GPL-2.0-or-later
#include "audio.hpp"

#include <algorithm>
#include <cmath>
#include <map>
#include <sstream>
#include <vector>

std::string language_name(const std::string & code) {
    static const std::map<std::string, std::string> N = {
        {"ar", "Arabic"}, {"da", "Danish"}, {"de", "German"}, {"el", "Greek"}, {"en", "English"},
        {"en-gb", "English"}, {"es", "Spanish"}, {"fi", "Finnish"}, {"fr", "French"}, {"he", "Hebrew"},
        {"it", "Italian"}, {"ja", "Japanese"}, {"ko", "Korean"}, {"nl", "Dutch"}, {"pl", "Polish"},
        {"pt", "Portuguese"}, {"sv", "Swedish"}, {"tr", "Turkish"}, {"zh", "Chinese"}, {"ru", "Russian"},
        {"hi", "Hindi"}, {"id", "Indonesian"}, {"th", "Thai"}, {"vi", "Vietnamese"},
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

static uint32_t code_point(const std::string & s, size_t i, size_t n) {
    static const unsigned char LEAD[] = {0x7F, 0x7F, 0x1F, 0x0F, 0x07};
    uint32_t cp = (unsigned char) s[i] & LEAD[n];
    for (size_t k = 1; k < n && i + k < s.size(); k++) { cp = (cp << 6) | ((unsigned char) s[i + k] & 0x3F); }
    return cp;
}

std::string text_language(const std::string & text) {
    // words that are frequent in one language and rare or absent in the others
    static const std::vector<std::pair<const char *, const char *>> WORDS = {
        {"de", "der die das und ist nicht mit für auf den von zu sich auch als wird sind dem des ein eine einen einer im ich wir sie es bei nach oder aber wie wenn haben hat war kann"},
        {"en", "the and of to in is that it for with was on are be this by from at have has not you we they which or an as will can"},
        {"fr", "les des est une dans pour qui sur pas au avec sont du le et il elle nous vous ce cette aux par plus mais ou je était être"},
        {"es", "los las el del por con para una es se su al como más pero fue son está lo y este esta que ha muy también"},
        {"it", "il di che è della per una con del sono gli nel alla dei le non si anche più ma questo questa delle da ha lo al"},
        {"pt", "não uma os do da em para com que as dos por mais foi ao são também na no um das seu sua pelo pela você é ou"},
        {"nl", "het een van en de dat niet zijn op te voor met aan er ook maar bij wordt naar om worden deze heeft ik je"},
        {"pl", "się na jest nie w do że z to o jak ale po przez od dla oraz są był które który tym co"},
        {"sv", "och att det som en är på för av med den till inte har om ett jag var men från"},
        {"da", "og at det som en er på for af med den til ikke har om et jeg var men fra blev"},
        {"tr", "ve bir bu için ile da de çok olarak daha gibi olan ne kadar ama sonra değil en"},
        {"id", "yang dan di dengan untuk dari ini itu dalam tidak pada adalah akan ke oleh juga atau karena bisa saya"},
        {"vi", "của và là các không có được cho một trong những với người này đã để khi tôi đến như"},
    };
    std::map<std::string, size_t> script;
    size_t letters = 0;
    std::string latin;
    for (size_t i = 0; i < text.size();) {
        const size_t n = cp_len((unsigned char) text[i]);
        const uint32_t c = code_point(text, i, n);
        const bool ascii = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');
        const char * sc = (c >= 0x3040 && c <= 0x30FF) ? "ja" : (c >= 0xAC00 && c <= 0xD7AF) ? "ko" : (c >= 0x4E00 && c <= 0x9FFF) ? "zh"
                        : (c >= 0x0E00 && c <= 0x0E7F) ? "th" : (c >= 0x0600 && c <= 0x06FF) ? "ar" : (c >= 0x0900 && c <= 0x097F) ? "hi"
                        : (c >= 0x0400 && c <= 0x04FF) ? "ru" : (c >= 0x0370 && c <= 0x03FF) ? "el" : (c >= 0x0590 && c <= 0x05FF) ? "he" : nullptr;
        const bool word = ascii || (!sc && c >= 0xC0 && c != 0xD7 && c != 0xF7 && (c < 0x2000 || (c >= 0x1E00 && c < 0x1F00)));
        if (sc) { script[sc]++; letters++; latin += ' '; }
        else if (word) { letters++; if (ascii) { latin += (char) (c | 0x20); } else { latin.append(text, i, n); } }
        else { latin += ' '; }
        i += n;
    }
    if (script["ja"] * 10 >= letters && script["ja"] > 0) { return "ja"; }  // kana between Chinese characters
    for (auto & [l, k] : script) { if (k * 2 > letters && k >= 4) { return l; } }
    std::map<std::string, std::vector<size_t>> langs;  // word -> languages
    for (size_t l = 0; l < WORDS.size(); l++) {
        std::istringstream in(WORDS[l].second);
        for (std::string w; in >> w;) { langs[w].push_back(l); }
    }
    std::vector<size_t> hits(WORDS.size(), 0);
    std::istringstream in(latin);
    for (std::string w; in >> w;) {
        auto it = langs.find(w);
        if (it != langs.end()) { for (size_t l : it->second) { hits[l]++; } }
    }
    const size_t best = (size_t) (std::max_element(hits.begin(), hits.end()) - hits.begin());
    size_t second = 0;
    for (size_t l = 0; l < hits.size(); l++) { if (l != best) { second = std::max(second, hits[l]); } }
    // a wrong name would make the model translate: rather none
    return hits[best] >= 2 && hits[best] * 2 >= second * 3 ? WORDS[best].first : "";
}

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
