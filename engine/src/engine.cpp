// SPDX-License-Identifier: GPL-2.0-or-later
#include "toolcall.hpp"
#include "engine.hpp"

#include "audio.hpp"
#include "base64.hpp"
#include "playout.hpp"

#include "chat.h"
#include "ggml-backend.h"
#include "ggml-cpu.h"
#include "common.h"
#include "llama.h"
#include "log.h"
#include "mtmd-helper.h"
#include "mtmd.h"
#include "ngram-map.h"
#include "sampling.h"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <deque>
#include <functional>
#include <map>
#include <optional>
#include <mutex>
#include <set>
#include <thread>
#include <sched.h>
#include <unistd.h>

namespace {
// ggml's thread pool belongs to the CPU backend; when the backend is loaded at run time
// (ENGINE_BACKEND_DL) its functions are found through the backend's registry, not linked.
ggml_threadpool_t cpu_pool_new(ggml_threadpool_params * p) {
#ifdef ENGINE_BACKEND_DL
    ggml_backend_reg_t reg = ggml_backend_reg_by_name("CPU");
    auto * fn = reg ? (ggml_threadpool_t (*)(ggml_threadpool_params *)) ggml_backend_reg_get_proc_address(reg, "ggml_threadpool_new") : nullptr;
    return fn ? fn(p) : nullptr;
#else
    return ggml_threadpool_new(p);
#endif
}
void cpu_pool_free(ggml_threadpool_t t) {
#ifdef ENGINE_BACKEND_DL
    ggml_backend_reg_t reg = ggml_backend_reg_by_name("CPU");
    auto * fn = reg ? (void (*)(ggml_threadpool_t)) ggml_backend_reg_get_proc_address(reg, "ggml_threadpool_free") : nullptr;
    if (fn) { fn(t); }
#else
    ggml_threadpool_free(t);
#endif
}
#ifdef ENGINE_BACKEND_DL
// which CPU backend was picked, on stderr (the instruction sets it was built for and the processor has)
void log_cpu_features() {
    ggml_backend_reg_t reg = ggml_backend_reg_by_name("CPU");
    if (!reg) { fprintf(stderr, "engine: no CPU backend was loaded\n"); return; }
    auto * fn = (ggml_backend_feature * (*)(ggml_backend_reg_t)) ggml_backend_reg_get_proc_address(reg, "ggml_backend_get_features");
    if (!fn) { return; }
    std::string f;
    for (ggml_backend_feature * x = fn(reg); x && x->name; x++) {
        if (std::string(x->value) == "1") { f += std::string(" ") + x->name; }
    }
    fprintf(stderr, "engine: CPU backend features:%s\n", f.c_str());
}
// the directory of the running program (where the backends are installed)
std::string engine_dir() {
    char b[4096];
    ssize_t n = readlink("/proc/self/exe", b, sizeof b - 1);
    if (n <= 0) { return "."; }
    std::string s(b, (size_t) n);
    size_t k = s.rfind('/');
    return k == std::string::npos ? "." : s.substr(0, k);
}
#endif
}  // namespace


using Clock = std::chrono::steady_clock;
static double ms_since(Clock::time_point t) { return std::chrono::duration<double, std::milli>(Clock::now() - t).count(); }
// the engine's own clock, for the playback model of the speech (milliseconds since the first call)
static double now_ms() { static const Clock::time_point t0 = Clock::now(); return ms_since(t0); }

static bool verbose() { static bool v = std::getenv("GLASSINE_ENGINE_VERBOSE") != nullptr; return v; }
#define VLOG(...) do { if (verbose()) { std::fprintf(stderr, "engine: " __VA_ARGS__); std::fputc('\n', stderr); } } while (0)

static void llama_log(enum ggml_log_level level, const char * text, void *) {
    if (verbose() || level == GGML_LOG_LEVEL_ERROR) { std::fputs(text, stderr); }
}

struct EngineError {
    std::string code, message;
};

static json err_reply(int64_t id, const std::string & code, const std::string & message) {
    return {{"id", id}, {"error", {{"code", code}, {"message", message}}}};
}

// one decoded piece of binary input
struct Blob {
    std::string format;
    int rate = 0;
    std::vector<uint8_t> data;
};

struct Slot {
    bool busy = false;          // a request is working in it
    std::string conv;           // the conversation it keeps, empty = none
    std::vector<common_chat_msg> history;  // turns of the conversation, without the system message
    std::string kv_text;        // the prompt text the sequence holds (what the model has seen)
    llama_pos n_past = 0;
    uint64_t last_use = 0;
    bool drop_when_free = false;
};

enum class St { New, Prefill, Generate, Mixed, Speak, Finished };

struct Request {
    std::string id, cap, conv, instruction;
    json tools = json::array();       // what the model may call (docs/engine.md, Tools)
    bool may_call = false;            // false: the tools are named, none is called any more
    bool tool_result = false;         // this turn brings what a tool returned, not the person's words
    std::string tool_name;
    std::string call_text;            // the call as the model writes it, from "<tool_call>" on
    bool call_done = false;
    json options = json::object(), bounds = json::object();
    std::string text;
    std::vector<Blob> images;
    Blob audio;                       // transcribe / answer audio; a stream accumulates here
    bool has_audio = false;
    bool stream = false, last_seen = false;
    int slot = -1;
    St st = St::New;
    std::atomic<bool> cancelled{false};

    // prompt
    std::vector<common_chat_msg> msgs;   // system (if any) and the user turn, history is added from the slot
    common_chat_msg user_msg;
    std::string full_prompt;
    int n_prompt_tokens = 0;
    double prefill_ms = 0;

    // job result
    std::optional<EngineError> job_err;
    std::deque<json> job_pieces;      // audio pieces made by a speech job (guarded by EngineImpl::mu), taken by step
    bool job_stop_speech = false;

    // generation
    common_sampler * smpl = nullptr;
    llama_token pending = LLAMA_TOKEN_NULL;
    std::string reply, held, tagbuf;
    bool at_start = true;
    int n_gen = 0;
    // drafting (n-gram over the request's own tokens; only fix and rewrite, text only)
    bool draft = false;
    std::vector<llama_token> hist;    // the prompt and the tokens decoded so far, not the pending one
    int n_drafted = 0, n_accepted = 0;
    size_t chars_out = 0, max_chars = 0;
    double gen_ms = 0;
    std::string reason = "finished";

    // speech
    bool speak = false;
    std::string voice, lang;
    std::vector<std::string> sentences;
    size_t next_sentence = 0;
    double seconds_out = 0, max_seconds = 0;
    playout::Clock clock;             // when what was sent will have played (the speech job and the mixed answer)

    // a mixed answer (text and speech from one generation): the text is out as it is written; the
    // speech of a sentence is held back until the rest of it is sure to arrive in time (playout.hpp)
    struct Sentence { double chars; bool complete; std::string text; };
    bool mixed = false;
    std::string gen_tail;             // the end of the prompt ("<|im_start|>assistant\n"): the speech pipeline reads it
    std::vector<float> h_state;       // the hidden state the next audio frame is made from
    bool text_done = false;           // all of the text is written
    int text_run = 0;                 // text tokens in a row (the speech ended when the text goes on for more than a block)
    bool audio_ended = false;         // the model stopped speaking before it stopped writing
    bool runaway = false;             // the model did not end its speech (stopped by the engine)
    int frames_at_text = 0;           // speech frames made when the last text token came
    std::string open_text;            // text after the last complete sentence
    std::deque<Sentence> text_sentences;  // sentences written whose speech has not been sent
    std::vector<float> pcm_held;      // audio made and not sent (the current sentence, then what follows it)
    size_t sent_in_seg = 0;           // samples per channel of the current sentence sent already
    bool seg_started = false;
    int mix_frames = 0;               // audio frames made
    double mix_t0 = 0;                // when the generation began (now_ms)
    double mix_first_text = -1, mix_first_audio = -1;
    int rate = 0, channels = 1;
    double mix_chars = 0;             // characters of text in all
    std::string mix_trace;            // T per text token, A per audio frame (the verbose log)

    ~Request() { if (smpl) { common_sampler_free(smpl); } }
};

// The model writes its (empty) thinking as literal tags: they are not part of the answer. Tags are
// removed wherever they come, also when split across tokens; the answer starts at its first word.
static std::string filter_tags(Request & r, const std::string & in, bool final_) {
    static const std::string OPEN = "<think>", CLOSE = "</think>";
    r.tagbuf += in;
    std::string out;
    while (!r.tagbuf.empty()) {
        size_t p = r.tagbuf.find('<');
        if (p == std::string::npos) { out += r.tagbuf; r.tagbuf.clear(); break; }
        out += r.tagbuf.substr(0, p);
        r.tagbuf.erase(0, p);
        if (r.tagbuf.compare(0, OPEN.size(), OPEN) == 0) { r.tagbuf.erase(0, OPEN.size()); }
        else if (r.tagbuf.compare(0, CLOSE.size(), CLOSE) == 0) { r.tagbuf.erase(0, CLOSE.size()); }
        else if (!final_ && (OPEN.compare(0, r.tagbuf.size(), r.tagbuf) == 0 || CLOSE.compare(0, r.tagbuf.size(), r.tagbuf) == 0)) { break; }
        else { out += '<'; r.tagbuf.erase(0, 1); }
    }
    if (r.at_start) {
        size_t a = out.find_first_not_of(" \t\r\n");
        out = a == std::string::npos ? std::string() : out.substr(a);
        if (!out.empty()) { r.at_start = false; }
    }
    return out;
}

struct EngineImpl {
    Manifest mf;
    bool have_manifest;
    std::string manifest_error;
    bool loaded = false;

    llama_model * model = nullptr;
    llama_context * lctx = nullptr;
    llama_context * lctx_tts = nullptr;
    ggml_threadpool_t pool = nullptr;  // shared by the text and speech contexts (one job runs at a time)
    mtmd_context * mc_vision = nullptr, * mc_audio = nullptr, * mc_speech = nullptr;
    common_chat_templates_ptr tmpls;
    mtmd_helper::gen_audio gen;
    mtmd_helper::gen_audio gen_mix;   // the same pipeline on the text context: answers that speak while they are written
    llama_token tok_text_end = LLAMA_TOKEN_NULL;
    std::vector<llama_token> switch_tokens;   // the model's text/speech switching tokens: never in an answer that only writes
    llama_token tool_token = LLAMA_TOKEN_NULL; // opens a tool call: never sampled unless the request offers tools
    playout::Calibration calib;
    common_sampler * tts_smpl = nullptr;
    const llama_vocab * vocab = nullptr;
    int n_slots = 0;
    std::vector<Slot> slots;
    uint64_t tick = 0;
    std::atomic<bool> abort_flag{false};

    std::map<std::string, std::shared_ptr<Request>> reqs;
    std::vector<std::string> dropped;

    // the one background job (prefill, speech): compute that cannot be cut into steps
    std::thread worker;
    std::shared_ptr<Request> job_req;
    bool job_active = false;
    std::mutex mu;
    std::condition_variable cv;
    bool job_finished = false;

    EngineImpl(Manifest m, bool ok, std::string e) : mf(std::move(m)), have_manifest(ok), manifest_error(std::move(e)) {
        calib = playout::Calibration(mf.speech_ms_per_frame, mf.speech_frames_per_char);
        if (have_manifest) {
            // an encoder that is not there is a capability that is not offered
            for (std::string * p : {&mf.vision, &mf.audio_in, &mf.speech_out}) {
                if (!p->empty() && access(p->c_str(), R_OK) != 0) { p->clear(); }
            }
        }
    }
    ~EngineImpl() {
        abort_flag = true;
        if (worker.joinable()) { worker.join(); }
        reqs.clear();
        if (tts_smpl) { common_sampler_free(tts_smpl); }
        gen.ctx.reset();
        if (mc_vision) { mtmd_free(mc_vision); }
        if (mc_audio) { mtmd_free(mc_audio); }
        if (mc_speech) { mtmd_free(mc_speech); }
        if (lctx_tts) { llama_free(lctx_tts); }
        if (lctx) { llama_free(lctx); }
        if (pool) { cpu_pool_free(pool); }
        if (model) { llama_model_free(model); }
    }

    bool offers(const std::string & cap) const {
        if (!have_manifest || !mf.has(cap)) { return false; }
        if (cap == "answer" || cap == "transform") { return true; }
        if (cap == "transcribe") { return !mf.audio_in.empty(); }
        if (cap == "describe") { return !mf.vision.empty(); }
        if (cap == "speak") { return !mf.speech_out.empty(); }
        return false;
    }

    // ---- hello / load -------------------------------------------------------------------

    json hello(int64_t id) {
        std::string err;
        if (!have_manifest) { return err_reply(id, "no-model", manifest_error); }
        if (access(mf.text_model.c_str(), R_OK) != 0) { return err_reply(id, "no-model", "the model file is missing"); }
        json caps = json::array();
        auto add = [&](const char * n, json in, json out) { caps.push_back({{"name", n}, {"inputs", in}, {"outputs", out}}); };
        if (offers("answer")) {
            json in = {"text"}, out = {"text"};
            if (!mf.vision.empty()) { in.push_back("image"); }
            if (!mf.audio_in.empty()) { in.push_back("audio"); }
            if (!mf.speech_out.empty()) { out.push_back("audio"); }
            add("answer", in, out);
        }
        if (offers("transform")) { add("transform", {"text"}, {"text"}); }
        if (offers("transcribe")) { add("transcribe", {"audio"}, {"text"}); }
        if (offers("speak")) { add("speak", {"text"}, {"audio"}); }
        if (offers("describe")) { add("describe", {"image", "text"}, {"text"}); }
        json langs = json::array(), voices = json::array();
        for (auto & l : mf.languages) { langs.push_back({{"code", l.code}, {"quality", l.quality}}); }
        if (offers("speak") || offers("answer")) {
            for (auto & v : mf.voices) { voices.push_back({{"id", v.id}, {"language", v.language}, {"fast", v.fast}}); }
        }
        if (!offers("speak")) { voices = json::array(); }
        json r = {{"id", id}, {"ok", true}, {"version", 1}, {"capabilities", caps}, {"languages", langs},
                  {"voices", voices}, {"max_request_bytes", mf.max_request_bytes}, {"max_parallel", mf.max_parallel},
                  {"max_step_ms", mf.max_step_ms}};
        if (mf.memory_bytes) { r["memory_bytes"] = mf.memory_bytes; }
        if (offers("answer")) { r["tools"] = true; }
        return r;
    }

    // the cores this process may run on
    static int available_cores() {
        cpu_set_t set;
        CPU_ZERO(&set);
        if (sched_getaffinity(0, sizeof(set), &set) == 0 && CPU_COUNT(&set) > 0) { return CPU_COUNT(&set); }
        long n = sysconf(_SC_NPROCESSORS_ONLN);
        return n > 0 ? (int) n : 1;
    }

    json load(int64_t id) {
        if (!have_manifest) { return err_reply(id, "no-model", manifest_error); }
        if (loaded) { return {{"id", id}, {"ok", true}}; }
        if (access(mf.text_model.c_str(), R_OK) != 0) { return err_reply(id, "no-model", "the model file is missing"); }
        auto t0 = Clock::now();
        llama_log_set(llama_log, nullptr);
        mtmd_helper_log_set(llama_log, nullptr);
#ifdef ENGINE_BACKEND_DL
        // the CPU backend of the best instruction set: the libggml-cpu-*.so beside the engine
        ggml_backend_load_all_from_path(engine_dir().c_str());
        log_cpu_features();
#endif
        llama_backend_init();

        llama_model_params mp = llama_model_default_params();
        model = llama_model_load_from_file(mf.text_model.c_str(), mp);
        if (!model) { return err_reply(id, "failed", "the model did not load"); }
        vocab = llama_model_get_vocab(model);
        switch_tokens.clear();
        for (const char * s : {"<|mixed_start|>", "<|mixed_end|>", "<|text_start|>", "<|text_end|>"}) {
            const std::vector<llama_token> t = common_tokenize(vocab, s, false, true);
            if (t.size() == 1) { switch_tokens.push_back(t[0]); }
        }
        tool_token = LLAMA_TOKEN_NULL;
        const std::vector<llama_token> tool = common_tokenize(vocab, "<tool_call>", false, true);
        if (tool.size() == 1) { tool_token = tool[0]; }

        n_slots = mf.max_parallel + mf.max_conversations;
        slots.assign(n_slots, Slot());
        llama_context_params cp = llama_context_default_params();
        cp.n_ctx = (uint32_t) (n_slots * mf.context_tokens);
        cp.n_batch = 512;
        cp.n_ubatch = 512;
        cp.n_seq_max = (uint32_t) n_slots;
        cp.n_threads = mf.threads;
        cp.n_threads_batch = mf.threads;
        cp.kv_unified = false;
        prefixes.clear();
        prefix_ok = !std::getenv("GLASSINE_ENGINE_NO_PREFIX");
        // drafting for fix and rewrite: the recurrent layers keep snapshots to roll back a rejected draft
        draft_ok = !std::getenv("GLASSINE_ENGINE_NO_DRAFT");
        if (draft_ok) { cp.n_rs_seq = DRAFT_MAX; }
        cp.embeddings = !mf.speech_out.empty() && mf.speech_mixed;  // the speech of a mixed answer is made from the hidden states of this context
        lctx = llama_init_from_model(model, cp);
        if (!lctx) { return err_reply(id, "out-of-memory", "no context"); }
        if (draft_ok) {
            // a rejected draft is cut out of the sequence: the context must be able to do that
            const auto rm = common_context_can_seq_rm(lctx);
            draft_ok = rm == COMMON_CONTEXT_SEQ_RM_TYPE_PART || rm == COMMON_CONTEXT_SEQ_RM_TYPE_RS;
            llama_memory_clear(llama_get_memory(lctx), true);
            VLOG("drafting for fix and rewrite: %s", draft_ok ? "on" : "off (the context cannot drop tokens)");
        }
        // without a pool ggml starts and joins its threads on every graph compute (a token, a frame);
        // one pool kept for the engine's life, like llama-cli and llama-tts keep theirs
        if (mf.threadpool) {
            ggml_threadpool_params tpp = ggml_threadpool_params_default(mf.threads);
            tpp.poll = mf.poll;
            pool = cpu_pool_new(&tpp);
            if (pool) { llama_attach_threadpool(lctx, pool, nullptr); }
        }
        llama_set_abort_callback(lctx, [](void * p) { return ((std::atomic<bool> *) p)->load(); }, &abort_flag);

        tmpls = common_chat_templates_init(model, "");
        if (!tmpls) { return err_reply(id, "failed", "the model has no chat template"); }

        mtmd_context_params mp2 = mtmd_context_params_default();
        mp2.use_gpu = false;
        mp2.n_threads = mf.threads;
        mp2.warmup = false;
        mp2.print_timings = false;
        if (mf.image_max_tokens > 0) { mp2.image_max_tokens = mf.image_max_tokens; }
        auto init_enc = [&](const std::string & path, mtmd_context *& out) -> bool {
            if (path.empty()) { return true; }
            out = mtmd_init_from_file(path.c_str(), model, mp2);
            return out != nullptr;
        };
        if (!init_enc(mf.vision, mc_vision) || !init_enc(mf.audio_in, mc_audio)) {
            return err_reply(id, "failed", "an encoder did not load");
        }
        if (!mf.speech_out.empty()) {
            if (!init_enc(mf.speech_out, mc_speech) || mtmd_gen_audio_get_info(mc_speech).type == MTMD_GEN_AUDIO_TYPE_NONE) {
                return err_reply(id, "failed", "the voice file did not load");
            }
            llama_context_params tp = llama_context_default_params();
            tp.n_ctx = 2048;
            tp.n_batch = 512;
            tp.n_ubatch = 512;
            tp.n_seq_max = 1;
            tp.n_threads = mf.threads;
            tp.n_threads_batch = mf.threads;
            tp.embeddings = true;
            lctx_tts = llama_init_from_model(model, tp);
            if (!lctx_tts) { return err_reply(id, "out-of-memory", "no speech context"); }
            llama_set_abort_callback(lctx_tts, [](void * p) { return ((std::atomic<bool> *) p)->load(); }, &abort_flag);
            if (pool) { llama_attach_threadpool(lctx_tts, pool, nullptr); }
            gen.init(lctx_tts, mc_speech);
            if (!gen.valid()) { return err_reply(id, "failed", "the speech pipeline did not start"); }
            // ggml's pools spin at their barriers: a second group of compute threads next to the backbone's
            // is only safe on cores the backbone does not use (else both stall behind descheduled threads)
            int codec_threads = mf.speech_codec_threads;
            const int cores = available_cores();
            if (codec_threads < 0) { codec_threads = std::clamp(cores - mf.threads, 0, 2); }
            else if (codec_threads > 0 && mf.threads + codec_threads > cores) {
                VLOG("speech_codec_threads %d + threads %d > %d cores: the codec runs in turn", codec_threads, mf.threads, cores);
                codec_threads = 0;
            }
            gen.set_codec_threads(codec_threads);
            gen.set_passes(mf.speech_passes);
            if (mf.speech_mixed) {
                gen_mix.init(lctx, mc_speech);
                const std::vector<llama_token> te = common_tokenize(vocab, "<|text_end|>", false, true);
                if (!gen_mix.valid() || te.size() != 1) {
                    VLOG("mixed answers: the speech pipeline does not run on the text context, answers speak after the text");
                    gen_mix.ctx.reset();
                } else {
                    tok_text_end = te[0];
                    gen_mix.set_codec_threads(codec_threads);
                    gen_mix.set_passes(mf.speech_passes);
                }
            }
            VLOG("speech codec: %s, %d cores", codec_threads > 0 ? "own thread" : "in turn with the backbone", cores);
            common_params_sampling sp;
            if (mf.speech_seed >= 0) { sp.seed = (uint32_t) mf.speech_seed; }
            tts_smpl = common_sampler_init(model, sp);
        }
        loaded = true;
        VLOG("loaded in %.0f ms: %d slots x %d tokens, %d threads, vision=%d audio=%d speech=%d", ms_since(t0), n_slots,
             mf.context_tokens, mf.threads, mc_vision != nullptr, mc_audio != nullptr, mc_speech != nullptr);
        return {{"id", id}, {"ok", true}};
    }

    // ---- slots --------------------------------------------------------------------------

    void clear_seq(int s) {
        llama_memory_seq_rm(llama_get_memory(lctx), s, -1, -1);
        Slot & sl = slots[s];
        sl.history.clear();
        sl.kv_text.clear();
        sl.n_past = 0;
    }

    // ---- the instruction cache -----------------------------------------------------------

    // The fixed start of a prompt (the instruction, up to the person's text) is the same for every request of
    // a kind. Its state is kept after the first one, so later requests do not read it again.
    struct Prefix {
        std::vector<llama_token> toks;
        std::vector<uint8_t> state;
        uint64_t last_use = 0;
    };
    static constexpr size_t PREFIX_MIN = 8;    // tokens; shorter ones are not worth a copy
    static constexpr size_t PREFIX_KEEP = 8;   // instructions kept (least recently used goes first)
    std::vector<Prefix> prefixes;
    bool prefix_ok = false;

    // Fills an empty sequence with the first n tokens of toks, from the cache or by reading them (then they are
    // kept). Returns the tokens the sequence holds now: n, or 0 if there is nothing to gain or it failed.
    size_t use_prefix(const std::vector<llama_token> & toks, size_t n, int seq) {
        if (!prefix_ok || n < PREFIX_MIN || n >= toks.size()) { return 0; }
        for (auto it = prefixes.begin(); it != prefixes.end(); ++it) {
            if (it->toks.size() != n || !std::equal(it->toks.begin(), it->toks.end(), toks.begin())) { continue; }
            if (llama_state_seq_set_data(lctx, it->state.data(), it->state.size(), seq) == it->state.size()) {
                it->last_use = ++tick;
                VLOG("instruction of %zu tokens from the cache", n);
                return n;
            }
            llama_memory_seq_rm(llama_get_memory(lctx), seq, -1, -1);
            prefixes.erase(it);
            return 0;
        }
        llama_pos at = 0;
        const std::vector<llama_token> head(toks.begin(), toks.begin() + (std::ptrdiff_t) n);
        if (decode_tokens(head, seq, at, false) != 0) {
            llama_memory_seq_rm(llama_get_memory(lctx), seq, -1, -1);
            return 0;
        }
        Prefix p;
        p.toks = head;
        p.state.resize(llama_state_seq_get_size(lctx, seq));
        const size_t got = llama_state_seq_get_data(lctx, p.state.data(), p.state.size(), seq);
        if (got > 0 && got <= p.state.size()) {
            p.state.resize(got);
            p.last_use = ++tick;
            if (prefixes.size() >= PREFIX_KEEP) {
                prefixes.erase(std::min_element(prefixes.begin(), prefixes.end(),
                        [](const Prefix & a, const Prefix & b) { return a.last_use < b.last_use; }));
            }
            VLOG("instruction of %zu tokens kept (%zu bytes)", n, got);
            prefixes.push_back(std::move(p));
        }
        return n;
    }

    void forget_conversation(int s, bool report) {
        Slot & sl = slots[s];
        if (report && !sl.conv.empty()) { dropped.push_back(sl.conv); }
        sl.conv.clear();
        clear_seq(s);
    }

    // a slot for a request: its conversation's, a free one, or the least recently used idle conversation's
    int acquire_slot(const std::string & conv) {
        if (!conv.empty()) {
            for (int i = 0; i < n_slots; i++) {
                if (slots[i].conv == conv) { return slots[i].busy ? -2 : i; }
            }
        }
        int best = -1;
        for (int i = 0; i < n_slots; i++) {
            if (!slots[i].busy && slots[i].conv.empty()) { return i; }
        }
        for (int i = 0; i < n_slots; i++) {
            if (!slots[i].busy && (best < 0 || slots[i].last_use < slots[best].last_use)) { best = i; }
        }
        if (best >= 0) { forget_conversation(best, true); }
        return best;
    }

    void release_slot(Request & r, bool keep_conversation) {
        if (r.slot < 0) { return; }
        Slot & sl = slots[r.slot];
        sl.busy = false;
        sl.last_use = ++tick;
        if (!keep_conversation || r.conv.empty() || sl.drop_when_free || sl.conv != r.conv) {
            sl.drop_when_free = false;
            sl.conv.clear();
            clear_seq(r.slot);
        }
        r.slot = -1;
    }

    // ---- jobs ---------------------------------------------------------------------------

    void start_job(std::shared_ptr<Request> r, std::function<void()> fn) {
        if (worker.joinable()) { worker.join(); }
        {
            std::lock_guard<std::mutex> g(mu);
            job_active = true;
            job_finished = false;
            job_req = r;
        }
        worker = std::thread([this, fn = std::move(fn)]() {
            try { fn(); } catch (const EngineError & e) {
                std::lock_guard<std::mutex> g(mu);
                if (job_req) { job_req->job_err = e; }
            } catch (const std::exception & e) {
                std::lock_guard<std::mutex> g(mu);
                if (job_req) { job_req->job_err = EngineError{"failed", e.what()}; }
            }
            std::lock_guard<std::mutex> g(mu);
            job_finished = true;
            cv.notify_all();
        });
    }

    // waits up to ms for the job to end; true when it has
    // (or, with r, until a speech job of r has a piece ready)
    bool wait_job(int ms, const Request * r = nullptr) {
        std::unique_lock<std::mutex> g(mu);
        cv.wait_for(g, std::chrono::milliseconds(ms), [&] { return job_finished || (r && !r->job_pieces.empty()); });
        return job_finished;
    }

    // moves the pieces a speech job has made to pieces; true when there were any
    bool take_pieces(Request & r, json & pieces) {
        std::lock_guard<std::mutex> g(mu);
        const bool any = !r.job_pieces.empty();
        for (auto & p : r.job_pieces) { pieces.push_back(std::move(p)); }
        r.job_pieces.clear();
        return any;
    }

    // joins a finished job; for a request that was stopped meanwhile, cleans up after it
    void reap() {
        bool fin;
        { std::lock_guard<std::mutex> g(mu); fin = job_active && job_finished; }
        if (!fin) { return; }
        worker.join();
        std::shared_ptr<Request> r;
        { std::lock_guard<std::mutex> g(mu); r = job_req; job_req.reset(); job_active = false; }
        abort_flag = false;
        if (r && r->cancelled) { finish_cancelled(*r, true); }
    }

    // a stopped request: let go of what it held. A conversation turn that never finished leaves
    // the sequence in an unknown state (the recurrent layers cannot be rolled back), so the
    // conversation is given up and reported.
    void finish_cancelled(Request & r, bool job_was_running) {
        if (r.slot >= 0) {
            bool keep = false;
            if (!r.conv.empty()) {
                if ((r.st == St::Generate || r.st == St::Mixed) && !job_was_running) {
                    // every token the app saw is in the sequence: the turn up to there is history
                    Slot & sl = slots[r.slot];
                    common_chat_msg a;
                    a.role = "assistant";
                    a.content = r.reply + r.call_text;
                    sl.history.push_back(r.user_msg);
                    sl.history.push_back(a);
                    if (r.mixed) { forget_kv(sl, r.slot); } else { sl.kv_text = r.full_prompt + r.reply + r.call_text; }
                    keep = true;
                } else {
                    dropped.push_back(r.conv);
                }
            }
            if (!keep) { slots[r.slot].conv.clear(); }
            release_slot(r, keep);
        }
        r.st = St::Finished;
    }

    // ---- begin --------------------------------------------------------------------------

    static bool get_blob(const json & o, Blob & b, bool need_data, std::string & why) {
        if (!o.is_object()) { why = "not an object"; return false; }
        b.format = o.value("format", std::string());
        b.rate = o.contains("rate") && o["rate"].is_number_integer() ? o["rate"].get<int>() : 0;
        if (b.format.empty()) { why = "no format"; return false; }
        if (need_data) {
            if (!o.contains("data") || !o["data"].is_string() || !b64_decode(o["data"].get_ref<const std::string &>(), b.data) || b.data.empty()) {
                why = "no valid data";
                return false;
            }
        }
        return true;
    }

    json begin(int64_t id, const json & m) {
        if (!loaded) { return err_reply(id, "no-model", "not loaded"); }
        if (!m.contains("request") || !m["request"].is_string() || !m.contains("capability") || !m["capability"].is_string()) {
            return err_reply(id, "bad-request", "request and capability are needed");
        }
        auto r = std::make_shared<Request>();
        r->id = m["request"];
        r->cap = m["capability"];
        if (reqs.count(r->id)) { return err_reply(id, "bad-request", "request exists"); }
        if ((int) reqs.size() >= mf.max_parallel) { return err_reply(id, "busy", "too many requests"); }
        if (!offers(r->cap)) { return err_reply(id, "unsupported", "capability"); }
        json in = m.value("input", json::object());
        if (!in.is_object()) { return err_reply(id, "bad-request", "input"); }
        r->options = m.contains("options") && m["options"].is_object() ? m["options"] : json::object();
        r->bounds = m.contains("bounds") && m["bounds"].is_object() ? m["bounds"] : json::object();
        r->stream = m.value("stream", false);
        r->conv = m.contains("conversation") && m["conversation"].is_string() ? m["conversation"].get<std::string>() : "";
        r->instruction = m.contains("instruction") && m["instruction"].is_string() ? m["instruction"].get<std::string>() : "";
        if (r->bounds.contains("max_chars") && r->bounds["max_chars"].is_number()) { r->max_chars = (size_t) r->bounds["max_chars"].get<double>(); }
        if (r->bounds.contains("max_seconds") && r->bounds["max_seconds"].is_number()) { r->max_seconds = r->bounds["max_seconds"].get<double>(); }
        if (in.contains("text") && in["text"].is_string()) { r->text = in["text"]; }
        std::string why;
        auto bad = [&](const std::string & w) { return err_reply(id, "bad-request", w); };
        if (m.contains("tools") && r->cap == "answer") {
            if (!m["tools"].is_array()) { return bad("tools"); }
            for (auto & t : m["tools"]) { if (!toolcall::good_tool(t)) { return bad("tools"); } }
            r->tools = m["tools"];
            r->may_call = !r->tools.empty() && m.value("call", true) && tool_token != LLAMA_TOKEN_NULL;
        }
        if (in.contains("tool_result") && r->cap == "answer") {
            const json & t = in["tool_result"];
            if (!t.is_object() || !t.contains("name") || !t["name"].is_string() || !t.contains("text") || !t["text"].is_string()) { return bad("tool_result"); }
            r->tool_result = true;
            r->tool_name = t["name"];
            r->text = toolcall::plain(t["text"].get<std::string>());
            if (r->text.empty()) { r->text = "(nothing)"; }
        }

        if (r->cap == "answer" || r->cap == "describe" || r->cap == "transcribe") {
            if (r->cap == "answer" && in.contains("images")) {
                if (!in["images"].is_array()) { return bad("images"); }
                for (auto & im : in["images"]) {
                    Blob b;
                    if (!get_blob(im, b, true, why)) { return bad("image: " + why); }
                    r->images.push_back(std::move(b));
                }
            }
            if (r->cap == "describe") {
                Blob b;
                if (!in.contains("image") || !get_blob(in["image"], b, true, why)) { return bad("image: " + why); }
                r->images.push_back(std::move(b));
            }
            if ((r->cap == "answer" && in.contains("audio")) || r->cap == "transcribe") {
                if (!in.contains("audio")) { return bad("audio"); }
                const json & a = in["audio"];
                bool streamed = r->cap == "transcribe" && r->stream;
                if (!get_blob(a, r->audio, !streamed, why)) { return bad("audio: " + why); }
                if (r->audio.format == "pcm_s16le" && r->audio.rate <= 0) { return bad("audio: no rate"); }
                if (streamed && r->audio.format != "pcm_s16le") { return bad("streamed audio must be pcm_s16le"); }
                r->has_audio = true;
            } else if (r->stream) {
                return bad("only transcribe takes a stream");
            }
            if (!r->images.empty() && !mc_vision) { return err_reply(id, "unsupported", "image input"); }
            if (r->has_audio && !mc_audio) { return err_reply(id, "unsupported", "audio input"); }
            if (!r->images.empty() && r->has_audio) { return err_reply(id, "unsupported", "image and audio together"); }
            if (r->cap == "answer" && r->text.empty() && r->images.empty() && !r->has_audio) { return bad("nothing to answer"); }
            if (r->cap == "answer") {
                r->speak = r->options.value("speak", false);
                if (r->speak && !mc_speech) { return err_reply(id, "unsupported", "speech output"); }
                if (r->speak && !r->tools.empty()) { return err_reply(id, "unsupported", "speech and tools together"); }
                r->mixed = r->speak && gen_mix.valid();
            }
        } else if (r->cap == "transform") {
            if (r->text.empty()) { return bad("text"); }
            std::string t = r->options.value("transformation", std::string());
            static const std::set<std::string> T = {"summarize", "shorten", "bullets", "fix", "rewrite", "translate", "free"};
            if (!T.count(t)) { return bad("transformation"); }
            if (t == "translate" && !r->options.contains("language")) { return bad("language"); }
            if (t == "free" && !r->options.contains("instruction")) { return bad("instruction"); }
        } else if (r->cap == "speak") {
            if (r->text.empty()) { return bad("text"); }
            if (r->options.value("output", std::string("audio")) != "audio") { return err_reply(id, "unsupported", "play"); }
            r->speak = true;
        } else {
            return err_reply(id, "unsupported", "capability");
        }
        if (r->speak) {
            r->voice = r->options.value("voice", std::string());
            if (r->voice.empty()) { r->voice = mf.default_voice.empty() ? mf.voices.front().id : mf.default_voice; }
            bool known = false;
            for (auto & v : mf.voices) { known = known || v.id == r->voice; }
            if (!known) { return bad("voice"); }
            r->lang = r->options.value("language", std::string());
            if (r->lang.empty()) { r->lang = mf.default_language; }
            if (r->cap == "speak") { r->sentences = split_sentences(r->text); if (r->sentences.empty()) { return bad("text"); } }
        }
        if (!r->conv.empty() && r->cap != "answer") { r->conv.clear(); }
        reqs[r->id] = r;
        return {{"id", id}, {"ok", true}};
    }

    // ---- prompts ------------------------------------------------------------------------

    static std::string with_bounds(std::string s, const Request & r) {
        if (r.bounds.contains("style") && r.bounds["style"].is_string() && !r.bounds["style"].get_ref<const std::string &>().empty()) {
            s += (s.empty() ? "" : " ") + std::string("Style: ") + r.bounds["style"].get<std::string>() + ".";
        }
        if (r.bounds.contains("languages") && r.bounds["languages"].is_array() && !r.bounds["languages"].empty()) {
            std::string l;
            for (auto & x : r.bounds["languages"]) { if (x.is_string()) { l += (l.empty() ? "" : ", ") + language_name(x); } }
            if (!l.empty()) { s += (s.empty() ? "" : " ") + std::string("Reply only in one of these languages: ") + l + "."; }
        }
        return s;
    }

    // the manifest's "sampling": penalties first, then the filters, then greedy or a seeded draw
    static constexpr int DRAFT_MAX = 3;   // tokens drafted per step (the m of the n-gram)
    bool draft_ok = false;

    // written only: the switching tokens are left out (a model that opens a spoken answer on its own
    // writes a few words, then waits for speech that never comes; it would run to the length bound)
    // copies: the answer repeats what the text repeats (a correction, a translation), so no phrase penalty
    common_params_sampling text_sampling(bool written_only, bool copies = false, bool calls = false) const {
        const Manifest::Sampling & m = mf.sampling;
        common_params_sampling sp;
        if (written_only) {
            for (llama_token t : switch_tokens) { sp.logit_bias.push_back({t, -INFINITY}); }
        }
        if (tool_token != LLAMA_TOKEN_NULL && !calls) { sp.logit_bias.push_back({tool_token, -INFINITY}); }
        sp.temp = m.temperature;
        sp.top_k = m.temperature > 0.0f ? m.top_k : 1;
        sp.top_p = m.top_p;
        sp.min_p = m.min_p;
        sp.penalty_repeat = m.repeat_penalty;
        sp.penalty_last_n = m.repeat_last_n;
        sp.penalty_present = m.presence_penalty;
        sp.penalty_freq = m.frequency_penalty;
        sp.dry_multiplier = copies ? 0.0f : m.dry_multiplier;
        sp.dry_base = m.dry_base;
        sp.dry_allowed_length = m.dry_allowed_length;
        sp.dry_penalty_last_n = m.dry_last_n < 0 ? mf.context_tokens : m.dry_last_n;  // llama.cpp takes a negative length as "off"
        sp.seed = m.seed;
        return sp;
    }

    // from "<tool_call>" on: the likeliest token that makes a call of an offered tool, no penalties
    // (a call repeats the names of its declaration)
    static common_params_sampling call_sampling(const json & tools) {
        common_params_sampling sp;
        sp.temp = 0.0f;
        sp.top_k = 1;
        sp.penalty_repeat = 1.0f;
        sp.dry_multiplier = 0.0f;
        sp.grammar = {COMMON_GRAMMAR_TYPE_USER, toolcall::grammar(tools)};
        return sp;
    }

    void build_messages(Request & r) {
        const std::string marker = mtmd_default_marker();
        std::string sys, user;
        if (r.cap == "answer") {
            sys = with_bounds(r.instruction, r);
            if (!r.tools.empty()) {
                sys += (sys.empty() ? "" : "\n") + std::string("Use a tool when the user asks for something a tool does. Otherwise just answer.");
            }
            if (r.mixed) {
                // the voice and language of a spoken answer come from the system prompt
                // (without the first sentence the model answers in one mode only, the voice one without the text)
                std::string sp = "Respond with interleaved text and audio.";
                const std::string voice = common_chat_get_speech_system_prompt(tmpls.get(), r.lang, r.voice);
                if (!voice.empty()) { sp += " " + voice; }
                sys = sp + (sys.empty() ? "" : "\n" + sys);
            }
            for (size_t i = 0; i < r.images.size(); i++) { user += marker; }
            if (r.has_audio) { user += marker; }
            if (!r.text.empty()) { user += (user.empty() ? "" : "\n") + r.text; }
        } else if (r.cap == "transform") {
            std::string t = r.options.value("transformation", std::string());
            // The model sometimes answers an English instruction in English whatever the text is in; naming the
            // text's language stops that. English and unclear texts, and callers that bound the languages, go without.
            std::string lang = t == "translate" || t == "free" || r.bounds.contains("languages") ? "" : text_language(r.text);
            if (lang == "en") { lang.clear(); }
            const std::string the = lang.empty() ? "the following text" : "the following " + language_name(lang) + " text";
            if (t == "summarize") { sys = "Summarize " + the + " concisely."; }
            else if (t == "shorten") { sys = "Shorten " + the + " and keep its meaning. Output only the shortened text."; }
            else if (t == "bullets") { sys = "Rewrite " + the + " as a short list of bullet points. Output only the list."; }
            else if (t == "fix") { sys = "Correct the spelling, grammar and punctuation of " + the + ". Keep its meaning and its language. Output only the corrected text."; }
            else if (t == "rewrite") {
                std::string tone = r.options.value("tone", std::string());
                sys = "Rewrite " + the + (tone.empty() ? std::string() : " in a " + tone + " tone") + ". Output only the rewritten text.";
            }
            else if (t == "translate") { sys = "Translate the following text into " + language_name(r.options.value("language", std::string("en"))) + ". Output only the translation."; }
            else { sys = r.options.value("instruction", std::string()) + " Output only the result."; }
            if (!lang.empty()) { sys += " Answer in " + language_name(lang) + "."; }
            sys = with_bounds(sys, r);
            user = r.text;
            // with the language named the model turns to its translation tool or to English when the instruction
            // is a system message; in one message with the text it does neither
            if (!lang.empty()) { user = sys + "\n\n" + r.text; sys.clear(); }
        } else if (r.cap == "transcribe") {
            std::string lang = r.options.value("language", std::string());
            sys = "Perform ASR in " + language_name(lang.empty() ? mf.default_language : lang) + ".";
            user = marker;
        } else if (r.cap == "describe") {
            std::string q = r.options.value("question", std::string());
            if (q.empty()) {
                q = r.options.value("task", std::string("describe")) == "read" ? "Read out all the text in this image, exactly as it is written."
                                                                                 : "Describe this image.";
            }
            sys = with_bounds("", r);
            user = marker + std::string("\n") + q;
        }
        r.msgs.clear();
        if (!sys.empty()) { common_chat_msg s; s.role = "system"; s.content = sys; r.msgs.push_back(s); }
        r.user_msg = common_chat_msg();
        r.user_msg.role = r.tool_result ? "tool" : "user";
        if (r.tool_result) { r.user_msg.tool_name = r.tool_name; r.user_msg.tool_call_id = r.tool_name; }
        r.user_msg.content = user;
        if (r.tool_result) {
            // providers answer in English: without the language named the answer mixes the two
            const auto & h = slots[r.slot].history;
            for (auto it = h.rbegin(); it != h.rend(); ++it) {
                if (it->role != "user") { continue; }
                const std::string lang = text_language(it->content);
                if (!lang.empty()) { r.user_msg.content += "\n\nAnswer in " + language_name(lang) + "."; }
                break;
            }
        }
    }

    std::string format_prompt(const std::vector<common_chat_msg> & msgs, const json & tools) {
        common_chat_templates_inputs inputs;
        inputs.use_jinja = true;
        inputs.add_bos = false;
        inputs.enable_thinking = false;  // no hidden reasoning: it only costs time on this hardware
        inputs.messages = msgs;
        for (const auto & t : tools) {
            common_chat_tool c;
            c.name = t["name"].get<std::string>();
            c.description = t["description"].get<std::string>();
            c.parameters = t.contains("parameters") ? t["parameters"].dump() : "{}";
            inputs.tools.push_back(c);
        }
        inputs.add_generation_prompt = true;
        return common_chat_templates_apply(tmpls.get(), inputs).prompt.str();
    }

    // ---- the prefill job (worker thread) -----------------------------------------------

    int decode_tokens(const std::vector<llama_token> & toks, int seq, llama_pos & n_past, bool last_logits) {
        common_batch b(lctx);
        const int nb = (int) llama_n_batch(lctx);
        for (size_t i = 0; i < toks.size(); i += nb) {
            size_t n = std::min<size_t>(nb, toks.size() - i);
            b.clear();
            for (size_t k = 0; k < n; k++) {
                b.add(toks[i + k], n_past + (llama_pos) k, seq, last_logits && i + k + 1 == toks.size());
            }
            int rc = llama_process(lctx, LLAMA_PROCESS_TYPE_DECODE, b.get());
            if (rc != 0) { return rc; }
            n_past += (llama_pos) n;
        }
        return 0;
    }

    bool make_bitmaps(Request & r, mtmd_context * mc, std::vector<mtmd::bitmap> & out, EngineError & e) {
        mtmd_helper_init_opt opt = mtmd_helper_init_opt_default();
        for (auto & im : r.images) {
            auto w = mtmd_helper_bitmap_init_from_buf(mc, im.data.data(), im.data.size(), false, opt);
            if (!w.bitmap) { e = {"bad-request", "the image cannot be read"}; return false; }
            if (w.video_ctx) { mtmd_helper_video_free(w.video_ctx); }
            out.emplace_back(w.bitmap);
        }
        if (r.has_audio) {
            Blob & a = r.audio;
            const int want = mtmd_get_audio_sample_rate(mc);
            if (a.format == "pcm_s16le") {
                size_t n = a.data.size() / 2;
                std::vector<float> f(n);
                for (size_t i = 0; i < n; i++) { f[i] = (float) (int16_t) (a.data[2 * i] | a.data[2 * i + 1] << 8) / 32768.0f; }
                if (a.rate != want && want > 0) {
                    mtmd_helper::resampler_ptr rs(mtmd_helper_resampler_init(a.rate, want));
                    if (!rs) { e = {"bad-request", "the sample rate cannot be used"}; return false; }
                    const float * o = nullptr;
                    int64_t k = mtmd_helper_resampler_process(rs.get(), f.data(), f.size(), &o);
                    std::vector<float> g(o, o + std::max<int64_t>(k, 0));
                    f.swap(g);
                    // the resampler holds back its tail: pad with silence so the end is not cut
                    f.resize(f.size() + (size_t) want / 20, 0.0f);
                }
                if (f.empty()) { e = {"bad-request", "no audio"}; return false; }
                if ((double) f.size() / (want > 0 ? want : 16000) > mf.max_audio_seconds) { e = {"bad-request", "the audio is too long"}; return false; }
                out.emplace_back(mtmd_bitmap_init_from_audio(f.size(), f.data()));
            } else {
                auto w = mtmd_helper_bitmap_init_from_buf(mc, a.data.data(), a.data.size(), false, opt);
                if (!w.bitmap || !mtmd_bitmap_is_audio(w.bitmap)) {
                    if (w.bitmap) { mtmd_bitmap_free(w.bitmap); }
                    e = {"bad-request", "the audio cannot be read"};
                    return false;
                }
                if ((double) mtmd_bitmap_get_n_bytes(w.bitmap) / sizeof(float) / (want > 0 ? want : 16000) > mf.max_audio_seconds) {
                    mtmd_bitmap_free(w.bitmap);
                    e = {"bad-request", "the audio is too long"};
                    return false;
                }
                out.emplace_back(w.bitmap);
            }
        }
        return true;
    }

    void prefill(std::shared_ptr<Request> r) {
        auto t0 = Clock::now();
        EngineError e;
        Slot & sl = slots[r->slot];
        const int seq = r->slot;
        mtmd_context * mc = !r->images.empty() ? mc_vision : r->has_audio ? mc_audio : nullptr;

        std::vector<mtmd::bitmap> bitmaps;
        if (mc && !make_bitmaps(*r, mc, bitmaps, e)) { throw e; }
        // the media are in the bitmaps now
        r->images.clear();
        r->audio.data.clear();
        r->audio.data.shrink_to_fit();

        // the prompt: the conversation so far, then this turn
        std::vector<common_chat_msg> msgs;
        const bool sys = !r->msgs.empty();
        auto build = [&](bool with_history) {
            msgs.clear();
            if (sys) { msgs.push_back(r->msgs[0]); }
            if (with_history) { for (auto & h : sl.history) { msgs.push_back(h); } }
            msgs.push_back(r->user_msg);
            return format_prompt(msgs, r->tools);
        };
        std::string full = build(true);
        std::string suffix;
        bool first = true;
        if (sl.n_past > 0 && !sl.kv_text.empty() && full.compare(0, sl.kv_text.size(), sl.kv_text) == 0) {
            suffix = full.substr(sl.kv_text.size());
            first = false;
        } else {
            if (sl.n_past > 0) {
                // the earlier turns do not format the same way (a changed instruction, a template that
                // rewrites old turns): start the sequence again from the turns as text
                const std::string mk = mtmd_default_marker();
                for (auto & h : sl.history) {
                    for (size_t p; (p = h.content.find(mk)) != std::string::npos;) { h.content.replace(p, mk.size(), "[media]"); }
                }
                clear_seq(seq);
                full = build(true);
            }
            suffix = full;
        }

        // tokens of the new part
        const llama_pos room = mf.context_tokens - 8;
        mtmd::input_chunks chunks(mtmd_input_chunks_init());
        std::vector<llama_token> toks;
        size_t n_new = 0;
        auto tokenize = [&]() {
            if (r->mixed) {
                // the speech pipeline reads the end of the prompt (the opening of the assistant's turn)
                // and opens the answer itself, so the model's own switching tokens come out as text and speech
                static const std::string OPEN = "<|im_start|>assistant";
                const size_t p = suffix.rfind(OPEN);
                if (p == std::string::npos || p == 0) {
                    r->mixed = false;
                    r->gen_tail.clear();
                    common_sampler_free(r->smpl);
                    common_params_sampling sp = text_sampling(true);
                    r->smpl = common_sampler_init(model, sp);
                }
                else { r->gen_tail = suffix.substr(p); suffix.resize(p); }
            }
            if (mc) {
                mtmd_input_text it = {suffix.c_str(), suffix.size(), first, true};
                std::vector<const mtmd_bitmap *> bp;
                for (auto & b : bitmaps) { bp.push_back(b.ptr.get()); }
                int rc = mtmd_tokenize(mc, chunks.ptr.get(), &it, bp.data(), bp.size());
                if (rc != 0) { throw EngineError{"bad-request", "the media cannot be prepared"}; }
                n_new = mtmd_helper_get_n_tokens(chunks.ptr.get());
            } else {
                toks = common_tokenize(vocab, suffix, first, true);
                n_new = toks.size();
            }
        };
        tokenize();
        if (sl.n_past + (llama_pos) n_new > room) {
            if (sl.n_past > 0) {
                // does not fit next to the earlier turns: the conversation is given up (reported)
                if (!r->conv.empty()) { dropped.push_back(r->conv); }
                clear_seq(seq);
                full = build(false);
                suffix = full;
                first = true;
                tokenize();
            }
            if ((llama_pos) n_new > room) { throw EngineError{"bad-request", "the input is too long"}; }
        }
        r->full_prompt = full;
        r->n_prompt_tokens = (int) n_new;

        if (draft_ok && !mc && !r->mixed && r->cap == "transform") {
            const std::string t = r->options.value("transformation", std::string());
            if (t == "fix" || t == "rewrite") {
                r->draft = true;
                r->hist = toks;
            }
        }
        llama_pos n_past = sl.n_past;
        if (mc) {
            llama_pos np = n_past;
            int rc = mtmd_helper_eval_chunks(mc, lctx, chunks.ptr.get(), n_past, seq, (int) llama_n_batch(lctx), true, &np);
            if (rc != 0) { throw EngineError{"failed", "the prompt did not run"}; }
            n_past = np;
        } else {
            size_t have = 0;
            const std::string & own = r->cap == "transform" ? r->text : r->user_msg.content;
            if (n_past == 0 && !own.empty()) {
                // the tokens before the person's text; a token that joins the two is left out
                const size_t at = suffix.rfind(own);
                if (at != std::string::npos && at > 0) {
                    const std::vector<llama_token> head = common_tokenize(vocab, suffix.substr(0, at), first, true);
                    size_t n = 0;
                    while (n < head.size() && n < toks.size() && head[n] == toks[n]) { n++; }
                    have = use_prefix(toks, n, seq);
                    n_past = (llama_pos) have;
                }
            }
            const std::vector<llama_token> rest(toks.begin() + (std::ptrdiff_t) have, toks.end());
            if (decode_tokens(rest, seq, n_past, true) != 0) { throw EngineError{"failed", "the prompt did not run"}; }
        }
        sl.n_past = n_past;
        if (r->mixed) {
            mtmd_helper::gen_audio::inp in;
            in.set_prompt(r->gen_tail);
            in.set_lang(r->lang);
            in.data.seq_id = seq;
            in.data.n_past = n_past;
            in.data.out_mode = MTMD_HELPER_GEN_AUDIO_OUT_MIXED;
            in.data.stream = true;
            in.data.out_type = MTMD_HELPER_GEN_AUDIO_OUTTYPE_PCM;
            if (mf.speech_seed >= 0) { in.data.seed = (uint32_t) mf.speech_seed; }
            gen_mix.reset();
            if (gen_mix.set_input(in.get()) != 0) { throw EngineError{"failed", "the speech input was refused"}; }
            for (int32_t rc; (rc = gen_mix.step_prompt((int32_t) llama_n_batch(lctx))) != 0;) {
                if (rc < 0 || r->cancelled) { throw EngineError{"failed", "the prompt did not run"}; }
            }
            const float * h = llama_get_embeddings_ith(lctx, -1);
            if (!h) { throw EngineError{"failed", "no hidden state"}; }
            r->h_state.assign(h, h + llama_model_n_embd(model));
            sl.n_past = llama_memory_seq_pos_max(llama_get_memory(lctx), seq) + 1;
        }
        // the first token is sampled now: the logits belong to this request only until another decodes
        r->pending = common_sampler_sample(r->smpl, lctx, -1);
        common_sampler_accept(r->smpl, r->pending, true);
        r->prefill_ms = ms_since(t0);
        VLOG("%s %s: prompt %d tokens, prefill %.0f ms", r->id.c_str(), r->cap.c_str(), r->n_prompt_tokens, r->prefill_ms);
    }

    // ---- the speech job (worker thread) ------------------------------------------------

    void speak_sentence(std::shared_ptr<Request> r, std::string sentence) {
        auto t0 = Clock::now();
        llama_memory_clear(llama_get_memory(lctx_tts), true);
        mtmd_helper_gen_audio_reset(gen.ctx.get());
        common_sampler_reset(tts_smpl);

        const auto info = mtmd_gen_audio_get_info(mc_speech);
        std::string voice = r->voice;
        mtmd::bitmap_ptr spk;
        if (info.n_voices > 0) {
            spk.reset(mtmd_gen_audio_get_voice(mc_speech, voice.c_str()));
            if (!spk) { voice = mtmd_gen_audio_voice_name(mc_speech, 0); spk.reset(mtmd_gen_audio_get_voice(mc_speech, voice.c_str())); }
        }
        std::string prompt = common_chat_get_tts_prompt(tmpls.get(), sentence, r->lang, voice, [&](const std::string & word) {
            char buf[512];
            return mtmd_gen_audio_g2p(mc_speech, word.c_str(), buf, sizeof(buf)) > 0 ? std::string(buf) : std::string();
        });
        if (prompt.empty()) { prompt = sentence; }
        mtmd_helper_gen_audio_inp inp = mtmd_helper_gen_audio_inp_default();
        inp.seq_id = 0;
        inp.prompt = prompt.c_str();
        inp.prompt_len = prompt.size();
        inp.speaker_ref = spk.get();
        inp.lang = r->lang.c_str();
        inp.out_type = MTMD_HELPER_GEN_AUDIO_OUTTYPE_PCM;
        if (mf.speech_seed >= 0) { inp.seed = (uint32_t) mf.speech_seed; }
        inp.stream = true;  // the audio of the frames comes while they are made, see publish() below
        if (gen.set_input(&inp) != 0) { throw EngineError{"failed", "the speech input was refused"}; }
        for (;;) {
            if (r->cancelled) { throw EngineError{"failed", "stopped"}; }
            int32_t rc = gen.step_prompt((int32_t) llama_n_batch(lctx_tts));
            if (rc < 0) { throw EngineError{"failed", "the speech prompt did not run"}; }
            if (rc == 0) { break; }
        }
        const double prompt_ms = ms_since(t0);
        double first_ms = -1;
        int max_new = gen.max_frames(0);
        if (r->max_seconds > 0) {
            int cap = (int) ((r->max_seconds - r->seconds_out) * 12.5) + 1;  // a frame is 80 ms
            if (cap < max_new) { max_new = cap; }
        }
        auto sample = [&]() {
            llama_token t = common_sampler_sample(tts_smpl, lctx_tts, -1);
            common_sampler_accept(tts_smpl, t, true);
            return t;
        };
        const int ch = std::max(1, info.n_channels);
        // the audio of the sentence is held back until the rest of it is sure to arrive before the
        // playback reaches it (playout.hpp), then goes out in pieces as it is made. The pieces are the PCM
        // of the sentence cut in pieces, in order.
        std::vector<float> pend;       // decoded samples not published yet
        int32_t rate = 0;
        bool started = false, first_chunk = true;
        int64_t n_samples = 0, made = 0;  // samples per channel sent, made
        const double gen_t0 = now_ms();
        const double sentence_chars = (double) utf8_length(sentence);
        auto publish = [&](bool last) {
            const char * data = nullptr;
            size_t len = 0;
            int64_t n = 0;
            if (gen.get_output(&rate, &data, &len, &n) != 0) { throw EngineError{"failed", "no audio came out"}; }
            if (n > 0) { pend.insert(pend.end(), (const float *) data, (const float *) data + (size_t) n * ch); made += n; }
            const double spf = rate > 0 ? rate / 12.5 : 1920.0;
            const double now = now_ms();
            if (!started) {
                playout::Sentence ps;
                ps.chars = sentence_chars;
                ps.frames_done = (int) ((double) made / spf);
                ps.finished = last;
                const double mpf = calib.blended_ms_per_frame(now - gen_t0, ps.frames_done);
                if (!playout::may_start(ps, now, r->clock.end_ms, mpf, calib.planned_frames_per_char(), mf.speech_safety, mf.speech_first_frames)) { return; }
                started = true;
            }
            const size_t want = (size_t) (mf.speech_chunk_frames * spf) * ch;
            if (pend.empty() || (!last && pend.size() < want)) { return; }
            auto pcm = f32_to_s16le(pend.data(), pend.size());
            json piece = {{"kind", "audio"}, {"format", "pcm_s16le"}, {"rate", rate}, {"channels", ch},
                          {"data", b64_encode(pcm.data(), pcm.size())}, {"text", first_chunk ? sentence : std::string()}};
            if (!first_chunk) { piece["continued"] = true; }
            first_chunk = false;
            const int64_t ns = (int64_t) pend.size() / ch;
            n_samples += ns;
            r->seconds_out += rate > 0 ? (double) ns / rate : 0;
            r->clock.sent(now, rate > 0 ? 1000.0 * (double) ns / rate : 0.0);
            pend.clear();
            if (first_ms < 0) { first_ms = ms_since(t0); }
            { std::lock_guard<std::mutex> g(mu); r->job_pieces.push_back(std::move(piece)); cv.notify_all(); }
        };
        llama_token sampled = sample();
        const float * h = llama_get_embeddings_ith(lctx_tts, -1);
        int frames = 0;
        bool stop = false;
        while (!stop && frames < max_new) {
            if (r->cancelled) { throw EngineError{"failed", "stopped"}; }
            const float * hn = nullptr;
            if (gen.step_gen(sampled, h, &hn, &stop) != 0) { throw EngineError{"failed", "speech generation failed"}; }
            if (!hn) { break; }
            frames++;
            publish(false);
            h = hn;
            sampled = sample();
        }
        if (gen.flush() != 0) { throw EngineError{"failed", "speech generation failed"}; }
        publish(true);
        calib.note_rate(now_ms() - gen_t0, frames);
        if (frames < max_new) { calib.note_sentence(sentence_chars, frames); }
        r->job_stop_speech = frames >= max_new && r->max_seconds > 0;
        VLOG("%s speech: %d frames, %.1f s of audio in %.0f ms (prompt %.0f ms, first audio at %.0f ms, %.0f ms per frame)", r->id.c_str(), frames,
             rate > 0 ? (double) n_samples / rate : 0.0, ms_since(t0), prompt_ms, first_ms, frames > 0 ? (ms_since(t0) - prompt_ms) / frames : 0.0);
    }

    // ---- the text of an answer ------------------------------------------------------------

    // One token of text into the answer: the tags are filtered, the bound on the characters applied,
    // the piece appended to pieces. `added` is what it added; done is set when the bound is reached.
    void text_token(Request & r, llama_token t, json & pieces, std::string & added, bool & done, std::string & reason) {
        r.held += common_token_to_piece(vocab, t, false);
        const size_t k = utf8_complete_prefix(r.held);
        if (k == 0) { return; }
        std::string out = filter_tags(r, r.held.substr(0, k), false);
        r.held.erase(0, k);
        if (r.max_chars > 0) {
            // count characters, cut at the bound
            size_t room = r.max_chars - std::min(r.max_chars, r.chars_out), cnt = 0, pos = 0;
            while (pos < out.size() && cnt < room) {
                pos += std::min<size_t>(out.size() - pos, (out[pos] & 0x80) == 0 ? 1 : (out[pos] & 0xE0) == 0xC0 ? 2 : (out[pos] & 0xF0) == 0xE0 ? 3 : 4);
                cnt++;
            }
            if (pos < out.size()) { out.resize(pos); done = true; reason = "length"; }
            r.chars_out += cnt;
        } else {
            for (unsigned char ch : out) { if ((ch & 0xC0) != 0x80) { r.chars_out++; } }
        }
        if (!out.empty()) {
            r.reply += out;
            pieces.push_back({{"kind", "text"}, {"text", out}});
            added += out;
        }
    }

    // ---- the speech of a mixed answer -----------------------------------------------------

    // Speech that does not end: far more frames than the text can take (three times the planned rate, plus
    // 2 s), or 12 s of speech with no text in between while the text is still being written. A runaway is
    // stopped; what was said stays.
    bool speech_runaway(const Request & r) const {
        const double fpc = std::max(calib.frames_per_char, mf.speech_frames_per_char);
        if (r.text_done) { return r.mix_frames > 3.0 * fpc * r.mix_chars + 25; }
        return r.mix_frames - r.frames_at_text > 150;
    }

    // the text gives the sentences whose speech the audio will be cut into
    void note_text(Request & r, const std::string & added, bool final_) {
        r.mix_chars += (double) utf8_length(added);
        r.open_text += added;
        std::string sentence;
        while (take_sentence(r.open_text, sentence)) { r.text_sentences.push_back({(double) utf8_length(sentence), true, sentence}); }
        if (final_ && !r.open_text.empty()) {
            const size_t n = utf8_length(r.open_text);
            if (n > 0) { r.text_sentences.push_back({(double) n, true, r.open_text}); }
            r.open_text.clear();
        }
    }

    // the sample (per channel, from the start of held) with the least sound within [from, to): where a
    // sentence is cut when the estimate of its length is a little off
    static size_t quietest(const std::vector<float> & x, size_t ch, size_t from, size_t to, size_t win) {
        const size_t n = x.size() / ch;
        to = std::min(to, n);
        if (from >= to || win == 0) { return std::min(from, n); }
        size_t best = from, step = std::max<size_t>(1, win / 2);
        double best_e = -1;
        for (size_t i = from; i + win <= to + win / 2 && i < n; i += step) {
            double e = 0;
            const size_t end = std::min(n, i + win);
            for (size_t j = i; j < end; j++) { for (size_t c = 0; c < ch; c++) { const double v = x[j * ch + c]; e += v * v; } }
            e /= (double) (end - i);
            if (best_e < 0 || e < best_e) { best_e = e; best = i + (end - i) / 2; }
        }
        return std::min(best, n);
    }

    void send_held(Request & r, size_t samples, json & pieces, double now) {
        if (samples == 0) { return; }
        const size_t ch = (size_t) r.channels;
        auto pcm = f32_to_s16le(r.pcm_held.data(), samples * ch);
        json piece = {{"kind", "audio"}, {"format", "pcm_s16le"}, {"rate", r.rate}, {"channels", r.channels},
                      {"data", b64_encode(pcm.data(), pcm.size())}, {"text", ""}};
        if (r.sent_in_seg > 0) { piece["continued"] = true; }
        pieces.push_back(std::move(piece));
        r.pcm_held.erase(r.pcm_held.begin(), r.pcm_held.begin() + (std::ptrdiff_t) (samples * ch));
        r.sent_in_seg += samples;
        r.seconds_out += r.rate > 0 ? (double) samples / r.rate : 0;
        r.clock.sent(now, r.rate > 0 ? 1000.0 * (double) samples / r.rate : 0.0);
        if (r.mix_first_audio < 0) { r.mix_first_audio = now - r.mix_t0; }
    }

    // Sends what the rule allows of the audio made so far. The audio of the answer is one stream; it is
    // cut into the sentences of the text (the estimated frames per character say where, the quietest
    // moment close to it is taken), and a sentence starts when the rest of it is sure to arrive before the
    // playback reaches it (playout::may_start). final_: the generation is over, everything goes.
    void pump_audio(Request & r, json & pieces, bool final_) {
        if (r.rate <= 0) { return; }
        const size_t ch = (size_t) r.channels;
        const double spf = r.rate / 12.5;           // samples per frame
        const size_t look = (size_t) (6 * spf);     // the cut may be this far from the estimate
        const size_t chunk = (size_t) (mf.speech_chunk_frames * spf);
        for (;;) {
            const double now = now_ms();
            const size_t made = r.sent_in_seg + r.pcm_held.size() / ch;
            const bool have = !r.text_sentences.empty();
            const double chars = have ? r.text_sentences.front().chars : (double) utf8_length(r.open_text);
            const size_t quota = have ? (size_t) (calib.frames_per_char * chars * spf) : 0;
            bool cut = final_;
            size_t cut_at = made;
            if (!final_ && have && made >= quota + look) {
                cut = true;
                const size_t lo = std::max(r.sent_in_seg, quota > look ? quota - look : 0);
                const size_t at = quietest(r.pcm_held, ch, lo - r.sent_in_seg, std::min(made, quota + look) - r.sent_in_seg, (size_t) (0.01 * r.rate));
                cut_at = r.sent_in_seg + at;
            }
            if (!r.seg_started) {
                playout::Sentence ps;
                ps.chars = chars;
                ps.text_complete = have || r.text_done;
                ps.frames_done = (int) ((double) made / spf);
                ps.finished = cut;
                const double mpf = calib.blended_ms_per_frame(now - r.mix_t0, r.mix_frames);
                if (!playout::may_start(ps, now, r.clock.end_ms, mpf, calib.planned_frames_per_char(), mf.speech_safety, mf.speech_first_frames)) { return; }
                r.seg_started = true;
            }
            size_t limit = r.pcm_held.size() / ch;
            if (cut) {
                limit = cut_at > r.sent_in_seg ? std::min(limit, cut_at - r.sent_in_seg) : 0;
            } else {
                // up to the cut the sentence is sent as it is made, but not into where the cut will be
                if (have) {
                    const size_t end = quota > look ? quota - look : 0;
                    limit = std::min(limit, end > r.sent_in_seg ? end - r.sent_in_seg : 0);
                }
                if (limit < chunk) { return; }
            }
            send_held(r, limit, pieces, now);
            if (!cut) { return; }
            // the sentence is over; what is held belongs to the next one
            if (have) { r.text_sentences.pop_front(); }
            r.sent_in_seg = 0;
            r.seg_started = false;
            if (final_) { r.pcm_held.clear(); return; }
        }
    }

    // reads the audio the pipeline has made since the last call
    void collect_audio(Request & r) {
        int32_t rate = 0;
        const char * data = nullptr;
        size_t len = 0;
        int64_t n = 0;
        if (gen_mix.get_output(&rate, &data, &len, &n) != 0 || n <= 0) { return; }
        r.rate = rate;
        r.pcm_held.insert(r.pcm_held.end(), (const float *) data, (const float *) data + (size_t) n * (size_t) r.channels);
    }

    // the sequence of a mixed answer holds speech frames, not the text: the next turn starts from the turns as text
    void forget_kv(Slot & sl, int s) {
        llama_memory_seq_rm(llama_get_memory(lctx), s, -1, -1);
        sl.kv_text.clear();
        sl.n_past = 0;
    }

    // ---- step ---------------------------------------------------------------------------

    json step_reply(int64_t id, json pieces, const char * state, const char * reason = nullptr) {
        json r = {{"id", id}, {"ok", true}, {"pieces", std::move(pieces)}, {"state", state}};
        if (reason) { r["reason"] = reason; }
        return r;
    }

    void finish(std::shared_ptr<Request> r, bool keep_conversation = true) {
        r->st = St::Finished;
        if (r->slot >= 0) {
            if (!r->conv.empty() && keep_conversation && r->cap == "answer") {
                Slot & sl = slots[r->slot];
                common_chat_msg a;
                a.role = "assistant";
                a.content = r->reply;
                if (r->reason == "tool") {
                    const json c = toolcall::parse(r->call_text, r->tools);
                    a.tool_calls.push_back({c["name"].get<std::string>(), c["arguments"].dump(), c["name"].get<std::string>()});
                } else { a.content += r->call_text; }
                sl.history.push_back(r->user_msg);
                sl.history.push_back(a);
                if (r->mixed) { forget_kv(sl, r->slot); } else { sl.kv_text = r->full_prompt + r->reply + r->call_text; }
                release_slot(*r, true);
            } else {
                release_slot(*r, false);
            }
        }
        reqs.erase(r->id);
        VLOG("%s done: %d tokens in %.0f ms", r->id.c_str(), r->n_gen, r->gen_ms);
        if (r->draft) { VLOG("%s drafted %d tokens, %d accepted", r->id.c_str(), r->n_drafted, r->n_accepted); }
    }

    json fail(int64_t id, std::shared_ptr<Request> r, const EngineError & e) {
        r->st = St::Finished;
        if (r->slot >= 0) {
            if (!r->conv.empty()) { dropped.push_back(r->conv); }
            slots[r->slot].conv.clear();
            release_slot(*r, false);
        }
        reqs.erase(r->id);
        return err_reply(id, e.code, e.message);
    }

    json step(int64_t id, const std::string & rid) {
        auto it = reqs.find(rid);
        if (it == reqs.end()) { return err_reply(id, "bad-request", "unknown request"); }
        std::shared_ptr<Request> r = it->second;
        const int budget = std::max(10, mf.max_step_ms * 6 / 10);
        const auto t0 = Clock::now();
        json pieces = json::array();

        for (;;) {
            // a running job holds the model: wait a little for it, say "working" otherwise
            {
                bool active;
                std::shared_ptr<Request> owner;
                { std::lock_guard<std::mutex> g(mu); active = job_active; owner = job_req; }
                if (active) {
                    if (owner != r) { std::this_thread::sleep_for(std::chrono::milliseconds(std::min(20, budget))); return step_reply(id, pieces, "more"); }
                    if (!wait_job(std::max(1, budget - (int) ms_since(t0)), r.get())) {
                        take_pieces(*r, pieces);
                        return step_reply(id, pieces, "more");
                    }
                    reap();
                    if (r->job_err) { EngineError e = *r->job_err; return fail(id, r, e); }
                }
            }
            if (r->job_err) { EngineError e = *r->job_err; return fail(id, r, e); }
            if (r->st == St::New) {
                if (r->stream && !r->last_seen) { return step_reply(id, pieces, "input"); }
                if (r->cap == "speak") { r->st = St::Speak; continue; }
                r->slot = acquire_slot(r->conv);
                if (r->slot == -2) { return fail(id, r, {"busy", "the conversation is working"}); }
                if (r->slot < 0) { return fail(id, r, {"busy", "no room"}); }
                slots[r->slot].busy = true;
                slots[r->slot].last_use = ++tick;
                if (!r->conv.empty()) { slots[r->slot].conv = r->conv; }
                else { clear_seq(r->slot); }
                build_messages(*r);
                const std::string tf = r->cap == "transform" ? r->options.value("transformation", std::string()) : "";
                common_params_sampling sp = text_sampling(!r->mixed, tf == "fix" || tf == "translate", r->may_call);
                r->smpl = common_sampler_init(model, sp);
                r->st = St::Prefill;
                start_job(r, [this, r]() { prefill(r); });
                continue;
            }
            if (r->st == St::Prefill) {
                // the job ended without an error (checked above)
                if (r->mixed) {
                    const auto info = mtmd_gen_audio_get_info(mc_speech);
                    r->channels = std::max(1, info.n_channels);
                    r->rate = info.sample_rate;
                    r->mix_t0 = now_ms();
                    r->st = St::Mixed;
                } else {
                    r->st = St::Generate;
                }
                continue;
            }
            if (r->st == St::Generate) {
                auto tg = Clock::now();
                int n = 0;
                Slot & sl = slots[r->slot];
                const int genbudget = std::max(10, budget - (int) ms_since(t0));
                bool done = false;
                std::string reason = "finished";
                while (true) {
                    llama_token t = r->pending;
                    if (r->call_done) { done = true; reason = "tool"; break; }
                    if (llama_vocab_is_eog(vocab, t)) { done = true; break; }
                    if (r->n_gen >= mf.max_new_tokens || sl.n_past + 1 >= mf.context_tokens) { done = true; reason = "length"; break; }
                    if (r->may_call && t == tool_token && r->call_text.empty()) {
                        common_params_sampling cs = call_sampling(r->tools);
                        common_sampler * smpl = common_sampler_init(model, cs);
                        if (!smpl) { return fail(id, r, {"failed", "the call grammar was refused"}); }
                        common_sampler_free(r->smpl);
                        r->smpl = smpl;
                        r->call_text = toolcall::OPEN;
                    } else if (!r->call_text.empty()) {
                        r->call_text += common_token_to_piece(vocab, t, true);
                        r->call_done = r->call_text.find(toolcall::CLOSE) != std::string::npos;
                    } else { std::string added; text_token(*r, t, pieces, added, done, reason); }
                    if (done) { break; }
                    // the token is in the sequence before the next one is sampled
                    llama_tokens dr;
                    if (r->draft) {
                        common_ngram_simple_config cfg = {3, DRAFT_MAX};
                        dr = common_ngram_simple_draft(cfg, r->hist, t);
                        const int room_n = std::min(mf.max_new_tokens - r->n_gen - 1, mf.context_tokens - 3 - (int) sl.n_past);
                        if ((int) dr.size() > room_n) { dr.resize(std::max(0, room_n)); }
                    }
                    common_batch b(lctx);
                    b.add(t, sl.n_past, r->slot, true);
                    for (size_t k = 0; k < dr.size(); k++) { b.add(dr[k], sl.n_past + 1 + (llama_pos) k, r->slot, true); }
                    if (llama_process(lctx, LLAMA_PROCESS_TYPE_DECODE, b.get()) != 0) {
                        r->gen_ms += ms_since(tg);
                        return fail(id, r, {"failed", "decoding failed"});
                    }
                    const llama_pos pos0 = sl.n_past;
                    sl.n_past++;
                    r->n_gen++;
                    n++;
                    if (r->draft) { r->hist.push_back(t); }
                    if (r->call_done) {
                        // the call is complete and in the sequence; nothing follows it
                    } else if (dr.empty()) {
                        r->pending = common_sampler_sample(r->smpl, lctx, -1);
                        common_sampler_accept(r->smpl, r->pending, true);
                    } else {
                        // the sampler checks the draft token by token: what it would have sampled itself is
                        // kept, the first token that differs is the new pending one
                        llama_tokens ids = common_sampler_sample_and_accept_n(r->smpl, lctx, dr);
                        r->n_drafted += (int) dr.size();
                        r->n_accepted += (int) ids.size() - 1;
                        // the accepted draft tokens are in the sequence already; they go out as the loop would
                        // send them (end, length, stop), the rest is cut from the sequence
                        for (size_t k = 0; k + 1 < ids.size() && !done; k++) {
                            const llama_token a = ids[k];
                            if (llama_vocab_is_eog(vocab, a)) { done = true; break; }
                            if (r->n_gen >= mf.max_new_tokens || sl.n_past + 1 >= mf.context_tokens) { done = true; reason = "length"; break; }
                            { std::string added; text_token(*r, a, pieces, added, done, reason); }
                            if (done) { break; }
                            sl.n_past++;
                            r->n_gen++;
                            n++;
                            r->hist.push_back(a);
                        }
                        if (sl.n_past < pos0 + 1 + (llama_pos) dr.size() &&
                            !llama_memory_seq_rm(llama_get_memory(lctx), r->slot, sl.n_past, -1)) {
                            r->gen_ms += ms_since(tg);
                            return fail(id, r, {"failed", "decoding failed"});
                        }
                        if (done) { break; }
                        r->pending = ids.back();
                    }
                    if (n >= 16 || ms_since(t0) >= genbudget) { break; }
                }
                r->gen_ms += ms_since(tg);
                if (!done) { return step_reply(id, pieces, "more"); }
                if (reason == "tool") {
                    json call = toolcall::parse(r->call_text, r->tools);
                    if (call.is_null()) { return fail(id, r, {"failed", "a call that is none"}); }
                    call["kind"] = "tool_call";
                    pieces.push_back(std::move(call));
                }
                r->reason = reason;
                if (!r->tagbuf.empty() && reason != "length") {
                    std::string rest = filter_tags(*r, "", true);
                    if (!rest.empty()) { r->reply += rest; pieces.push_back({{"kind", "text"}, {"text", rest}}); }
                }
                if (r->speak && r->cap == "answer" && !r->reply.empty()) {
                    // the text is out; the speech comes after it
                    r->sentences = split_sentences(r->reply);
                    r->st = St::Speak;
                    if (!r->conv.empty()) { /* the turn is complete in the sequence */ }
                    return step_reply(id, pieces, "more");
                }
                json out = step_reply(id, pieces, "done", reason.c_str());
                finish(r);
                return out;
            }
            if (r->st == St::Mixed) {
                // text and speech from one generation: the model writes a block of text, then speaks
                // for a while, and so on; the text goes out at once, the audio as the rule allows
                auto tg = Clock::now();
                Slot & sl = slots[r->slot];
                bool done = false;
                std::string reason = "finished";
                const int n_embd = llama_model_n_embd(model);
                while (true) {
                    const bool is_text = gen_mix.next_is_text();
                    llama_token sampled = LLAMA_TOKEN_NULL;
                    if (is_text) {
                        sampled = r->pending;
                        if (llama_vocab_is_eog(vocab, sampled)) { done = true; break; }
                        if (r->n_gen >= mf.max_new_tokens) { done = true; reason = "length"; break; }
                        std::string added;
                        text_token(*r, sampled, pieces, added, done, reason);
                        if (!added.empty()) {
                            if (r->mix_first_text < 0) { r->mix_first_text = now_ms() - r->mix_t0; }
                            note_text(*r, added, false);
                        }
                        if (done) { break; }
                        if (sampled == tok_text_end) {
                            // the text is all written: the rest of the answer is speech
                            r->text_done = true;
                            std::string rest = filter_tags(*r, "", true);
                            if (!rest.empty()) { r->reply += rest; pieces.push_back({{"kind", "text"}, {"text", rest}}); }
                            note_text(*r, rest, true);
                        }
                        r->n_gen++;
                    } else if (r->max_seconds > 0 && (double) r->mix_frames / 12.5 >= r->max_seconds) {
                        done = true;
                        reason = "length";
                        break;
                    } else if (speech_runaway(*r)) {
                        // a model that does not end its speech: what is said is kept, the rest is not made
                        VLOG("%s mixed: the speech does not end (%d frames for %.0f characters), stopped", r->id.c_str(), r->mix_frames, r->mix_chars);
                        r->runaway = true;
                        done = true;
                        break;
                    }
                    if (verbose()) { r->mix_trace += is_text ? 'T' : 'A'; }
                    r->text_run = is_text ? r->text_run + 1 : 0;
                    if (r->text_run > 13 && !r->text_done) { r->audio_ended = true; }
                    const float * hn = nullptr;
                    bool stop = false;
                    if (gen_mix.step_gen(sampled, r->h_state.data(), &hn, &stop) != 0) {
                        r->gen_ms += ms_since(tg);
                        return fail(id, r, {"failed", "generation failed"});
                    }
                    if (stop) { done = true; break; }
                    if (hn) { r->h_state.assign(hn, hn + n_embd); }
                    if (!is_text) { r->mix_frames++; } else { r->frames_at_text = r->mix_frames; }
                    collect_audio(*r);
                    if (gen_mix.next_is_text()) {
                        r->pending = common_sampler_sample(r->smpl, lctx, -1);
                        common_sampler_accept(r->smpl, r->pending, true);
                    }
                    pump_audio(*r, pieces, false);
                    if (llama_memory_seq_pos_max(llama_get_memory(lctx), r->slot) + 2 >= mf.context_tokens) { done = true; reason = "length"; break; }
                    if (ms_since(t0) >= budget) { break; }
                }
                r->gen_ms += ms_since(tg);
                if (!done) { return step_reply(id, pieces, "more"); }
                // the end: the codec's tail, then everything that is held goes
                gen_mix.flush();
                collect_audio(*r);
                if (!r->tagbuf.empty() && reason != "length") {
                    std::string rest = filter_tags(*r, "", true);
                    if (!rest.empty()) { r->reply += rest; pieces.push_back({{"kind", "text"}, {"text", rest}}); note_text(*r, rest, false); }
                }
                // the answer ends in text no audio follows, or the model wrote but never spoke: the
                // sentences without speech are read by the speech pass (text_done may already be set
                // here, by the end of the text in the loop, so it is not asked)
                if (r->text_run >= 3 || (r->mix_frames == 0 && !r->reply.empty())) { r->audio_ended = true; }
                r->text_done = true;
                note_text(*r, "", true);
                // when the model stopped speaking before it stopped writing, the sentences it did not
                // get to are read by the speech pass afterwards (the one the sentence it stopped in
                // belongs to, unless most of it was said)
                size_t unsaid_from = r->text_sentences.size();
                if (r->audio_ended && !r->text_sentences.empty() && r->rate > 0) {
                    const double spf = r->rate / 12.5;
                    const double made = (double) (r->sent_in_seg + r->pcm_held.size() / (size_t) r->channels) / spf;
                    const double quota = calib.frames_per_char * r->text_sentences.front().chars;
                    unsaid_from = made < 0.75 * quota ? 0 : 1;
                }
                std::vector<std::string> unsaid;
                for (size_t i = unsaid_from; i < r->text_sentences.size(); i++) { unsaid.push_back(r->text_sentences[i].text); }
                pump_audio(*r, pieces, true);
                const double total_ms = now_ms() - r->mix_t0;
                calib.note_rate(total_ms, r->mix_frames);
                if (reason != "length" && !r->audio_ended && !r->runaway) { calib.note_sentence(r->mix_chars, r->mix_frames); }
                VLOG("%s mixed: %d tokens, %d frames (%.1f s of audio) in %.0f ms, first text at %.0f ms, first audio at %.0f ms, %.0f ms per frame, %.2f frames per char",
                     r->id.c_str(), r->n_gen, r->mix_frames, r->mix_frames / 12.5, total_ms, r->mix_first_text, r->mix_first_audio,
                     r->mix_frames > 0 ? total_ms / r->mix_frames : 0.0, r->mix_chars > 0 ? r->mix_frames / r->mix_chars : 0.0);
                VLOG("%s mixed trace: %s", r->id.c_str(), r->mix_trace.c_str());
                (void) sl;
                if (!unsaid.empty() && reason != "length") {
                    VLOG("%s mixed: the model stopped speaking, %zu sentences are read afterwards", r->id.c_str(), unsaid.size());
                    r->sentences = std::move(unsaid);
                    r->next_sentence = 0;
                    r->st = St::Speak;
                    return step_reply(id, pieces, "more");
                }
                json out = step_reply(id, pieces, "done", reason.c_str());
                finish(r);
                return out;
            }
            if (r->st == St::Speak) {
                const bool got = take_pieces(*r, pieces);
                if (r->job_stop_speech) { r->next_sentence = r->sentences.size(); r->reason = "length"; }
                if (got) { return step_reply(id, pieces, "more"); }
                if (r->next_sentence >= r->sentences.size()) {
                    json out = step_reply(id, pieces, "done", r->reason.c_str());
                    finish(r);
                    return out;
                }
                std::string s = r->sentences[r->next_sentence++];
                start_job(r, [this, r, s]() { speak_sentence(r, s); });
                continue;
            }
            return err_reply(id, "bad-request", "finished");
        }
    }

    // ---- input / stop / drop ------------------------------------------------------------

    json input(int64_t id, const json & m) {
        std::string rid = m.value("request", std::string());
        auto it = reqs.find(rid);
        if (it == reqs.end()) { return err_reply(id, "bad-request", "unknown request"); }
        Request & r = *it->second;
        if (!r.stream || r.last_seen) { return err_reply(id, "bad-request", "no streamed audio expected"); }
        if (!m.contains("audio") || !m["audio"].is_string()) { return err_reply(id, "bad-request", "audio"); }
        std::vector<uint8_t> d;
        if (!b64_decode(m["audio"].get_ref<const std::string &>(), d)) { return err_reply(id, "bad-request", "audio"); }
        if (r.audio.data.size() + d.size() > (size_t) mf.max_request_bytes) { return err_reply(id, "bad-request", "too much audio"); }
        r.audio.data.insert(r.audio.data.end(), d.begin(), d.end());
        if (m.value("last", false)) {
            r.last_seen = true;
            if (r.audio.data.empty()) { reqs.erase(rid); return err_reply(id, "bad-request", "no audio"); }
        }
        return {{"id", id}, {"ok", true}};
    }

    json stop(int64_t id, const std::string & rid) {
        auto it = reqs.find(rid);
        if (it != reqs.end()) {
            std::shared_ptr<Request> r = it->second;
            r->cancelled = true;
            reqs.erase(it);
            bool running;
            { std::lock_guard<std::mutex> g(mu); running = job_active && job_req == r; }
            if (running) {
                abort_flag = true;  // the decode in progress ends at its next check; reap() cleans up
            } else {
                finish_cancelled(*r, false);
            }
        }
        return {{"id", id}, {"ok", true}};
    }

    json drop(int64_t id, const std::string & conv) {
        for (int i = 0; i < n_slots && loaded; i++) {
            if (slots[i].conv == conv) {
                if (slots[i].busy) { slots[i].drop_when_free = true; } else { forget_conversation(i, false); }
            }
        }
        return {{"id", id}, {"ok", true}};
    }

    json handle(const json & m) {
        const int64_t id = m["id"].get<int64_t>();
        try {
            reap();
            std::string op = m.value("op", std::string());
            json r;
            if (op == "hello") { r = hello(id); }
            else if (op == "load") { r = load(id); }
            else if (op == "begin") { r = begin(id, m); }
            else if (op == "step") { r = loaded ? step(id, m.value("request", std::string())) : err_reply(id, "no-model", "not loaded"); }
            else if (op == "input") { r = input(id, m); }
            else if (op == "stop") { r = stop(id, m.value("request", std::string())); }
            else if (op == "drop") { r = drop(id, m.value("conversation", std::string())); }
            else { r = err_reply(id, "bad-request", "unknown op"); }
            if (!dropped.empty() && r.contains("ok")) {
                r["dropped"] = dropped;
                dropped.clear();
            }
            return r;
        } catch (const EngineError & e) {
            return err_reply(id, e.code, e.message);
        } catch (const std::exception & e) {
            return err_reply(id, "failed", e.what());
        }
    }
};

Engine::Engine(Manifest m, bool ok, std::string e) : impl_(new EngineImpl(std::move(m), ok, std::move(e))) {}
Engine::~Engine() = default;
json Engine::handle(const json & msg) { return impl_->handle(msg); }
