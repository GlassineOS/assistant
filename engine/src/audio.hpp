// SPDX-License-Identifier: GPL-2.0-or-later
#pragma once
#include <cstdint>
#include <string>
#include <vector>

// English name of a language code for the prompts ("de" -> "German"); an unknown code is returned as is.
std::string language_name(const std::string & code);

// Text cut into sentences for speech: at . ! ? and line breaks, short pieces joined to the next,
// long ones cut at a comma or a space.
std::vector<std::string> split_sentences(const std::string & text);

// float samples in [-1, 1] to little-endian signed 16-bit
std::vector<uint8_t> f32_to_s16le(const float * x, size_t n);

// complete UTF-8 characters at the front of s: the length of the part that does not end inside a character
size_t utf8_complete_prefix(const std::string & s);
