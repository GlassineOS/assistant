// SPDX-License-Identifier: GPL-2.0-or-later
//! The conversation as the app shows it: the questions, the answers as they grow, and the plain
//! words for everything that can go wrong (spec 002 FR-004, FR-010).

use crate::media::Thumb;
use crate::tools::{Call, CallState};

/// What the service is doing for the question that is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// sent, nothing back yet
    Waiting,
    /// the model is being loaded (service `state: loading`)
    Loading,
    /// the answer is coming in
    Running,
    /// a spoken question is being turned into words
    Transcribing,
}

#[derive(Clone, Debug, Default)]
pub struct Turn {
    pub question: String,
    /// the small pictures of the images that went with the question
    pub images: Vec<Thumb>,
    /// the question was spoken (its answer is read aloud when the person wants that)
    pub spoken: bool,
    /// the tools the model used for the answer (spec 003)
    pub calls: Vec<Call>,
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

impl Turn {
    /// No call goes on when the answer is over.
    fn end_calls(&mut self) {
        for c in self.calls.iter_mut().filter(|c| matches!(c.state, CallState::Running | CallState::Ask)) {
            c.state = CallState::Stopped;
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Chat {
    pub turns: Vec<Turn>,
    /// the phase of the last turn while it runs
    pub phase: Option<Phase>,
    /// the turn whose answer is being read aloud
    pub speaking: Option<usize>,
}

impl Chat {
    pub fn busy(&self) -> bool {
        self.phase.is_some()
    }

    /// A new question; its answer starts empty.
    pub fn ask(&mut self, question: &str) {
        self.ask_with(question, Vec::new());
    }

    /// A new question with images.
    pub fn ask_with(&mut self, question: &str, images: Vec<Thumb>) {
        self.turns.push(Turn { question: question.trim().to_string(), images, ..Turn::default() });
        self.phase = Some(Phase::Waiting);
    }

    /// A spoken question: its words are not known until they are transcribed.
    pub fn ask_spoken(&mut self, prefix: &str, images: Vec<Thumb>) {
        self.turns.push(Turn { question: prefix.trim().to_string(), images, spoken: true, ..Turn::default() });
        self.phase = Some(Phase::Transcribing);
    }

    /// The words of a spoken question arrived (after what was typed or written before).
    pub fn transcribed(&mut self, words: &str) {
        if let Some(t) = self.last() {
            let mut q = t.question.trim().to_string();
            if !q.is_empty() {
                q.push(' ');
            }
            q.push_str(words.trim());
            t.question = q;
        }
        self.phase = Some(Phase::Waiting);
    }

    /// Whether the last turn's question is still being turned into words.
    pub fn transcribing(&self) -> bool {
        self.phase == Some(Phase::Transcribing)
    }

    /// The answer of turn `i` is being read aloud (`None`: silence).
    pub fn set_speaking(&mut self, i: Option<usize>) {
        self.speaking = i;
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

    /// A tool call of the running answer began or went on.
    pub fn tool(&mut self, c: Call) {
        let Some(t) = self.last().filter(|t| !t.finished) else { return };
        match t.calls.iter_mut().find(|o| o.id == c.id) {
            Some(o) => *o = c,
            None => t.calls.push(c),
        }
    }

    /// The call the person is asked about now.
    pub fn asking(&self) -> Option<&str> {
        let t = self.turns.last().filter(|t| !t.finished)?;
        t.calls.iter().find(|c| c.state == CallState::Ask).map(|c| c.id.as_str())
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
        t.end_calls();
        t.note = match reason {
            "stopped" => Some(tr!("Stopped.").into()),
            "length" => Some(tr!("The answer was cut short.").into()),
            "refused" => Some(tr!("The assistant did not answer this.").into()),
            _ => None,
        };
        if t.answer.trim().is_empty() && t.note.is_none() {
            t.note = Some(tr!("The assistant had nothing to say.").into());
        }
        self.phase = None;
    }

    /// The question failed; `message` is the plain words (see [`plain`]).
    pub fn fail(&mut self, message: &str) {
        if let Some(t) = self.last() {
            t.shown = t.answer.len();
            t.finished = true;
            t.end_calls();
            t.error = Some(message.to_string());
        }
        self.phase = None;
    }

    /// The question of the last turn when that one failed, to put it back in the input.
    pub fn failed_question(&self) -> Option<&str> {
        self.turns.last().filter(|t| t.error.is_some() && !t.question.is_empty()).map(|t| t.question.as_str())
    }

    /// The text of an answer that can be read aloud: it is over, there is text.
    pub fn readable(&self, i: usize) -> Option<&str> {
        self.turns
            .get(i)
            .filter(|t| t.finished && t.error.is_none() && !t.answer.trim().is_empty())
            .map(|t| t.answer.trim())
    }
}

/// The length of the part of `answer` that is whole words: up to and including the last
/// white space, or all of it when it ends with the mark that closes a sentence (the last word
/// of an answer has no white space after it, and with speech the answer only ends once its
/// last sentence is spoken).
pub fn reveal(answer: &str) -> usize {
    if answer.ends_with(['.', '!', '?', '…', ':', ';']) {
        return answer.len();
    }
    answer.char_indices().rev().find(|(_, c)| c.is_whitespace()).map(|(i, c)| i + c.len_utf8()).unwrap_or(0)
}

/// What a request was for: the words of "the installed model can't do that" depend on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Text,
    Image,
    Voice,
    Speak,
    /// with tools
    Tools,
}

/// [`plain`], for what the request was about: an `unsupported` or `too-large` refusal says
/// which part the installed model or the service did not take.
pub fn plain_for(ask: Ask, code: Option<&str>, permission: Option<&str>) -> &'static str {
    match (ask, code) {
        (Ask::Image, Some("unsupported")) => tr!("The installed model can't look at images. Ask with words only."),
        (Ask::Voice, Some("unsupported")) => {
            tr!("The installed model can't understand speech. Type or write your question.")
        }
        (Ask::Speak, Some("unsupported")) => tr!("The installed model has no voice to read aloud."),
        (Ask::Tools, Some("unsupported")) => {
            tr!("The installed model can't use tools. Switch them off for this conversation.")
        }
        (Ask::Image, Some("too-large")) => tr!("That image is too large to send. Choose a smaller one."),
        (Ask::Voice, Some("too-large")) => tr!("That recording is too long. Hold the button for a shorter question."),
        (Ask::Speak, Some("too-large")) => tr!("That answer is too long to read aloud at once."),
        (Ask::Voice, Some("bad-request")) => {
            tr!("The recording could not be understood. Hold the button and try again.")
        }
        (Ask::Image, Some("bad-request")) => tr!("The image could not be read. Choose another one."),
        _ => plain(code, permission),
    }
}

/// What the person reads for a failure of the service: what happened and what they can do
/// (FR-010). `code` is the service's error code (docs/service.md), `permission` the one it
/// names with a permission error; `None` code: the service could not be reached.
pub fn plain(code: Option<&str>, permission: Option<&str>) -> &'static str {
    match (code, permission) {
        (None, _) => tr!("The assistant could not be started. Try again in a moment."),
        (Some("permission-needed"), Some("background")) => {
            tr!("The assistant works for this app only while it is in front. Open the app and try again.")
        }
        (Some("permission-needed" | "not-allowed"), Some("tools")) => {
            tr!("This app may not use the system's tools. Switch them off for this conversation, or allow it in Settings.")
        }
        (Some("permission-needed"), _) => tr!("Allow this app to use the assistant in Settings, then try again."),
        (Some("not-allowed"), Some("background")) => {
            tr!("This app may not use the assistant while it is in the background.")
        }
        (Some("not-allowed"), _) => tr!("This app is not allowed to use the assistant. You can allow it in Settings."),
        (Some("unknown-caller"), _) => {
            tr!("The system could not tell which app is asking. Start the app from the launcher.")
        }
        (Some("not-enough-memory"), _) => tr!("Not enough free memory right now. Close an app and try again."),
        (Some("no-model"), _) => tr!("No assistant model is installed."),
        (Some("unsupported"), _) => tr!("The installed model can't do that."),
        (Some("too-large"), _) => tr!("That is too much to send at once. Make the question shorter."),
        (Some("busy"), _) => tr!("The assistant is busy with another answer. Wait a moment and try again."),
        (Some("unavailable"), _) => tr!("The assistant stopped working. Try again in a moment."),
        (Some("not-yours"), _) | (Some("bad-request"), _) | (Some("unknown-method"), _) | (Some("failed"), _) => {
            tr!("Something went wrong with that question. Try again.")
        }
        (Some(_), _) => tr!("The assistant could not answer. Try again."),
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
        assert_eq!(reveal("Das Neue Rathaus."), "Das Neue Rathaus.".len());
        assert_eq!(reveal("Wirklich?"), "Wirklich?".len());
        assert_eq!(reveal("Das Neue Rath"), "Das Neue ".len());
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
