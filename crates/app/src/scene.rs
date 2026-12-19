// SPDX-License-Identifier: GPL-2.0-or-later
//! The window as a list of things to draw (the scene), built from the conversation and the
//! input. Drawing and the compositor are not involved here, so the layout can be tested, and so
//! that the app can tell exactly which rectangles changed between two scenes (spec 002 FR-004):
//! it draws and damages only those.

use crate::chat::{Chat, Phase};

pub const PAD: f64 = 16.0;
pub const BAR_H: f64 = 56.0;
pub const TAP: f64 = 44.0;
const CARD_PAD: f64 = 12.0;
const GAP: f64 = 12.0;
/// how far a box's shadow, border or ring may reach beyond its rectangle
const BOX_REACH: f64 = 12.0;
/// the lines of the input that show; more scroll to the end
const INPUT_LINES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    pub fn intersects(&self, o: &Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }
    pub fn union(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect::new(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }
    pub fn intersection(&self, o: &Rect) -> Option<Rect> {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (r, b) = (self.right().min(o.right()), self.bottom().min(o.bottom()));
        (r > x && b > y).then(|| Rect::new(x, y, r - x, b - y))
    }
    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontKind {
    Title,
    Body,
    Small,
    Button,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colour {
    Ink,
    Sub,
    OnPrimary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxKind {
    Card,
    Button,
    Primary,
    Field,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// the window's background
    Fill(Rect),
    Box(Rect, BoxKind),
    /// `x` is the left edge, or the centre when `centre`
    Text {
        x: f64,
        y: f64,
        text: String,
        font: FontKind,
        colour: Colour,
        centre: bool,
    },
    /// a thin bar: the caret, a separator
    Bar(Rect, Colour),
    Icon {
        name: &'static str,
        cx: f64,
        cy: f64,
        px: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// the item is part of the scrolling conversation: it is drawn only inside the viewport
    pub in_view: bool,
    pub shape: Shape,
    /// everything the item can touch, a little more than its text or box
    pub bounds: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    New,
    SendStop,
    Field,
}

/// What the layout needs from the drawing library: widths and line heights of text.
pub trait Measure {
    fn width(&mut self, font: FontKind, s: &str) -> f64;
    fn line_height(&mut self, font: FontKind) -> f64;
}

pub struct View<'a> {
    pub chat: &'a Chat,
    pub input: &'a str,
    pub focused: bool,
    pub scroll: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub items: Vec<Item>,
    pub hits: Vec<(Rect, Action)>,
    /// where the conversation shows
    pub viewport: Rect,
    /// the height of the whole conversation
    pub content_h: f64,
    pub window: Rect,
}

/// Greedy wrapping into lines of at most `width`; a word longer than a line is broken. Empty
/// lines (paragraph breaks) are kept as empty strings.
pub fn wrap(m: &mut dyn Measure, font: FontKind, text: &str, width: f64) -> Vec<String> {
    let mut out = Vec::new();
    let space = m.width(font, " ");
    for para in text.split('\n') {
        if para.trim().is_empty() {
            out.push(String::new());
            continue;
        }
        let (mut line, mut lw) = (String::new(), 0.0);
        for word in para.split_whitespace() {
            let mut word = word.to_string();
            let mut ww = m.width(font, &word);
            while ww > width && word.chars().count() > 1 {
                // break the word where it stops fitting
                if !line.is_empty() {
                    out.push(std::mem::take(&mut line));
                    lw = 0.0;
                }
                let (mut head, mut hw) = (String::new(), 0.0);
                let mut rest = String::new();
                for (i, c) in word.char_indices() {
                    let cw = m.width(font, &c.to_string());
                    if hw + cw > width && !head.is_empty() {
                        rest = word[i..].to_string();
                        break;
                    }
                    head.push(c);
                    hw += cw;
                }
                if rest.is_empty() {
                    break;
                }
                out.push(head);
                word = rest;
                ww = m.width(font, &word);
            }
            if line.is_empty() {
                line = word;
                lw = ww;
            } else if lw + space + ww <= width {
                line.push(' ');
                line.push_str(&word);
                lw += space + ww;
            } else {
                out.push(std::mem::replace(&mut line, word));
                lw = ww;
            }
        }
        out.push(line);
    }
    out
}

struct B<'a> {
    m: &'a mut dyn Measure,
    items: Vec<Item>,
    viewport: Rect,
    /// content y -> window y
    shift: f64,
}

impl B<'_> {
    #[allow(clippy::too_many_arguments)]
    fn text_item(&mut self, in_view: bool, x: f64, y: f64, text: &str, font: FontKind, colour: Colour, centre: bool) {
        let w = self.m.width(font, text);
        let h = self.m.line_height(font);
        let left = if centre { x - w / 2.0 } else { x };
        let bounds = Rect::new(left - 3.0, y - 2.0, w + 6.0, h + 4.0);
        self.push(in_view, Shape::Text { x, y, text: text.to_string(), font, colour, centre }, bounds);
    }

    fn push(&mut self, in_view: bool, shape: Shape, bounds: Rect) {
        // what is outside the viewport is not in the scene: it can't change what is seen
        if in_view && !bounds.intersects(&self.viewport) {
            return;
        }
        self.items.push(Item { in_view, shape, bounds });
    }

    fn boxed(&mut self, in_view: bool, r: Rect, kind: BoxKind) {
        // shadows, borders and rings of a voice reach outside the rectangle
        let bounds = Rect::new(r.x - BOX_REACH, r.y - BOX_REACH, r.w + 2.0 * BOX_REACH, r.h + 2.0 * BOX_REACH);
        self.push(in_view, Shape::Box(r, kind), bounds);
    }
}

pub fn build(m: &mut dyn Measure, v: &View) -> Scene {
    let (w, h) = (v.w, v.h);
    let lh = m.line_height(FontKind::Body) * 1.3;
    let window = Rect::new(0.0, 0.0, w, h);
    let mut hits = Vec::new();

    // the input zone at the bottom
    let btn_label = if v.chat.busy() { "Stop" } else { "Send" };
    let btn_w = (m.width(FontKind::Button, "Send").max(m.width(FontKind::Button, "Stop")) + 36.0).max(88.0);
    let field_w = (w - 2.0 * PAD - btn_w - GAP).max(40.0);
    let in_lines = {
        let l = wrap(m, FontKind::Body, v.input, field_w - 2.0 * CARD_PAD);
        l[l.len().saturating_sub(INPUT_LINES)..].to_vec()
    };
    let n_in = in_lines.len().max(1) as f64;
    let field_h = (n_in * lh + 2.0 * CARD_PAD - 4.0).max(TAP);
    let zone_h = field_h + 2.0 * 10.0;
    let zone_y = (h - zone_h).max(BAR_H);
    let viewport = Rect::new(0.0, BAR_H, w, (zone_y - BAR_H).max(0.0));

    let mut b = B { m, items: Vec::new(), viewport, shift: viewport.y - v.scroll };
    b.push(false, Shape::Fill(window), window);

    // the conversation
    let cw = w - 2.0 * PAD;
    let mut y = 12.0;
    let last = v.chat.turns.len().saturating_sub(1);
    for (i, t) in v.chat.turns.iter().enumerate() {
        let q = wrap(b.m, FontKind::Body, &t.question, cw - 2.0 * CARD_PAD);
        let qh = q.len() as f64 * lh + 2.0 * CARD_PAD - 4.0;
        let sy = b.shift;
        b.boxed(true, Rect::new(PAD, y + sy, cw, qh), BoxKind::Card);
        for (k, l) in q.iter().enumerate() {
            b.text_item(
                true,
                PAD + CARD_PAD,
                y + sy + CARD_PAD - 2.0 + k as f64 * lh,
                l,
                FontKind::Body,
                Colour::Ink,
                false,
            );
        }
        y += qh + GAP;

        let shown = &t.answer[..t.shown.min(t.answer.len())];
        let running = i == last && v.chat.busy();
        if shown.trim().is_empty() && running {
            let s = if v.chat.phase == Some(Phase::Loading) { "Loading the model…" } else { "Thinking…" };
            b.text_item(true, PAD, y + sy, s, FontKind::Body, Colour::Sub, false);
            y += lh;
        } else {
            for l in wrap(b.m, FontKind::Body, shown, cw) {
                if l.is_empty() {
                    y += lh * 0.5;
                } else {
                    b.text_item(true, PAD, y + sy, &l, FontKind::Body, Colour::Ink, false);
                    y += lh;
                }
            }
        }
        if let Some(n) = &t.note {
            b.text_item(true, PAD, y + sy, n, FontKind::Small, Colour::Sub, false);
            y += lh;
        }
        if let Some(e) = &t.error {
            let icon = 28.0;
            let l = wrap(b.m, FontKind::Body, e, cw - 2.0 * CARD_PAD - icon - 8.0);
            let eh = (l.len() as f64 * lh + 2.0 * CARD_PAD - 4.0).max(icon + 2.0 * CARD_PAD);
            b.boxed(true, Rect::new(PAD, y + sy, cw, eh), BoxKind::Error);
            b.push(
                true,
                Shape::Icon {
                    name: "dialog-warning-symbolic",
                    cx: PAD + CARD_PAD + icon / 2.0,
                    cy: y + sy + CARD_PAD + icon / 2.0,
                    px: icon,
                },
                Rect::new(PAD + CARD_PAD - 2.0, y + sy + CARD_PAD - 2.0, icon + 4.0, icon + 4.0),
            );
            for (k, s) in l.iter().enumerate() {
                b.text_item(
                    true,
                    PAD + CARD_PAD + icon + 8.0,
                    y + sy + CARD_PAD - 2.0 + k as f64 * lh,
                    s,
                    FontKind::Body,
                    Colour::Ink,
                    false,
                );
            }
            y += eh;
        }
        y += 2.0 * GAP;
    }
    let content_h = y;

    if v.chat.turns.is_empty() {
        let cy = viewport.y + viewport.h * 0.38;
        b.text_item(false, w / 2.0, cy, "Ask the assistant anything.", FontKind::Title, Colour::Ink, true);
        let th = b.m.line_height(FontKind::Title);
        b.text_item(
            false,
            w / 2.0,
            cy + th + 6.0,
            "It runs on this device. Nothing leaves it.",
            FontKind::Small,
            Colour::Sub,
            true,
        );
    }

    // the bar on top
    let th = b.m.line_height(FontKind::Title);
    b.text_item(false, PAD, (BAR_H - th) / 2.0, "Assistant", FontKind::Title, Colour::Ink, false);
    let new_w = (b.m.width(FontKind::Button, "New") + 36.0).max(72.0);
    let new_r = Rect::new(w - PAD - new_w, (BAR_H - TAP) / 2.0, new_w, TAP);
    b.boxed(false, new_r, BoxKind::Button);
    let bh = b.m.line_height(FontKind::Button);
    b.text_item(false, new_r.x + new_w / 2.0, new_r.y + (TAP - bh) / 2.0, "New", FontKind::Button, Colour::Ink, true);
    hits.push((new_r, Action::New));
    b.push(false, Shape::Bar(Rect::new(0.0, BAR_H - 1.0, w, 1.0), Colour::Sub), Rect::new(0.0, BAR_H - 1.0, w, 1.0));

    // the input zone
    b.push(false, Shape::Bar(Rect::new(0.0, zone_y, w, 1.0), Colour::Sub), Rect::new(0.0, zone_y, w, 1.0));
    let field = Rect::new(PAD, zone_y + 10.0, field_w, field_h);
    b.boxed(false, field, BoxKind::Field);
    hits.push((field, Action::Field));
    if v.input.is_empty() {
        b.text_item(
            false,
            field.x + CARD_PAD,
            field.y + (field_h - lh) / 2.0 + 2.0,
            "Ask something…",
            FontKind::Body,
            Colour::Sub,
            false,
        );
    }
    let ty0 = field.y + (field_h - n_in * lh) / 2.0 + 2.0;
    for (k, l) in in_lines.iter().enumerate() {
        if !l.is_empty() {
            b.text_item(false, field.x + CARD_PAD, ty0 + k as f64 * lh, l, FontKind::Body, Colour::Ink, false);
        }
    }
    if v.focused {
        let lw = in_lines.last().map(|l| b.m.width(FontKind::Body, l)).unwrap_or(0.0);
        let r = Rect::new(field.x + CARD_PAD + lw + 1.0, ty0 + (n_in - 1.0) * lh, 2.0, lh - 4.0);
        b.push(false, Shape::Bar(r, Colour::Ink), Rect::new(r.x - 1.0, r.y - 1.0, r.w + 2.0, r.h + 2.0));
    }
    let btn = Rect::new(w - PAD - btn_w, field.bottom() - TAP, btn_w, TAP);
    let ready = v.chat.busy() || !v.input.trim().is_empty();
    b.boxed(false, btn, if ready { BoxKind::Primary } else { BoxKind::Button });
    let bh = b.m.line_height(FontKind::Button);
    b.text_item(
        false,
        btn.x + btn_w / 2.0,
        btn.y + (TAP - bh) / 2.0,
        btn_label,
        FontKind::Button,
        if ready { Colour::OnPrimary } else { Colour::Sub },
        true,
    );
    hits.push((btn, Action::SendStop));

    Scene { items: b.items, hits, viewport, content_h, window }
}

/// The least and the most the conversation scrolls: it may scroll until its end is in the
/// middle of the viewport, so that following a growing answer moves the page in big steps.
pub fn max_scroll(content_h: f64, vp_h: f64) -> f64 {
    if content_h <= vp_h {
        0.0
    } else {
        content_h - vp_h / 2.0
    }
}

/// The scene with the scroll position settled: while `follow`, the end of the conversation
/// stays in view, moving the page only when the end would fall out of it.
pub fn build_follow(m: &mut dyn Measure, v: &View, follow: bool) -> (Scene, f64) {
    let mut scroll = v.scroll;
    for _ in 0..3 {
        let s = build(m, &View { scroll, ..*v });
        let max = max_scroll(s.content_h, s.viewport.h);
        let want = if follow && s.content_h - scroll > s.viewport.h { max } else { scroll.clamp(0.0, max) };
        if (want - scroll).abs() < 0.5 {
            return (s, scroll);
        }
        scroll = want;
    }
    (build(m, &View { scroll, ..*v }), scroll)
}

/// The rectangles that differ between two scenes: what is in one and not in the other, merged
/// so that neighbouring lines make one rectangle.
pub fn damage(old: &Scene, new: &Scene) -> Vec<Rect> {
    let mut d = Vec::new();
    for n in &new.items {
        if !old.items.contains(n) {
            d.push(n.bounds);
        }
    }
    for o in &old.items {
        if !new.items.contains(o) {
            d.push(o.bounds);
        }
    }
    merge(d)
}

/// Overlapping or touching rectangles become one; a long list becomes its bounding box.
pub fn merge(mut rects: Vec<Rect>) -> Vec<Rect> {
    loop {
        let mut merged = false;
        let mut i = 0;
        while i < rects.len() {
            let mut j = i + 1;
            while j < rects.len() {
                let grown = Rect::new(rects[i].x - 1.0, rects[i].y - 1.0, rects[i].w + 2.0, rects[i].h + 2.0);
                if grown.intersects(&rects[j]) {
                    rects[i] = rects[i].union(&rects[j]);
                    rects.remove(j);
                    merged = true;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
        if !merged {
            break;
        }
    }
    if rects.len() > 16 {
        let u = rects[1..].iter().fold(rects[0], |a, r| a.union(r));
        return vec![u];
    }
    rects
}

/// A measure for tests: every character is `cw` wide, a line `lh` high.
pub struct Fixed {
    pub cw: f64,
    pub lh: f64,
}

impl Measure for Fixed {
    fn width(&mut self, _: FontKind, s: &str) -> f64 {
        s.chars().count() as f64 * self.cw
    }
    fn line_height(&mut self, _: FontKind) -> f64 {
        self.lh
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed() -> Fixed {
        Fixed { cw: 8.0, lh: 16.0 }
    }

    fn view<'a>(chat: &'a Chat, input: &'a str) -> View<'a> {
        View { chat, input, focused: false, scroll: 0.0, w: 400.0, h: 600.0 }
    }

    #[test]
    fn wraps_at_words_and_breaks_long_ones() {
        let mut m = fixed();
        assert_eq!(wrap(&mut m, FontKind::Body, "aa bb cc", 40.0), vec!["aa bb", "cc"]);
        assert_eq!(wrap(&mut m, FontKind::Body, "a\n\nb", 100.0), vec!["a", "", "b"]);
        let l = wrap(&mut m, FontKind::Body, "abcdefghijkl", 40.0);
        assert_eq!(l, vec!["abcde", "fghij", "kl"]);
        assert!(l.iter().all(|s| m.width(FontKind::Body, s) <= 40.0));
        assert_eq!(wrap(&mut m, FontKind::Body, "", 40.0), vec![""]);
    }

    #[test]
    fn a_new_word_changes_only_the_last_line() {
        let mut m = fixed();
        let mut chat = Chat::default();
        chat.ask("What is e-ink?");
        chat.push_text("It is a display that keeps its image without power and is easy to read in sunlight. ");
        let a = build(&mut m, &view(&chat, ""));
        chat.push_text("Many ");
        let b = build(&mut m, &view(&chat, ""));
        let d = damage(&a, &b);
        assert_eq!(d.len(), 1, "{d:?}");
        // the question card and the other answer lines are untouched
        let lh = 16.0 * 1.3;
        assert!(d[0].h < 3.0 * lh, "only one line: {:?}", d[0]);
        assert!(d[0].y > a.viewport.y + 60.0);
        // no change, no damage
        assert!(damage(&b, &b).is_empty());
    }

    #[test]
    fn a_partial_word_changes_nothing_on_screen() {
        let mut m = fixed();
        let mut chat = Chat::default();
        chat.ask("Hi");
        chat.push_text("Hello wor");
        let a = build(&mut m, &view(&chat, ""));
        chat.push_text("l");
        let b = build(&mut m, &view(&chat, ""));
        assert!(damage(&a, &b).is_empty());
    }

    #[test]
    fn typing_damages_the_input_only() {
        let mut m = fixed();
        let chat = Chat::default();
        let a = build(&mut m, &view(&chat, "Hell"));
        let b = build(&mut m, &view(&chat, "Hello"));
        let d = damage(&a, &b);
        assert!(!d.is_empty());
        for r in &d {
            assert!(r.y >= a.viewport.bottom(), "inside the input zone: {r:?}");
        }
    }

    #[test]
    fn stop_replaces_send_while_busy() {
        let mut m = fixed();
        let mut chat = Chat::default();
        let idle = build(&mut m, &view(&chat, "x"));
        chat.ask("x");
        let busy = build(&mut m, &view(&chat, ""));
        let has =
            |s: &Scene, t: &str| s.items.iter().any(|i| matches!(&i.shape, Shape::Text { text, .. } if text == t));
        assert!(has(&idle, "Send") && !has(&idle, "Stop"));
        assert!(has(&busy, "Stop") && !has(&busy, "Send"));
        assert!(has(&busy, "Thinking…"));
        chat.set_phase(Phase::Loading);
        assert!(has(&build(&mut m, &view(&chat, "")), "Loading the model…"));
    }

    #[test]
    fn the_input_grows_up_to_four_lines() {
        let mut m = fixed();
        let chat = Chat::default();
        let one = build(&mut m, &view(&chat, "hi"));
        let long = "word ".repeat(200);
        let many = build(&mut m, &view(&chat, &long));
        assert!(many.viewport.h < one.viewport.h);
        let lines = many
            .items
            .iter()
            .filter(|i| matches!(&i.shape, Shape::Text { text, .. } if text.starts_with("word")))
            .count();
        assert_eq!(lines, 4);
    }

    #[test]
    fn following_moves_the_page_in_big_steps() {
        let mut m = fixed();
        let mut chat = Chat::default();
        chat.ask("Tell me a long story");
        let mut scrolls = Vec::new();
        let mut scroll = 0.0;
        for i in 0..400 {
            chat.push_text(&format!("word{i} "));
            let (_, sc) = build_follow(&mut m, &View { scroll, ..view(&chat, "") }, true);
            if (sc - scroll).abs() > 0.5 {
                scrolls.push(sc - scroll);
            }
            scroll = sc;
            let v = View { scroll, ..view(&chat, "") };
            let s = build(&mut m, &v);
            // the end of the answer is always in view
            assert!(s.content_h - scroll <= s.viewport.h + 1.0);
        }
        // far fewer page moves than lines
        assert!(!scrolls.is_empty() && scrolls.len() < 20, "{}", scrolls.len());
    }

    #[test]
    fn items_outside_the_viewport_are_left_out() {
        let mut m = fixed();
        let mut chat = Chat::default();
        for i in 0..40 {
            chat.ask(&format!("question {i}"));
            chat.push_text("an answer ");
            chat.finish("finished");
        }
        let s = build(&mut m, &view(&chat, ""));
        assert!(s.content_h > 3.0 * s.viewport.h);
        assert!(s.items.len() < 60, "{}", s.items.len());
    }

    #[test]
    fn errors_are_shown_in_their_own_box() {
        let mut m = fixed();
        let mut chat = Chat::default();
        chat.ask("hi");
        chat.fail(crate::chat::plain(Some("no-model"), None));
        let s = build(&mut m, &view(&chat, ""));
        assert!(s.items.iter().any(|i| matches!(i.shape, Shape::Box(_, BoxKind::Error))));
        assert!(s
            .items
            .iter()
            .any(|i| matches!(&i.shape, Shape::Text { text, .. } if text.contains("No assistant model"))));
    }

    #[test]
    fn merge_joins_neighbours() {
        let r = merge(vec![
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Rect::new(0.0, 10.0, 10.0, 10.0),
            Rect::new(50.0, 50.0, 5.0, 5.0),
        ]);
        assert_eq!(r.len(), 2);
        let many: Vec<Rect> = (0..40).map(|i| Rect::new(0.0, i as f64 * 20.0, 5.0, 5.0)).collect();
        assert_eq!(merge(many).len(), 1);
    }
}
