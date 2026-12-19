// SPDX-License-Identifier: GPL-2.0-or-later
//! The conversation as the app shows it: the questions, the answers as they grow, and the plain
//! words for everything that can go wrong (spec 002 FR-004, FR-010).

/// What the service is doing for the question that is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// sent, nothing back yet
    Waiting,
    /// the model is being loaded (service `state: loading`)
    Loading,
    /// the answer is coming in
    Running,
}

#[derive(Clone, Debug, Default)]
pub struct Turn {
    pub question: String,
    /// everything the service sent so far
    pub answer: String,
    /// how many bytes of `answer` are shown: whole words only, until the answer is over
    pub shown: usize,
    pub finished: bool,
    /// a short plain note under the answer (`stopped`, cut short, declined)
    pub note: Option<String>,
    /// the plain words of a failure, shown instead of an empty answer
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Chat {
    pub turns: Vec<Turn>,
    /// the phase of the last turn while it runs
    pub phase: Option<Phase>,
}

impl Chat {
    pub fn busy(&self) -> bool {
        self.phase.is_some()
    }

    /// A new question; its answer starts empty.
    pub fn ask(&mut self, question: &str) {
        self.turns.push(Turn { question: question.trim().to_string(), ..Turn::default() });
        self.phase = Some(Phase::Waiting);
    }

    pub fn clear(&mut self) {
        *self = Chat::default();
    }

    fn last(&mut self) -> Option<&mut Turn> {
        self.turns.last_mut()
    }

    pub fn set_phase(&mut self, p: Phase) {
        if self.phase.is_some() {
            self.phase = Some(p);
        }
    }

    /// More answer text. Only whole words are shown (the part up to the last white space), so
    /// the answer grows word by word and a line changes once per word, never per letter.
    pub fn push_text(&mut self, text: &str) {
        let Some(t) = self.last() else { return };
        t.answer.push_str(text);
        t.shown = reveal(&t.answer);
        self.phase = Some(Phase::Running);
    }

    /// The answer is over (`finished`, `length`, `stopped`, `refused`).
    pub fn finish(&mut self, reason: &str) {
        let Some(t) = self.last() else { return };
        t.shown = t.answer.len();
        t.finished = true;
        t.note = match reason {
            "stopped" => Some("Stopped.".into()),
            "length" => Some("The answer was cut short.".into()),
            "refused" => Some("The assistant did not answer this.".into()),
            _ => None,
        };
        if t.answer.trim().is_empty() && t.note.is_none() {
            t.note = Some("The assistant had nothing to say.".into());
        }
        self.phase = None;
    }

    /// The question failed; `message` is the plain words (see [`plain`]).
    pub fn fail(&mut self, message: &str) {
        if let Some(t) = self.last() {
            t.shown = t.answer.len();
            t.finished = true;
            t.error = Some(message.to_string());
        }
        self.phase = None;
    }

    /// The question of the last turn when that one failed, to put it back in the input.
    pub fn failed_question(&self) -> Option<&str> {
        self.turns.last().filter(|t| t.error.is_some()).map(|t| t.question.as_str())
    }
}

/// The length of the part of `answer` that is whole words: up to and including the last
/// white space.
pub fn reveal(answer: &str) -> usize {
    answer.char_indices().rev().find(|(_, c)| c.is_whitespace()).map(|(i, c)| i + c.len_utf8()).unwrap_or(0)
}

/// What the person reads for a failure of the service: what happened and what they can do
/// (FR-010). `code` is the service's error code (docs/service.md), `permission` the one it
/// names with a permission error; `None` code: the service could not be reached.
pub fn plain(code: Option<&str>, permission: Option<&str>) -> &'static str {
    match (code, permission) {
        (None, _) => "The assistant could not be started. Try again in a moment.",
        (Some("permission-needed"), Some("background")) => {
            "The assistant works for this app only while it is in front. Open the app and try again."
        }
        (Some("permission-needed"), _) => "Allow this app to use the assistant in Settings, then try again.",
        (Some("not-allowed"), Some("background")) => {
            "This app may not use the assistant while it is in the background."
        }
        (Some("not-allowed"), _) => "This app is not allowed to use the assistant. You can allow it in Settings.",
        (Some("unknown-caller"), _) => {
            "The system could not tell which app is asking. Start the app from the launcher."
        }
        (Some("not-enough-memory"), _) => "Not enough free memory right now. Close an app and try again.",
        (Some("no-model"), _) => "No assistant model is installed.",
        (Some("unsupported"), _) => "The installed model can't do that.",
        (Some("too-large"), _) => "That is too much to send at once. Make the question shorter.",
        (Some("busy"), _) => "The assistant is busy with another answer. Wait a moment and try again.",
        (Some("unavailable"), _) => "The assistant stopped working. Try again in a moment.",
        (Some("not-yours"), _) | (Some("bad-request"), _) | (Some("unknown-method"), _) | (Some("failed"), _) => {
            "Something went wrong with that question. Try again."
        }
        (Some(_), _) => "The assistant could not answer. Try again.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_grows_by_whole_words() {
        let mut c = Chat::default();
        c.ask("Hi");
        c.push_text("Hel");
        assert_eq!(c.turns[0].shown, 0);
        c.push_text("lo wor");
        assert_eq!(&c.turns[0].answer[..c.turns[0].shown], "Hello ");
        c.push_text("ld");
        assert_eq!(&c.turns[0].answer[..c.turns[0].shown], "Hello ");
        c.push_text(" again");
        assert_eq!(&c.turns[0].answer[..c.turns[0].shown], "Hello world ");
        c.finish("finished");
        assert_eq!(&c.turns[0].answer[..c.turns[0].shown], "Hello world again");
        assert!(!c.busy());
    }

    #[test]
    fn reveal_handles_multibyte_and_newlines() {
        assert_eq!(reveal("Grüße\nund"), "Grüße\n".len());
        assert_eq!(reveal("word"), 0);
        assert_eq!(reveal(""), 0);
    }

    #[test]
    fn stop_and_empty_answers_say_something() {
        let mut c = Chat::default();
        c.ask("a");
        c.finish("stopped");
        assert_eq!(c.turns[0].note.as_deref(), Some("Stopped."));
        c.ask("b");
        c.finish("finished");
        assert!(c.turns[1].note.is_some(), "never an empty answer");
        c.ask("c");
        c.push_text("x y");
        c.finish("finished");
        assert!(c.turns[2].note.is_none());
    }

    #[test]
    fn a_failure_keeps_the_question() {
        let mut c = Chat::default();
        c.ask("  Why?  ");
        c.fail(plain(Some("not-enough-memory"), None));
        assert_eq!(c.failed_question(), Some("Why?"));
        assert!(!c.busy());
        c.ask("again");
        assert_eq!(c.failed_question(), None);
    }

    #[test]
    fn every_code_of_the_service_has_plain_words() {
        let codes = [
            "bad-request",
            "unknown-method",
            "unknown-caller",
            "permission-needed",
            "not-allowed",
            "not-yours",
            "not-enough-memory",
            "no-model",
            "unsupported",
            "too-large",
            "busy",
            "unavailable",
            "failed",
        ];
        for c in codes {
            let m = plain(Some(c), Some("use"));
            assert!(m.ends_with('.') && m.len() > 20, "{c}: {m}");
            assert!(!m.contains(&format!("{c}:")) && !m.contains("not-"), "no code names in the words: {m}");
        }
        assert_eq!(
            plain(Some("not-enough-memory"), None),
            "Not enough free memory right now. Close an app and try again."
        );
        assert_eq!(plain(Some("no-model"), None), "No assistant model is installed.");
        assert_ne!(plain(Some("permission-needed"), Some("background")), plain(Some("permission-needed"), Some("use")));
        assert!(plain(None, None).contains("could not be started"));
    }
}
