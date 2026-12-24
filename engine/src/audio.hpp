// SPDX-License-Identifier: GPL-2.0-or-later
#pragma once
#include <cstdint>
#include <string>
#include <vector>

// English name of a language code for the prompts ("de" -> "German"); an unknown code is returned as is.
std::string language_name(const std::string & code);
// The language a text is written in ("de"), or "" when that is not clear: from its script, or for Latin
// script from its most common short words. Knows the languages of text the model is made for.
std::string text_language(const std::string & text);

// Text cut into sentences for speech: at . ! ? and line breaks, short pieces joined to the next,
// long ones cut at a comma or a space.
std::vector<std::string> split_sentences(const std::string & text);

// For text that is still being written: the first sentence at the front of s that is certainly
// over (its end is followed by more text, it has at least 12 bytes), cut off s and put in out.
// Joins what split_sentences() would join. False while there is none.
bool take_sentence(std::string & s, std::string & out);

// float samples in [-1, 1] to little-endian signed 16-bit
std::vector<uint8_t> f32_to_s16le(const float * x, size_t n);

// characters (not bytes) of a UTF-8 string
size_t utf8_length(const std::string & s);

// complete UTF-8 characters at the front of s: the length of the part that does not end inside a character
size_t utf8_complete_prefix(const std::string & s);
