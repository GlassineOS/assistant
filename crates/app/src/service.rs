// SPDX-License-Identifier: GPL-2.0-or-later
//! The connection to the assistant service (spec 002 FR-001: only the public interface, through
//! the client library). One thread owns the connection and runs one question at a time; what
//! happens is sent to the window as messages. Stopping goes over a second handle of the same
//! socket, so it works while the thread waits for the service.

use glassine_assistant_client::{Canceller, Client, Error, Request};
use serde_json::Value;
use std::sync::mpsc;

/// What the window asks of the service thread.
#[derive(Debug)]
pub enum Cmd {
    Ask(String),
    /// forget the conversation (the service's and the history kept for it)
    New,
}

/// What the service thread tells the window.
pub enum Msg {
    /// the handle to stop requests with
    Connected(Canceller),
    /// the question runs as this request
    Started(Request),
    Loading,
    Running,
    Text(String),
    End(String),
    Failed {
        code: Option<String>,
        permission: Option<String>,
    },
}

fn failure(e: &Error) -> Msg {
    match e {
        Error::Service { code, permission, .. } => {
            Msg::Failed { code: Some(code.clone()), permission: permission.clone() }
        }
        _ => Msg::Failed { code: None, permission: None },
    }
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

    fn start(&mut self, text: &str) -> Result<Request, Error> {
        let opts = glassine_assistant_client::Options::default();
        for attempt in 0..2 {
            let conv = self.open()?;
            match self.client()?.conversation_turn(&conv, text, &opts) {
                // the service dropped the conversation (it was released while idle): open
                // a new one, with the earlier turns, and ask again
                Err(Error::Service { code, .. }) if code == "not-yours" && attempt == 0 => self.conversation = None,
                r => return r,
            }
        }
        unreachable!()
    }

    fn ask(&mut self, text: &str) {
        let req = match self.start(text) {
            Ok(r) => r,
            Err(e) => {
                if !matches!(e, Error::Service { .. }) {
                    self.client = None;
                }
                return (self.tx)(failure(&e));
            }
        };
        (self.tx)(Msg::Started(req.clone()));
        let mut answer = String::new();
        loop {
            let ev = match self.client.as_mut().map(|c| c.next_event()) {
                Some(Ok(ev)) => ev,
                Some(Err(e)) => {
                    self.client = None;
                    return (self.tx)(failure(&e));
                }
                None => return,
            };
            if ev.request.as_deref() != Some(&req.id) {
                continue; // `conversation.dropped` and the like: seen at the next question
            }
            match ev.kind.as_str() {
                "state" => match ev.body["state"].as_str() {
                    Some("loading") => (self.tx)(Msg::Loading),
                    _ => (self.tx)(Msg::Running),
                },
                "piece" if ev.body["kind"] == "text" => {
                    let t = ev.body["text"].as_str().unwrap_or("");
                    answer.push_str(t);
                    (self.tx)(Msg::Text(t.to_string()));
                }
                "end" => {
                    let reason = ev.body["reason"].as_str().unwrap_or("finished").to_string();
                    if reason != "stopped" || !answer.is_empty() {
                        self.history.push((text.to_string(), answer));
                    }
                    return (self.tx)(Msg::End(reason));
                }
                "error" => {
                    let e: &Value = &ev.body["error"];
                    return (self.tx)(Msg::Failed {
                        code: e["code"].as_str().map(str::to_string),
                        permission: e["permission"].as_str().map(str::to_string),
                    });
                }
                _ => {}
            }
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
                Cmd::Ask(t) => w.ask(&t),
                Cmd::New => w.new_conversation(),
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
