// SPDX-License-Identifier: GPL-2.0-or-later
//! The connection to the assistant service (spec 002 FR-001: only the public interface, through
//! the client library). One thread owns the connection and runs one question at a time; what
//! happens is sent to the window as messages. Stopping goes over a second handle of the same
//! socket, so it works while the thread waits for the service.

use crate::media::Picked;
use crate::tools::{Call, Provider};
use glassine_assistant_client::{b64, Canceller, Client, Error, Options, Request};
use serde_json::{json, Value};
use std::sync::mpsc;

/// A question for the model: the words (typed, written or transcribed) and the images.
#[derive(Clone, Debug, Default)]
pub struct Question {
    pub text: String,
    pub images: Vec<Picked>,
    /// also have the answer spoken (`options.speak`): text and speech come together, in one request
    pub aloud: bool,
    /// the tool providers it may use (spec 003); such an answer is not spoken as it is written
    pub tools: Vec<String>,
}

impl Question {
    pub fn text(t: &str) -> Question {
        Question { text: t.to_string(), ..Question::default() }
    }
}

/// A spoken question: what was recorded (`pcm_s16le`, mono, at `rate`), with what was typed or
/// written before it and the images, all one question.
#[derive(Clone, Debug)]
pub struct Voiced {
    pub rate: u32,
    pub pcm: Vec<u8>,
    pub prefix: String,
    pub images: Vec<Picked>,
    pub aloud: bool,
    pub tools: Vec<String>,
}

/// What the window asks of the service thread.
#[derive(Debug)]
pub enum Cmd {
    Ask(Question),
    /// transcribe the recording, then ask what it said
    Voice(Voiced),
    /// read this text aloud (`speak`)
    Speak(String),
    /// forget the conversation (the service's and the history kept for it)
    New,
    /// go on with a kept conversation: what was asked and answered in it
    Open(Vec<(String, String)>),
}

/// What the service thread tells the window.
pub enum Msg {
    /// the handle to stop requests with
    Connected(Canceller),
    /// the question (or the transcription, or the speech) runs as this request
    Started(Request),
    Loading,
    Running,
    Text(String),
    /// the words of a spoken question
    Transcript(String),
    /// a sentence of speech: `pcm_s16le` bytes, interleaved `channels`, at `rate`
    Audio {
        rate: u32,
        channels: u32,
        pcm: Vec<u8>,
    },
    /// a tool call began, went on, or waits for the person's yes
    Tool(Call),
    /// the tool providers of the system
    Providers(Vec<Provider>),
    End(String),
    Failed {
        code: Option<String>,
        permission: Option<String>,
    },
    /// the speech of player number `.0` is over (sent by the window's own player)
    Spoken(u64),
    /// what the system's file or screenshot dialog came to
    Picked(crate::portal::Pick),
    /// the sound could not be played (words for the person)
    SoundFailed(String),
    /// what the service says about the model installation (spec 002 Scenario 7)
    Model(crate::model::ModelState),
    /// the person's tap on Download or Stop could not be carried out (words for the person)
    ModelFailed(&'static str),
    /// the licence text was (not) opened
    LicenseOpened(bool),
}

/// The code of a failure the app itself found: the recording had no words in it.
pub const HEARD_NOTHING: &str = "heard-nothing";

fn failure(e: &Error) -> Msg {
    match e {
        Error::Service { code, permission, .. } => {
            Msg::Failed { code: Some(code.clone()), permission: permission.clone() }
        }
        _ => Msg::Failed { code: None, permission: None },
    }
}

fn image_json(p: &Picked) -> Value {
    json!({"format": p.format, "data": b64::encode(&p.bytes)})
}

/// The `input` of a conversation turn.
pub fn turn_input(text: &str, images: &[Picked]) -> Value {
    let mut input = json!({});
    if !text.trim().is_empty() {
        input["text"] = json!(text);
    }
    if !images.is_empty() {
        input["images"] = Value::Array(images.iter().map(image_json).collect());
    }
    input
}

/// What the person said before, as the standing instruction of a conversation the service
/// had to drop (docs/service.md, Conversations): the earlier turns are sent again.
pub fn instruction(history: &[(String, String)]) -> Option<String> {
    if history.is_empty() {
        return None;
    }
    let mut s = String::from("This conversation is already going on. What was said so far:\n");
    for (q, a) in history {
        s.push_str(&format!("Person: {q}\nAssistant: {a}\n"));
    }
    // the oldest turns go first when it grows long
    while s.len() > 8000 {
        match s.find("\nPerson: ").and_then(|i| s[i + 1..].find("\nPerson: ").map(|j| i + 1 + j)) {
            Some(cut) => s = format!("What was said so far (the start is left out):{}", &s[cut..]),
            None => break,
        }
    }
    Some(s)
}

struct Worker {
    tx: Box<dyn Fn(Msg) + Send>,
    client: Option<Client>,
    conversation: Option<String>,
    history: Vec<(String, String)>,
}

impl Worker {
    fn client(&mut self) -> Result<&mut Client, Error> {
        if self.client.is_none() {
            let c = Client::connect()?; // starts the service on demand
            if let Ok(canceller) = c.canceller() {
                (self.tx)(Msg::Connected(canceller));
            }
            self.client = Some(c);
            self.conversation = None;
        }
        Ok(self.client.as_mut().unwrap())
    }

    fn open(&mut self) -> Result<String, Error> {
        if let Some(c) = &self.conversation {
            return Ok(c.clone());
        }
        let ins = instruction(&self.history);
        let id = self.client()?.conversation_open(ins.as_deref())?;
        self.conversation = Some(id.clone());
        Ok(id)
    }

    fn start(&mut self, q: &Question) -> Result<Request, Error> {
        let mut opts = Options { tools: q.tools.clone(), ..Options::default() };
        if q.aloud && q.tools.is_empty() {
            opts = opts.option("speak", true);
        }
        let input = turn_input(&q.text, &q.images);
        for attempt in 0..2 {
            let conv = self.open()?;
            match self.client()?.conversation_turn_input(&conv, input.clone(), &opts) {
                // the service dropped the conversation (it was released while idle): open
                // a new one, with the earlier turns, and ask again
                Err(Error::Service { code, .. }) if code == "not-yours" && attempt == 0 => self.conversation = None,
                r => return r,
            }
        }
        unreachable!()
    }

    /// Reads the events of `req` to its end: text and audio go to the window as they come.
    /// Returns the answer's text and why it ended, `None` when it failed (already told).
    fn follow(&mut self, req: &Request, show_text: bool) -> Option<(String, String)> {
        let mut answer = String::new();
        loop {
            let ev = match self.client.as_mut().map(|c| c.next_event()) {
                Some(Ok(ev)) => ev,
                Some(Err(e)) => {
                    self.client = None;
                    (self.tx)(failure(&e));
                    return None;
                }
                None => return None,
            };
            if ev.request.as_deref() != Some(&req.id) {
                continue; // `conversation.dropped` and the like: seen at the next question
            }
            match ev.kind.as_str() {
                "state" => match ev.body["state"].as_str() {
                    Some("loading") => (self.tx)(Msg::Loading),
                    _ => (self.tx)(Msg::Running),
                },
                "piece" => match ev.body["kind"].as_str() {
                    Some("text") => {
                        let t = ev.body["text"].as_str().unwrap_or("");
                        answer.push_str(t);
                        // a transcription is not an answer: the window gets it as `Transcript`
                        if show_text {
                            (self.tx)(Msg::Text(t.to_string()));
                        }
                    }
                    Some("audio") => {
                        let pcm = b64::decode(ev.body["data"].as_str().unwrap_or("")).unwrap_or_default();
                        if !pcm.is_empty() {
                            (self.tx)(Msg::Audio {
                                rate: ev.body["rate"].as_u64().unwrap_or(24000) as u32,
                                channels: ev.body["channels"].as_u64().unwrap_or(1) as u32,
                                pcm,
                            });
                        }
                    }
                    // `partial` (a provisional transcription) and kinds not known yet: ignored
                    _ => {}
                },
                "tool" => {
                    if let Some(c) = Call::from_event(&ev.body) {
                        (self.tx)(Msg::Tool(c));
                    }
                }
                "end" => return Some((answer, ev.body["reason"].as_str().unwrap_or("finished").to_string())),
                "error" => {
                    let e: &Value = &ev.body["error"];
                    (self.tx)(Msg::Failed {
                        code: e["code"].as_str().map(str::to_string),
                        permission: e["permission"].as_str().map(str::to_string),
                    });
                    return None;
                }
                _ => {}
            }
        }
    }

    /// Starts a request and tells the window; on a refusal tells that instead.
    fn begin(&mut self, capability: &str, input: Value, o: &Options) -> Option<Request> {
        let r = match self.client().and_then(|c| c.start(capability, input, o)) {
            Ok(r) => r,
            Err(e) => {
                if !matches!(e, Error::Service { .. }) {
                    self.client = None;
                }
                (self.tx)(failure(&e));
                return None;
            }
        };
        (self.tx)(Msg::Started(r.clone()));
        Some(r)
    }

    fn ask(&mut self, q: &Question) {
        let req = match self.start(q) {
            Ok(r) => r,
            Err(e) => {
                if !matches!(e, Error::Service { .. }) {
                    self.client = None;
                }
                return (self.tx)(failure(&e));
            }
        };
        (self.tx)(Msg::Started(req.clone()));
        if let Some((answer, reason)) = self.follow(&req, true) {
            if reason != "stopped" || !answer.is_empty() {
                self.history.push((q.text.clone(), answer));
            }
            (self.tx)(Msg::End(reason));
        }
    }

    /// A spoken question: the recording is transcribed, then what it said is asked.
    fn voice(&mut self, v: Voiced) {
        let input = json!({"audio": {"format": "pcm_s16le", "rate": v.rate, "data": b64::encode(&v.pcm)}});
        let Some(req) = self.begin("transcribe", input, &Options::default()) else { return };
        let Some((said, reason)) = self.follow(&req, false) else { return };
        if reason == "stopped" {
            return (self.tx)(Msg::End(reason));
        }
        let said = said.trim().to_string();
        if said.is_empty() {
            return (self.tx)(Msg::Failed { code: Some(HEARD_NOTHING.into()), permission: None });
        }
        (self.tx)(Msg::Transcript(said.clone()));
        let text = if v.prefix.trim().is_empty() { said } else { format!("{} {said}", v.prefix.trim()) };
        self.ask(&Question { text, images: v.images, aloud: v.aloud, tools: v.tools });
    }

    /// Reading an answer aloud: the speech comes as audio pieces, sentence by sentence.
    fn speak(&mut self, text: &str) {
        let Some(req) = self.begin("speak", json!({"text": text}), &Options::default()) else { return };
        if let Some((_, reason)) = self.follow(&req, false) {
            (self.tx)(Msg::End(reason));
        }
    }

    fn new_conversation(&mut self) {
        self.history.clear();
        if let (Some(conv), Some(c)) = (self.conversation.take(), self.client.as_mut()) {
            let _ = c.conversation_close(&conv);
        }
    }
}

/// Starts the thread. `tx` delivers a message to the window (and wakes it).
pub fn spawn(tx: impl Fn(Msg) + Send + 'static) -> mpsc::Sender<Cmd> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();
    std::thread::spawn(move || {
        let mut w = Worker { tx: Box::new(tx), client: None, conversation: None, history: Vec::new() };
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                Cmd::Ask(q) => w.ask(&q),
                Cmd::Voice(v) => w.voice(v),
                Cmd::Speak(t) => w.speak(&t),
                Cmd::New => w.new_conversation(),
                Cmd::Open(history) => {
                    w.new_conversation();
                    w.history = history;
                }
            }
        }
    });
    cmd_tx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_history_no_instruction() {
        assert!(instruction(&[]).is_none());
    }

    #[test]
    fn the_instruction_carries_the_earlier_turns() {
        let i = instruction(&[("Who are you?".into(), "An assistant.".into())]).unwrap();
        assert!(i.contains("Person: Who are you?") && i.contains("Assistant: An assistant."));
    }

    #[test]
    fn a_long_history_is_cut_from_the_start() {
        let h: Vec<(String, String)> = (0..200).map(|i| (format!("question {i}"), "x".repeat(200))).collect();
        let i = instruction(&h).unwrap();
        assert!(i.len() < 9000);
        assert!(i.contains("question 199") && !i.contains("question 0\n"));
    }
}
