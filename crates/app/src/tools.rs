// SPDX-License-Identifier: GPL-2.0-or-later
//! The tools of the system in a conversation (spec 003): which providers there are, the sheet
//! with a switch for each, and the calls the model made, with the question to the person.

use crate::scene::{button, wrap, Action, BoxKind, Builder, Colour, FontKind, Rect, BAR_H, PAD, TAP};
use glassine_assistant_client::Client;
use serde_json::{json, Value};

/// A part of the system that offers tools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub description: String,
}

pub fn providers_of(v: &Value) -> Vec<Provider> {
    let s = |p: &Value, k: &str| p[k].as_str().unwrap_or("").to_string();
    v["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| Provider { id: s(p, "id"), name: s(p, "name"), description: s(p, "description") })
        .filter(|p| !p.id.is_empty() && !p.name.is_empty())
        .collect()
}

/// Asks the service which providers there are, on a thread. An older service has none.
pub fn look(tell: impl FnOnce(Vec<Provider>) + Send + 'static) {
    std::thread::spawn(move || {
        if let Ok(v) = Client::connect().and_then(|mut c| c.tools_list()) {
            tell(providers_of(&v));
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallState {
    Running,
    /// the person is asked
    Ask,
    Done,
    Failed,
    Refused,
    /// the question was stopped meanwhile
    Stopped,
}

const STATES: [(&str, CallState); 6] = [
    ("running", CallState::Running),
    ("ask", CallState::Ask),
    ("done", CallState::Done),
    ("failed", CallState::Failed),
    ("refused", CallState::Refused),
    ("stopped", CallState::Stopped),
];

/// A tool call of an answer, as it is shown and kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub id: String,
    /// the provider's name
    pub name: String,
    /// what the tool does; for a change what the person was asked; for a failure why
    pub text: String,
    pub state: CallState,
}

impl Call {
    /// From a `tool` event of the service.
    pub fn from_event(v: &Value) -> Option<Call> {
        let s = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        let state = STATES.iter().find(|(n, _)| v["state"] == *n)?.1;
        Some(Call { id: s("call")?, name: s("name")?, text: s("summary").or_else(|| s("title"))?, state })
    }

    pub fn json(&self) -> Value {
        let state = STATES.iter().find(|(_, s)| *s == self.state).map_or("", |(n, _)| n);
        json!({"name": self.name, "text": self.text, "state": state})
    }

    /// A kept one: it is over, whatever it was.
    pub fn of_json(v: &Value) -> Option<Call> {
        let mut state = STATES.iter().find(|(n, _)| v["state"] == *n)?.1;
        if matches!(state, CallState::Running | CallState::Ask) {
            state = CallState::Stopped;
        }
        let s = |k: &str| v[k].as_str().map(str::to_string);
        Some(Call { id: String::new(), name: s("name")?, text: s("text")?, state })
    }

    /// The line under the question.
    pub fn line(&self) -> String {
        let name = &self.name;
        // a question that is answered is none any more
        let text = if self.state == CallState::Failed { &self.text } else { self.text.trim_end_matches('?') };
        match self.state {
            CallState::Running => tr!("{name}: {text}…", name = name, text = text),
            CallState::Ask => tr!("{name} asks:", name = name),
            CallState::Done => tr!("{name}: {text} – done", name = name, text = text),
            CallState::Failed => tr!("{name}: it did not work. {text}", name = name, text = text),
            CallState::Refused => tr!("{name}: {text} – not done", name = name, text = text),
            CallState::Stopped => tr!("{name}: {text} – stopped", name = name, text = text),
        }
    }
}

/// The sheet's state for the layout.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolsView {
    /// name, description, on in this conversation
    pub rows: Vec<(String, String, bool)>,
    /// the sheet with the switches shows
    pub open: bool,
}

impl ToolsView {
    pub fn any(&self) -> bool {
        self.rows.iter().any(|r| r.2)
    }
}

/// The sheet under the bar, over the conversation: a switch for each provider. Its hits stand
/// before those of the rest; a tap beside it closes it.
pub fn sheet(b: &mut Builder, v: &ToolsView, w: f64, h: f64) -> Vec<(Rect, Action)> {
    let mut hits = Vec::new();
    let r_w = (w - 2.0 * PAD).min(460.0);
    let x = w - PAD - r_w;
    let inner = r_w - 2.0 * PAD;
    let sw = 72.0;
    let (body, small) = (b.m.line_height(FontKind::Body), b.m.line_height(FontKind::Small) * 1.2);
    let foot = wrap(b.m, FontKind::Small, tr!("You are asked before a tool changes anything."), inner);
    let rows: Vec<Vec<String>> =
        v.rows.iter().map(|(_, d, _)| wrap(b.m, FontKind::Small, d, inner - sw - 12.0)).collect();
    let row_h = |l: &Vec<String>| (body + 4.0 + l.len() as f64 * small).max(TAP) + 14.0;
    let total = 14.0 + body + 12.0 + rows.iter().map(row_h).sum::<f64>() + foot.len() as f64 * small + 12.0;
    let r = Rect::new(x, BAR_H + 6.0, r_w, total.min(h - BAR_H - 12.0));
    b.fill(r);
    b.boxed(false, r, BoxKind::Card);
    let mut y = r.y + 14.0;
    b.text_item(false, x + PAD, y, tr!("Tools in this conversation"), FontKind::Body, Colour::Ink, false);
    y += body + 12.0;
    for (i, ((name, _, on), lines)) in v.rows.iter().zip(&rows).enumerate() {
        b.text_item(false, x + PAD, y, name, FontKind::Body, Colour::Ink, false);
        for (k, l) in lines.iter().enumerate() {
            let ly = y + body + 4.0 + k as f64 * small;
            b.text_item(false, x + PAD, ly, l, FontKind::Small, Colour::Sub, false);
        }
        let s = Rect::new(r.right() - PAD - sw, y, sw, TAP);
        let (kind, colour) = if *on { (BoxKind::Primary, Colour::OnPrimary) } else { (BoxKind::Button, Colour::Ink) };
        button(b, s, if *on { tr!("On") } else { tr!("Off") }, kind, colour);
        let rh = row_h(lines);
        // the whole row is the switch
        hits.push((Rect::new(r.x, y - 6.0, r.w, rh), Action::Provider(i)));
        y += rh;
    }
    for l in &foot {
        b.text_item(false, x + PAD, y, l, FontKind::Small, Colour::Sub, false);
        y += small;
    }
    hits.push((r, Action::PanelBlank));
    hits.push((Rect::new(0.0, 0.0, w, h), Action::Tools));
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::Chat;
    use crate::scene::{build, Compose, Fixed, Scene, Shape, View};

    fn event(state: &str, summary: Option<&str>) -> Value {
        let mut v = json!({"call": "t1", "name": "Calendar", "title": "Add an event", "state": state});
        if let Some(s) = summary {
            v["summary"] = json!(s);
        }
        v
    }

    fn scene(chat: &Chat, tools: Option<ToolsView>, w: f64, h: f64) -> Scene {
        let c = Compose { tools, ..Compose::default() };
        let v = View {
            chat,
            input: "",
            caret: 0,
            pending: (0, 0),
            focused: false,
            menu: true,
            scroll: 0.0,
            w,
            h,
            compose: &c,
        };
        build(&mut Fixed { cw: 8.0, lh: 16.0 }, &v)
    }

    fn at(s: &Scene, x: f64, y: f64) -> Option<Action> {
        s.hits.iter().find(|(r, _)| r.contains(x, y)).map(|(_, a)| *a)
    }

    fn has(s: &Scene, words: &str) -> bool {
        s.items.iter().any(|i| matches!(&i.shape, Shape::Text { text, .. } if text.contains(words)))
    }

    fn two(open: bool) -> ToolsView {
        let row = |n: &str, on| (n.to_string(), "What it is for, in a few plain words.".to_string(), on);
        ToolsView { rows: vec![row("Calendar", true), row("Settings", false)], open }
    }

    #[test]
    fn the_button_is_there_only_when_there_are_tools() {
        let chat = Chat::default();
        for t in [None, Some(ToolsView::default())] {
            assert!(!scene(&chat, t, 600.0, 800.0).hits.iter().any(|(_, a)| *a == Action::Tools));
        }
        let s = scene(&chat, Some(two(false)), 468.0, 700.0);
        let bar: Vec<Rect> = s.hits.iter().filter(|(r, _)| r.y < BAR_H).map(|(r, _)| *r).collect();
        assert_eq!(bar.len(), 4);
        for (i, a) in bar.iter().enumerate() {
            assert!(bar[i + 1..].iter().all(|b| !a.intersects(b)), "the bar's buttons stand apart");
        }
    }

    #[test]
    fn every_provider_has_its_switch() {
        for (w, h) in [(936.0, 1200.0), (600.0, 800.0), (600.0, 450.0), (468.0, 700.0)] {
            let s = scene(&Chat::default(), Some(two(true)), w, h);
            for i in 0..2 {
                let r = s.hits.iter().find(|(_, a)| *a == Action::Provider(i)).unwrap().0;
                assert_eq!(at(&s, r.x + r.w / 2.0, r.y + r.h / 2.0), Some(Action::Provider(i)));
                assert!(r.h >= TAP && r.right() <= w && r.bottom() <= h);
            }
            assert_eq!(at(&s, 100.0, h - 20.0), Some(Action::Tools), "a tap beside it closes it");
            assert!(has(&s, "On") && has(&s, "Off"));
        }
    }

    #[test]
    fn a_change_is_asked_with_the_providers_words() {
        let mut chat = Chat::default();
        chat.ask("Dentist tomorrow at 3");
        chat.tool(Call::from_event(&event("running", None)).unwrap());
        let s = scene(&chat, None, 600.0, 800.0);
        assert!(has(&s, "Calendar: Add an event…") && !s.hits.iter().any(|(_, a)| *a == Action::Allow));
        chat.tool(Call::from_event(&event("ask", Some("Add Dentist, Tue 15:00?"))).unwrap());
        assert_eq!(chat.asking(), Some("t1"));
        let s = scene(&chat, None, 600.0, 800.0);
        assert!(has(&s, "Add Dentist, Tue 15:00?") && !has(&s, "Thinking"));
        for a in [Action::Allow, Action::Refuse] {
            let r = s.hits.iter().find(|(_, x)| *x == a).unwrap().0;
            assert!(r.w >= TAP && r.h >= TAP);
        }
        chat.tool(Call::from_event(&event("done", Some("Add Dentist, Tue 15:00?"))).unwrap());
        chat.push_text("It is in. ");
        chat.finish("finished");
        assert_eq!((chat.asking(), chat.turns[0].calls.len()), (None, 1));
        let s = scene(&chat, None, 600.0, 800.0);
        assert!(has(&s, "Tue 15:00 – done") && !s.hits.iter().any(|(_, a)| *a == Action::Allow));
    }

    #[test]
    fn a_question_that_is_stopped_asks_no_more() {
        let mut chat = Chat::default();
        chat.ask("x");
        chat.tool(Call::from_event(&event("ask", Some("Do it?"))).unwrap());
        chat.finish("stopped");
        assert_eq!(chat.asking(), None);
        assert_eq!(chat.turns[0].calls[0].state, CallState::Stopped);
    }

    #[test]
    fn what_the_service_says_is_read_with_care() {
        assert!(Call::from_event(&json!({"call": "t1", "name": "X", "title": "T", "state": "new"})).is_none());
        let p = providers_of(
            &json!({"providers": [{"id": "a", "name": "A", "description": "d", "tools": []}, {"id": "b"}]}),
        );
        assert_eq!(p.len(), 1);
        assert!(providers_of(&json!({})).is_empty());
    }
}
