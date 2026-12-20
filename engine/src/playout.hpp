// SPDX-License-Identifier: GPL-2.0-or-later
#pragma once
// When may a sentence of speech start playing? (docs/engine.md, "Speech without gaps")
//
// The voice is made slower than it plays (on the tablet one 80 ms frame takes 190 to 230 ms), so a
// sentence that starts at its first frames runs dry. The engine holds the frames of a sentence back
// and sends them when the rest is sure to arrive before playback reaches it. Pure arithmetic, no model.
#include <algorithm>
#include <cmath>
#include <cstddef>

namespace playout {

constexpr double FRAME_MS = 80.0;    // one audio frame of the voice (12.5 per second)
constexpr double MIN_REMAINING = 6;  // frames still to come in a sentence that is not finished, however short its text
constexpr double UNKNOWN_TAIL = 40;  // characters assumed to follow in a sentence whose end has not been written yet

// What the engine has measured of the voice: made frames per time, frames per character of text.
struct Calibration {
    double ms_per_frame;       // wall time per frame, with the text steps and the waiting between steps
    double frames_per_char;
    int frames_seen = 0;       // frames behind ms_per_frame (the prior counts as 0)

    Calibration(double prior_ms_per_frame = 250, double prior_frames_per_char = 1.0)
        : ms_per_frame(prior_ms_per_frame), frames_per_char(prior_frames_per_char) {}

    // the rate of a running request: the prior until 24 frames are seen, then the measurement
    double blended_ms_per_frame(double measured_ms, int frames) const {
        if (frames <= 0 || measured_ms <= 0) { return ms_per_frame; }
        const double w = std::min(1.0, frames / 24.0);
        return (1 - w) * ms_per_frame + w * measured_ms / frames;
    }
    // a request is over: its rate joins the calibration (half and half, so one odd run does not rule)
    void note_rate(double measured_ms, int frames) {
        if (frames < 12 || measured_ms <= 0) { return; }
        ms_per_frame = 0.5 * ms_per_frame + 0.5 * measured_ms / frames;
        frames_seen += frames;
    }
    // a finished sentence: its frames per character (short ones say little: ignored)
    void note_sentence(double chars, double frames) {
        if (chars < 12 || frames < 6) { return; }
        frames_per_char = 0.5 * frames_per_char + 0.5 * frames / chars;
    }
    // what the plan uses: a little above the measurement, longer text means later starts
    double planned_frames_per_char() const { return frames_per_char * 1.1; }
};

// The playback clock of what the engine has sent: when everything sent will have been played,
// assuming the consumer plays it at once and in order.
struct Clock {
    double end_ms = 0;
    void sent(double now_ms, double duration_ms) { end_ms = std::max(end_ms, now_ms) + duration_ms; }
    double start_of_next(double now_ms) const { return std::max(now_ms, end_ms); }
};

struct Sentence {
    double chars = 0;       // characters of its text known so far
    bool text_complete = true;  // its text is all there (a sentence of a mixed answer may still be written)
    int frames_done = 0;    // frames made and held back
    bool finished = false;  // the voice has made all of its frames
};

// The frames the sentence will have in all, as far as can be told: at least what is there plus a
// little, never fewer than the text length says, more when the end of the text is not known.
inline double expected_frames(const Sentence & s, double frames_per_char) {
    if (s.finished) { return s.frames_done; }
    const double chars = s.chars + (s.text_complete ? 0.0 : UNKNOWN_TAIL);
    return std::max(frames_per_char * chars, s.frames_done + MIN_REMAINING);
}

// True when the held frames of the sentence may go out now.
//   now_ms       the time now; play_end_ms when what was sent before has played (Clock::end_ms)
//   ms_per_frame how long the voice takes per frame (Calibration::blended_ms_per_frame)
//   safety       > 1: the margin on the time the rest takes
//   min_frames   the least that is sent (a piece worth sending)
// The frames of the sentence are made one after the other, slower than they play, so the last one
// is the one that arrives latest compared with when it is needed: playing from `start` on, frame i
// (counting from 0) is needed at start + i * 80 ms. The sentence may start when the last frame is
// there by then.
inline bool may_start(const Sentence & s, double now_ms, double play_end_ms, double ms_per_frame, double frames_per_char,
                      double safety, int min_frames) {
    if (s.frames_done <= 0) { return false; }
    if (s.finished) { return true; }
    if (s.frames_done < min_frames) { return false; }
    const double total = expected_frames(s, frames_per_char);
    const double ready = now_ms + (total - s.frames_done) * ms_per_frame * safety;  // the last frame is made
    const double start = std::max(now_ms, play_end_ms);
    const double needed = start + (total - 1) * FRAME_MS;                            // playback gets to it
    return ready <= needed;
}

}  // namespace playout
