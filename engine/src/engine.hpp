// SPDX-License-Identifier: GPL-2.0-or-later
#pragma once
#include "manifest.hpp"

#include <nlohmann/json.hpp>

#include <memory>
#include <string>

using json = nlohmann::json;

struct EngineImpl;

// The engine of docs/engine.md: handle() takes one message of the front and returns its reply.
class Engine {
public:
    Engine(Manifest manifest, bool have_manifest, std::string manifest_error);
    ~Engine();
    json handle(const json & msg);

private:
    std::unique_ptr<EngineImpl> impl_;
};
