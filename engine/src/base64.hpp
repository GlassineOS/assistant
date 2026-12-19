// SPDX-License-Identifier: GPL-2.0-or-later
#pragma once
#include <cstdint>
#include <string>
#include <vector>

// RFC 4648 base64, padded. decode() returns false on a character outside the alphabet or a bad length.
std::string b64_encode(const uint8_t * data, size_t n);
bool b64_decode(const std::string & s, std::vector<uint8_t> & out);
