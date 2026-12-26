// SPDX-License-Identifier: GPL-2.0-or-later
// The rule that decides when a sentence of speech starts (engine/src/playout.hpp). make engine-unit
#include "audio.hpp"
#include "playout.hpp"

#include <cstdio>
#include <cstdlib>
#include <string>

using namespace playout;

static int fails = 0;
#define CHECK(c) do { if (!(c)) { std::printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #c); fails++; } } while (0)

static Sentence sent(double chars, int done, bool finished = false, bool complete = true) {
    Sentence s;
    s.chars = chars; s.frames_done = done; s.finished = finished; s.text_complete = complete;
    return s;
}

int main() {
    const double mpf = 210, fpc = 1.0, safety = 1.25;
    // nothing made: never; finished: always
    CHECK(!may_start(sent(80, 0), 0, 0, mpf, fpc, safety, 3));
    CHECK(may_start(sent(80, 70, true), 1000, 0, mpf, fpc, safety, 3));
    // a piece of the least size first
    CHECK(!may_start(sent(80, 2), 0, 0, 1, fpc, safety, 3));
    // fast voice (faster than playing): starts at once
    CHECK(may_start(sent(80, 3), 0, 0, 50, fpc, safety, 3));
    // slow voice, 80 characters = 80 frames: the first frames are not enough...
    CHECK(!may_start(sent(80, 3), 0, 0, mpf, fpc, safety, 3));
    CHECK(!may_start(sent(80, 30), 0, 0, mpf, fpc, safety, 3));
    // ...enough once the rest arrives before the playback gets there:
    // (80 - d) * 210 * 1.25 <= 79 * 80  -> d >= 56
    CHECK(!may_start(sent(80, 55), 0, 0, mpf, fpc, safety, 3));
    CHECK(may_start(sent(80, 57), 0, 0, mpf, fpc, safety, 3));
    // the rule is the same when the time has gone by: now only counts relative to the frames made
    CHECK(may_start(sent(80, 57), 9000, 0, mpf, fpc, safety, 3));
    // a sentence still playing before gives room: the next may be sent earlier
    CHECK(!may_start(sent(80, 20), 0, 0, mpf, fpc, safety, 3));
    CHECK(!may_start(sent(80, 20), 0, 8000, mpf, fpc, safety, 3));
    CHECK(may_start(sent(80, 20), 0, 10000, mpf, fpc, safety, 3));
    // play_end in the past is no room
    CHECK(!may_start(sent(80, 20), 5000, 1000, mpf, fpc, safety, 3));
    // more margin = later
    CHECK(may_start(sent(80, 57), 0, 0, mpf, fpc, 1.25, 3));
    CHECK(!may_start(sent(80, 57), 0, 0, mpf, fpc, 1.6, 3));
    // slower voice = later
    CHECK(!may_start(sent(80, 57), 0, 0, 300, fpc, safety, 3));
    // the text is longer than expected (more frames than characters): the sentence is not
    // over, a few more frames are always assumed to come
    {
        Sentence s = sent(20, 40);
        CHECK(expected_frames(s, fpc) == 46);
        CHECK(may_start(s, 0, 0, mpf, fpc, safety, 3));  // 6 frames to go: 1.6 s, there long before 3.6 s of playback
        CHECK(!may_start(sent(20, 40), 0, 0, 900, fpc, safety, 3));  // a very slow voice is not
    }
    // an unfinished text (mixed answer) is assumed to go on: later than the same text when complete
        CHECK(may_start(sent(40, 34, false, true), 0, 0, mpf, fpc, safety, 3));
    CHECK(!may_start(sent(40, 34, false, false), 0, 0, mpf, fpc, safety, 3));
    // longer text per frame in the plan = later
    CHECK(!may_start(sent(80, 57), 0, 0, mpf, 1.2, safety, 3));

    // the playback clock
    Clock c;
    CHECK(c.start_of_next(100) == 100);
    c.sent(100, 480);
    CHECK(c.end_ms == 580);
    CHECK(c.start_of_next(300) == 580);
    c.sent(300, 80);   // follows the first, plays at once after it
    CHECK(c.end_ms == 660);
    c.sent(2000, 80);  // the playback had run dry: starts when sent
    CHECK(c.end_ms == 2080);

    // calibration
    Calibration cal(250, 1.0);
    CHECK(cal.blended_ms_per_frame(0, 0) == 250);
    CHECK(cal.blended_ms_per_frame(1200, 12) == 0.5 * 250 + 0.5 * 100);
    CHECK(cal.blended_ms_per_frame(4800, 24) == 200);
    cal.note_rate(4800, 24);
    CHECK(cal.ms_per_frame == 225);
    cal.note_rate(100, 3);  // too short to say anything
    CHECK(cal.ms_per_frame == 225);
    cal.note_sentence(50, 40);
    CHECK(cal.frames_per_char == 0.9);
    cal.note_sentence(5, 40);  // too short
    CHECK(cal.frames_per_char == 0.9);
    CHECK(cal.planned_frames_per_char() > cal.frames_per_char);

    // the text of a mixed answer into sentences, while it is written
    {
        std::string open = "Der Himmel ist blau. Es ", out;
        CHECK(take_sentence(open, out) && out == "Der Himmel ist blau." && open == "Es ");
        CHECK(!take_sentence(open, out));                      // no end yet
        open = "Ein Satz ohne Ende. ";
        CHECK(take_sentence(open, out) && open.empty());
        open = "Um 3.5 Uhr";
        CHECK(!take_sentence(open, out));                      // a decimal point is no end
        open = "Hi. Das ist ein langer Satz!\nNoch einer";
        CHECK(take_sentence(open, out) && out == "Hi. Das ist ein langer Satz!");  // short ones join the next
        CHECK(utf8_length("Größe") == 5);
    }

    // the language of a text: by script, by common words, none when unclear
    CHECK(text_language("Der Himmel ist blau, weil das Licht in der Luft gestreut wird.") == "de");
    CHECK(text_language("The sky is blue because the light is scattered in the air.") == "en");
    CHECK(text_language("Le ciel est bleu parce que la lumi\u00e8re est diffus\u00e9e dans les airs.") == "fr");
    CHECK(text_language("El cielo es azul porque la luz se dispersa en el aire.") == "es");
    CHECK(text_language("Il cielo \u00e8 blu perch\u00e9 la luce si diffonde nella aria.") == "it");
    CHECK(text_language("\u041d\u0435\u0431\u043e \u0441\u0438\u043d\u0435\u0435") == "ru");
    CHECK(text_language("\u7a7a\u306f\u9752\u3044\u3067\u3059") == "ja");
    CHECK(text_language("\u5929\u7a7a\u662f\u84dd\u8272\u7684") == "zh");
    // short messages, with typos too
    CHECK(text_language("Wir trefen uns morgen um acht Ur am Banhof.") == "de");
    CHECK(text_language("Bitte ruf mich zur\u00fcck, wenn du Zeit hast.") == "de");
    CHECK(text_language("Schick mir bitte die Unterlagen bis Freitag.") == "de");
    CHECK(text_language("Thank you very much for your quick answer.") == "en");
    CHECK(text_language("I am so late, was in the train.") == "en");
    CHECK(text_language("Merci beaucoup pour ta r\u00e9ponse rapide.") == "fr");
    CHECK(text_language("\u00bfPuedes comprar leche y pan, por favor?") == "es");
    CHECK(text_language("Dzi\u0119kuj\u0119 za szybk\u0105 odpowied\u017a.") == "pl");
    CHECK(text_language("Kaffee").empty());
    CHECK(text_language("").empty());
    CHECK(text_language("12:30, 4 + 4 = 8").empty());
    CHECK(text_language("\xc3").empty());  // cut off in a character
    CHECK(language_name("th") == "Thai");

    if (fails) { std::printf("%d failed\n", fails); return 1; }
    std::printf("playout: ok\n");
    return 0;
}
