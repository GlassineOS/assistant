// SPDX-License-Identifier: GPL-2.0-or-later
// glassine-assistant-engine: the model engine behind the line contract of docs/engine.md.
//
//   glassine-assistant-engine [--manifest PATH] [--threads N] [--verbose]
//
// The manifest is, in this order: --manifest, the environment variable
// GLASSINE_ASSISTANT_MODEL_MANIFEST, /usr/share/glassine/assistant/model.json.
// Messages arrive on stdin, one JSON object per line; replies go to stdout, nothing else does
// (stdout is moved to a private descriptor at start, so a library that prints cannot break the
// line contract); logging goes to stderr.

#include "engine.hpp"

#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <iostream>
#include <string>
#include <unistd.h>

static void on_term(int) { _exit(0); }

int main(int argc, char ** argv) {
    std::string manifest_path;
    int threads = 0;
    bool verbose = false;
    if (const char * e = std::getenv("GLASSINE_ASSISTANT_MODEL_MANIFEST")) { manifest_path = e; }
    for (int i = 1; i < argc; i++) {
        std::string a = argv[i];
        if (a == "--manifest" && i + 1 < argc) { manifest_path = argv[++i]; }
        else if (a == "--threads" && i + 1 < argc) { threads = std::atoi(argv[++i]); }
        else if (a == "--verbose") { verbose = true; }
        else {
            std::fprintf(stderr, "glassine-assistant-engine: unknown argument %s\n", a.c_str());
            return 2;
        }
    }
    if (manifest_path.empty()) { manifest_path = "/usr/share/glassine/assistant/model.json"; }
    if (verbose) { setenv("GLASSINE_ENGINE_VERBOSE", "1", 1); }

    // the protocol gets its own descriptor; whatever else writes to fd 1 goes to the log
    int out_fd = dup(1);
    if (out_fd < 0 || dup2(2, 1) < 0) { std::fprintf(stderr, "cannot set up the output\n"); return 1; }
    FILE * out = fdopen(out_fd, "w");

    struct sigaction sa;
    std::memset(&sa, 0, sizeof sa);
    sa.sa_handler = on_term;
    sigaction(SIGTERM, &sa, nullptr);
    sigaction(SIGINT, &sa, nullptr);
    signal(SIGPIPE, SIG_IGN);

    Manifest m;
    std::string err;
    bool ok = m.load(manifest_path, err);
    if (ok && threads > 0) { m.threads = threads; }
    Engine engine(std::move(m), ok, err);

    std::string line;
    while (std::getline(std::cin, line)) {
        if (line.empty()) { continue; }
        json msg = json::parse(line, nullptr, false);
        json reply;
        if (!msg.is_object() || !msg.contains("id") || !msg["id"].is_number_integer()) {
            reply = {{"id", 0}, {"error", {{"code", "bad-request"}, {"message", "not a message"}}}};
        } else {
            reply = engine.handle(msg);
        }
        std::string s = reply.dump(-1, ' ', false, json::error_handler_t::replace);
        s += '\n';
        if (std::fwrite(s.data(), 1, s.size(), out) != s.size() || std::fflush(out) != 0) { return 0; }
    }
    return 0;  // stdin closed: leave, the memory goes with the process
}
