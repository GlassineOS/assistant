// SPDX-License-Identifier: GPL-2.0-or-later
// Tool calls as the model writes them (docs/engine.md, Tools):
//
//   <tool_call>
//   <function=add_event>
//   <parameter=title>
//   Dentist
//   </parameter>
//   </function>
//   </tool_call>
//
// The grammar what follows "<tool_call>" is held to (only offered tools, only declared arguments with
// values of their type), and the call read back from the text. No model code here: unit tested alone.
#pragma once
#include <nlohmann/json.hpp>
#include <cstdlib>
#include <string>

namespace toolcall {

using json = nlohmann::json;

inline const char * OPEN = "<tool_call>";
inline const char * CLOSE = "</tool_call>";

inline bool good_name(const std::string & s) {
    if (s.empty() || s.size() > 48 || s[0] < 'a' || s[0] > 'z') { return false; }
    for (char c : s) { if (!((c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '_')) { return false; } }
    return true;
}

// a tool as `begin` brings it: a name, a description, parameters of the declared subset (docs/tools.md)
inline bool good_tool(const json & t) {
    if (!t.is_object() || !t.contains("name") || !t["name"].is_string() || !good_name(t["name"].get<std::string>())) { return false; }
    if (!t.contains("description") || !t["description"].is_string()) { return false; }
    if (!t.contains("parameters")) { return true; }
    const json & p = t["parameters"];
    if (!p.is_object()) { return false; }
    if (!p.contains("properties")) { return true; }
    if (!p["properties"].is_object()) { return false; }
    for (const auto & it : p["properties"].items()) {
        if (!good_name(it.key()) || !it.value().is_object() || !it.value().contains("type") || !it.value()["type"].is_string()) { return false; }
        const std::string ty = it.value()["type"].get<std::string>();
        if (ty != "string" && ty != "integer" && ty != "number" && ty != "boolean") { return false; }
        if (it.value().contains("enum")) {
            const json & e = it.value()["enum"];
            if (ty != "string" || !e.is_array() || e.empty()) { return false; }
            for (const auto & v : e) { if (!v.is_string()) { return false; } }
        }
    }
    return true;
}

inline std::string literal(const std::string & s) {
    std::string o = "\"";
    for (char c : s) {
        if (c == '\n') { o += "\\n"; }
        else if (c == '"' || c == '\\') { o += '\\'; o += c; }
        else { o += c; }
    }
    return o + "\"";
}

// GBNF for what follows "<tool_call>"
inline std::string grammar(const json & tools) {
    std::string root, rules;
    int n = 0;
    for (const auto & t : tools) {
        const std::string name = t["name"].get<std::string>(), rule = "tool" + std::to_string(n++);
        root += (root.empty() ? "" : " | ") + rule;
        rules += rule + " ::= " + literal(name + ">\n");
        const json p = t.contains("parameters") ? t["parameters"] : json::object();
        const json props = p.contains("properties") ? p["properties"] : json::object();
        for (const auto & it : props.items()) {
            bool required = false;
            if (p.contains("required") && p["required"].is_array()) { for (const auto & r : p["required"]) { required = required || r == it.key(); } }
            const std::string ty = it.value()["type"].get<std::string>();
            std::string v = "text";
            if (it.value().contains("enum")) {
                v = "(";
                for (const auto & e : it.value()["enum"]) { v += (v.size() > 1 ? " | " : "") + literal(e.get<std::string>()); }
                v += ")";
            } else if (ty == "integer") { v = "integer"; }
            else if (ty == "number") { v = "number"; }
            else if (ty == "boolean") { v = "(\"true\" | \"false\")"; }
            const std::string one = literal("<parameter=" + it.key() + ">\n") + " " + v + " " + literal("\n</parameter>\n");
            rules += required ? " " + one : " (" + one + ")?";
        }
        rules += "\n";
    }
    return "root ::= \"\\n<function=\" (" + root + ") \"</function>\\n</tool_call>\"\n" + rules +
           "text ::= [^<\\n]+\ninteger ::= \"-\"? [0-9] [0-9]? [0-9]? [0-9]? [0-9]? [0-9]?\n"
           "number ::= integer (\".\" [0-9] [0-9]? [0-9]?)?\n";
}

// the call in `s` ("<tool_call>...</tool_call>"): {"name", "arguments"}, null when it is not one of `tools`
inline json parse(const std::string & s, const json & tools) {
    auto cut = [&](size_t from, const std::string & a, const std::string & b, std::string & out) -> size_t {
        const size_t i = s.find(a, from);
        if (i == std::string::npos) { return std::string::npos; }
        const size_t j = s.find(b, i + a.size());
        if (j == std::string::npos) { return std::string::npos; }
        out = s.substr(i + a.size(), j - i - a.size());
        return j + b.size();
    };
    std::string name;
    size_t at = cut(0, "<function=", ">", name);
    if (at == std::string::npos) { return nullptr; }
    const json * tool = nullptr;
    for (const auto & t : tools) { if (t["name"] == name) { tool = &t; } }
    if (!tool) { return nullptr; }
    const json props = tool->contains("parameters") && (*tool)["parameters"].contains("properties") ? (*tool)["parameters"]["properties"] : json::object();
    json args = json::object();
    for (;;) {
        std::string key, val;
        const size_t k = cut(at, "<parameter=", ">", key);
        if (k == std::string::npos) { break; }
        const size_t e = s.find("</parameter>", k);
        if (e == std::string::npos) { return nullptr; }
        val = s.substr(k, e - k);
        at = e;
        const size_t a = val.find_first_not_of(" \t\r\n"), b = val.find_last_not_of(" \t\r\n");
        val = a == std::string::npos ? "" : val.substr(a, b - a + 1);
        if (!props.contains(key)) { return nullptr; }
        const std::string ty = props[key]["type"].get<std::string>();
        char * end = nullptr;
        if (ty == "string") { args[key] = val; }
        else if (ty == "boolean") { if (val != "true" && val != "false") { return nullptr; } args[key] = val == "true"; }
        else if (ty == "integer") { const long long v = std::strtoll(val.c_str(), &end, 10); if (val.empty() || *end) { return nullptr; } args[key] = v; }
        else { const double v = std::strtod(val.c_str(), &end); if (val.empty() || *end) { return nullptr; } args[key] = v; }
    }
    return {{"name", name}, {"arguments", args}};
}

// what a tool returned is text: nothing in it may read as the model's own markup (a turn that ends, a
// message of someone else, a call)
inline std::string plain(std::string s) {
    for (const char * m : {"<|", "|>", "<tool_", "</tool_", "<function=", "<think", "</think"}) {
        const std::string k = m;
        for (size_t p = 0; (p = s.find(k, p)) != std::string::npos; p += 2) { s.insert(p + 1, " "); }
    }
    return s;
}

}  // namespace toolcall
