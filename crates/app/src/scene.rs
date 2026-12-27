// SPDX-License-Identifier: GPL-2.0-or-later
//! The window as a list of things to draw (the scene), built from the conversation and the
//! input. Drawing and the compositor are not involved here, so the layout can be tested, and so
//! that the app can tell exactly which rectangles changed between two scenes (spec 002 FR-004):
//! it draws and damages only those.

use crate::chat::{Chat, Phase};
use crate::media::Thumb;
use crate::model::{failure_words, size_words, ModelState};
use crate::tools::{CallState, ToolsView};
use std::sync::Arc;

pub const PAD: f64 = 16.0;
pub const BAR_H: f64 = 56.0;
pub const TAP: f64 = 44.0;
const CARD_PAD: f64 = 12.0;
const GAP: f64 = 12.0;
/// how far a box's shadow, border or ring may reach beyond its rectangle
const BOX_REACH: f64 = 12.0;
/// the lines of the input that show; more scroll to the end
const INPUT_LINES: usize = 4;
/// the height of the row of the small pictures above the input
const THUMB_ROW: f64 = 64.0;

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
    /// a small picture of an image of the question
    Thumb(Rect, Thumb),
    /// a stroke of the pen
    Ink(Ink),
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
    /// the pen writing area is shown or hidden
    Pen,
    /// hold to record a spoken question (acts on the touch going down, not on the tap)
    Mic,
    Image,
    Screenshot,
    /// the setting: read every answer aloud
    Aloud,
    /// the pen's writing goes into the question
    PenUse,
    PenClear,
    /// candidate `i` of the pen's reading
    Candidate(usize),
    /// read the answer of turn `i` aloud
    ReadAloud(usize),
    /// silence the reading
    StopReading,
    /// take image `i` off the question
    RemoveImage(usize),
    /// the model offer: download it (and with it accept its licence), or stop the download
    ModelDownload,
    ModelStop,
    /// open the licence text
    ModelLicense,
    /// the side panel is shown or hidden
    Panel,
    /// the panel itself: takes the tap, does nothing
    PanelBlank,
    /// open the conversation of row `i`
    Open(usize),
    /// what else row `i` offers
    RowMore(usize),
    Rename,
    Delete,
    TitleField,
    RenameYes,
    DeleteYes,
    /// no, or cancel, to what the panel asks
    PanelNo,
    KeepHistory,
    DeleteAll,
    DeleteAllYes,
    /// the sheet with the tool providers is shown or hidden
    Tools,
    /// provider `i` on or off in this conversation
    Provider(usize),
    /// yes, or no, to what a tool asks
    Allow,
    Refuse,
    /// the list a page up or down
    Newer,
    Older,
}

/// A stroke of the pen, to draw as a line.
#[derive(Clone, Debug)]
pub struct Ink {
    pub id: u32,
    pub n: usize,
    pub pts: Arc<Vec<(f32, f32)>>,
}

impl PartialEq for Ink {
    fn eq(&self, o: &Ink) -> bool {
        self.id == o.id && self.n == o.n
    }
}

/// The pen's writing area as it is shown.
#[derive(Clone, Debug, Default)]
pub struct PenView {
    pub ink: Vec<Ink>,
    /// what was read, to check (the reading while writing, the best candidate at a pause)
    pub text: String,
    /// the candidates to pick from, the best first
    pub candidates: Vec<String>,
    /// the system's handwriting is there (else the area says it is not)
    pub available: bool,
}

/// What goes into the next question besides its text, and the state of the input controls.
#[derive(Clone, Debug, Default)]
pub struct Compose {
    pub images: Vec<Thumb>,
    /// the writing area, when it is open
    pub pen: Option<PenView>,
    /// the microphone button is held
    pub listening: bool,
    /// a plain-words note about a device (no microphone, a dialog that failed)
    pub notice: Option<String>,
    /// the setting: read every answer aloud
    pub aloud: bool,
    /// the tool providers of the system, when there are any
    pub tools: Option<ToolsView>,
}

/// Nothing composed (tests, and the start).
pub static NO_COMPOSE: Compose =
    Compose { images: Vec::new(), pen: None, listening: false, notice: None, aloud: false, tools: None };

/// What the layout needs from the drawing library: widths and line heights of text.
pub trait Measure {
    fn width(&mut self, font: FontKind, s: &str) -> f64;
    fn line_height(&mut self, font: FontKind) -> f64;
}

pub struct View<'a> {
    pub chat: &'a Chat,
    pub input: &'a str,
    /// where the caret stands in `input`
    pub caret: usize,
    /// the part of `input` that is still pending (underlined)
    pub pending: (usize, usize),
    pub focused: bool,
    /// the bar has the button that shows the side panel
    pub menu: bool,
    pub scroll: f64,
    pub w: f64,
    pub h: f64,
    pub compose: &'a Compose,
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
    /// where the pen writes (the writing area), when it is open
    pub pad: Option<Rect>,
    /// the lines of the question field, to find the place of a tap and the line above
    pub field: FieldLines,
}

/// Where the question's lines are drawn.
#[derive(Clone, Debug, Default)]
pub struct FieldLines {
    pub x: f64,
    /// the top of line `first`
    pub y: f64,
    pub lh: f64,
    pub first: usize,
    /// the bytes of each line
    pub lines: Vec<(usize, usize)>,
}

impl FieldLines {
    /// The place in `text` nearest to `x` on line `line`.
    fn on_line(&self, m: &mut dyn Measure, text: &str, line: usize, x: f64) -> usize {
        let Some(&(a, b)) = self.lines.get(line) else { return text.len() };
        let (Some(l), last) = (text.get(a..b), line + 1 == self.lines.len()) else { return text.len() };
        let mut best = (f64::MAX, a);
        for i in l.char_indices().map(|(i, _)| i).chain(last.then_some(l.len())) {
            let d = (self.x + m.width(FontKind::Body, &l[..i]) - x).abs();
            if d < best.0 {
                best = (d, a + i);
            }
        }
        best.1
    }

    /// The place in `text` a tap at `x`, `y` means.
    pub fn at(&self, m: &mut dyn Measure, text: &str, x: f64, y: f64) -> usize {
        let k = ((y - self.y) / self.lh.max(1.0)).floor().max(0.0) as usize;
        let line = (self.first + k).min(self.lines.len().saturating_sub(1));
        self.on_line(m, text, line, x)
    }

    /// The place one line above or below `caret`; the start or the end of the text at its edge.
    pub fn vertical(&self, m: &mut dyn Measure, text: &str, caret: usize, down: bool) -> usize {
        let line = caret_line(&self.lines, caret);
        if down && line + 1 >= self.lines.len() {
            return text.len();
        }
        if !down && line == 0 {
            return 0;
        }
        let a = self.lines[line].0;
        let x = self.x + m.width(FontKind::Body, text.get(a..caret).unwrap_or(""));
        self.on_line(m, text, if down { line + 1 } else { line - 1 }, x)
    }
}

/// The lines of a text that is being edited, as byte ranges that leave nothing out: a line may
/// end in spaces wider than the field, a word longer than a line is broken.
pub fn edit_lines(m: &mut dyn Measure, font: FontKind, text: &str, width: f64) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut at = 0;
    for para in text.split_inclusive('\n') {
        let end = at + para.len();
        let mut start = at;
        let mut word = at;
        for piece in para.split_inclusive(char::is_whitespace) {
            let stop = word + piece.trim_end().len();
            if m.width(font, &text[start..stop]) > width {
                if word > start {
                    out.push((start, word));
                    start = word;
                }
                while m.width(font, &text[start..stop]) > width {
                    let fits = |m: &mut dyn Measure, e: usize| m.width(font, &text[start..e]) <= width;
                    let mut cut = start;
                    for (i, c) in text[start..stop].char_indices() {
                        let e = start + i + c.len_utf8();
                        if i > 0 && !fits(m, e) {
                            break;
                        }
                        cut = e;
                    }
                    if cut >= stop {
                        break;
                    }
                    out.push((start, cut));
                    start = cut;
                }
            }
            word += piece.len();
        }
        out.push((start, end));
        at = end;
    }
    if text.is_empty() || text.ends_with('\n') {
        out.push((at, at));
    }
    out
}

/// The line the caret stands on: at a wrap, the start of the next one.
pub fn caret_line(lines: &[(usize, usize)], caret: usize) -> usize {
    lines.iter().rposition(|l| l.0 <= caret).unwrap_or(0)
}

/// Everything `dx` further right. The pen's strokes stay: they are where they were written.
pub fn shift_scene(mut s: Scene, dx: f64) -> Scene {
    for it in &mut s.items {
        match &mut it.shape {
            Shape::Ink(_) => continue,
            Shape::Fill(r) | Shape::Box(r, _) | Shape::Bar(r, _) | Shape::Thumb(r, _) => r.x += dx,
            Shape::Text { x, .. } => *x += dx,
            Shape::Icon { cx, .. } => *cx += dx,
        }
        it.bounds.x += dx;
    }
    for (r, _) in &mut s.hits {
        r.x += dx;
    }
    if let Some(p) = &mut s.pad {
        p.x += dx;
    }
    s.viewport.x += dx;
    s.field.x += dx;
    s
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

/// Collects the items of a scene.
pub struct Builder<'a> {
    pub m: &'a mut dyn Measure,
    pub items: Vec<Item>,
    viewport: Rect,
    /// content y -> window y
    shift: f64,
}

impl<'a> Builder<'a> {
    pub fn new(m: &'a mut dyn Measure) -> Builder<'a> {
        Builder { m, items: Vec::new(), viewport: Rect::default(), shift: 0.0 }
    }
    pub fn fill(&mut self, r: Rect) {
        self.push(false, Shape::Fill(r), r);
    }
    pub fn bar(&mut self, r: Rect, c: Colour) {
        self.push(false, Shape::Bar(r, c), Rect::new(r.x - 1.0, r.y - 1.0, r.w + 2.0, r.h + 2.0));
    }
    #[allow(clippy::too_many_arguments)]
    pub fn text_item(
        &mut self,
        in_view: bool,
        x: f64,
        y: f64,
        text: &str,
        font: FontKind,
        colour: Colour,
        centre: bool,
    ) {
        let w = self.m.width(font, text);
        let h = self.m.line_height(font);
        let left = if centre { x - w / 2.0 } else { x };
        let bounds = Rect::new(left - 3.0, y - 2.0, w + 6.0, h + 4.0);
        self.push(in_view, Shape::Text { x, y, text: text.to_string(), font, colour, centre }, bounds);
    }

    pub fn push(&mut self, in_view: bool, shape: Shape, bounds: Rect) {
        // what is outside the viewport is not in the scene: it can't change what is seen
        if in_view && !bounds.intersects(&self.viewport) {
            return;
        }
        self.items.push(Item { in_view, shape, bounds });
    }

    pub fn boxed(&mut self, in_view: bool, r: Rect, kind: BoxKind) {
        // shadows, borders and rings of a voice reach outside the rectangle
        let bounds = Rect::new(r.x - BOX_REACH, r.y - BOX_REACH, r.w + 2.0 * BOX_REACH, r.h + 2.0 * BOX_REACH);
        self.push(in_view, Shape::Box(r, kind), bounds);
    }
}

/// A button with a centred label; the hit is registered by the caller.
pub fn button(b: &mut Builder, r: Rect, label: &str, kind: BoxKind, colour: Colour) {
    b.boxed(false, r, kind);
    let bh = b.m.line_height(FontKind::Button);
    b.text_item(false, r.x + r.w / 2.0, r.y + (r.h - bh) / 2.0, label, FontKind::Button, colour, true);
}

pub fn button_w(m: &mut dyn Measure, label: &str) -> f64 {
    (m.width(FontKind::Button, label) + 36.0).max(72.0)
}

pub fn build(m: &mut dyn Measure, v: &View) -> Scene {
    let (w, h) = (v.w, v.h);
    let c = v.compose;
    let lh = m.line_height(FontKind::Body) * 1.3;
    let window = Rect::new(0.0, 0.0, w, h);
    let mut hits = Vec::new();

    // ---- the input zone at the bottom, sized from its parts ----
    let stoppable = v.chat.busy() || v.chat.speaking.is_some();
    let btn_label = if stoppable { tr!("Stop") } else { tr!("Send") };
    let btn_w = (m.width(FontKind::Button, tr!("Send")).max(m.width(FontKind::Button, tr!("Stop"))) + 36.0).max(88.0);
    let field_w = (w - 2.0 * PAD - btn_w - GAP).max(40.0);
    let lines = edit_lines(m, FontKind::Body, v.input, field_w - 2.0 * CARD_PAD - 3.0);
    // the last lines show, or those from the caret's on
    let first_in = lines.len().saturating_sub(INPUT_LINES).min(caret_line(&lines, v.caret));
    let in_lines = &lines[first_in..(first_in + INPUT_LINES).min(lines.len())];
    let n_in = in_lines.len().max(1) as f64;
    let field_h = (n_in * lh + 2.0 * CARD_PAD - 4.0).max(TAP);
    let small = m.line_height(FontKind::Small);
    let notice_lines = c.notice.as_ref().map(|n| wrap(m, FontKind::Small, n, w - 2.0 * PAD)).unwrap_or_default();
    let notice_h = if notice_lines.is_empty() { 0.0 } else { notice_lines.len() as f64 * (small + 2.0) + 6.0 };
    let thumbs_h = if c.images.is_empty() { 0.0 } else { THUMB_ROW + 8.0 };
    // the writing area: the pad, then a row with the reading and its buttons, then the candidates
    let pad_h = c.pen.as_ref().map(|_| (h * 0.22).clamp(90.0, 150.0)).unwrap_or(0.0);
    let cand_n = c.pen.as_ref().map(|p| p.candidates.len().min(crate::pen::MAX_CANDIDATES)).unwrap_or(0);
    let pen_block = match &c.pen {
        None => 0.0,
        Some(_) => pad_h + 8.0 + TAP + 8.0 + if cand_n > 1 { TAP + 8.0 } else { 0.0 },
    };
    let zone_h = 10.0 + notice_h + thumbs_h + pen_block + field_h + 8.0 + TAP + 10.0;
    let zone_y = (h - zone_h).max(BAR_H);
    let viewport = Rect::new(0.0, BAR_H, w, (zone_y - BAR_H).max(0.0));

    let mut b = Builder { m, items: Vec::new(), viewport, shift: viewport.y - v.scroll };
    b.push(false, Shape::Fill(window), window);

    // ---- the conversation ----
    let cw = w - 2.0 * PAD;
    let mut y = 12.0;
    let last = v.chat.turns.len().saturating_sub(1);
    for (i, t) in v.chat.turns.iter().enumerate() {
        let thumbs_w: f64 = t.images.iter().map(|th| th.w as f64 + 8.0).sum();
        let thumb_h = t.images.iter().map(|th| th.h as f64).fold(0.0, f64::max);
        let transcribing = i == last && v.chat.transcribing();
        let q = if t.question.is_empty() && transcribing {
            vec![tr!("Transcribing…").to_string()]
        } else {
            wrap(b.m, FontKind::Body, &t.question, cw - 2.0 * CARD_PAD - thumbs_w)
        };
        let qh = (q.len() as f64 * lh + 2.0 * CARD_PAD - 4.0).max(if t.images.is_empty() {
            0.0
        } else {
            thumb_h + 2.0 * CARD_PAD
        });
        let sy = b.shift;
        b.boxed(true, Rect::new(PAD, y + sy, cw, qh), BoxKind::Card);
        let q_colour = if t.question.is_empty() && transcribing { Colour::Sub } else { Colour::Ink };
        for (k, l) in q.iter().enumerate() {
            b.text_item(
                true,
                PAD + CARD_PAD,
                y + sy + CARD_PAD - 2.0 + k as f64 * lh,
                l,
                FontKind::Body,
                q_colour,
                false,
            );
        }
        // the images beside the question, at the right edge of its card
        let mut tx = PAD + cw - CARD_PAD - thumbs_w + 8.0;
        for th in &t.images {
            let r = Rect::new(tx, y + sy + CARD_PAD, th.w as f64, th.h as f64);
            b.push(true, Shape::Thumb(r, th.clone()), Rect::new(r.x - 2.0, r.y - 2.0, r.w + 4.0, r.h + 4.0));
            tx += th.w as f64 + 8.0;
        }
        y += qh + GAP;

        // the tools it used: a line each; a question of one is a card with the answer to give
        for call in &t.calls {
            for l in wrap(b.m, FontKind::Small, &call.line(), cw) {
                b.text_item(true, PAD, y + sy, &l, FontKind::Small, Colour::Sub, false);
                y += small * 1.25;
            }
            if call.state == CallState::Ask {
                let l = wrap(b.m, FontKind::Body, &call.text, cw - 2.0 * CARD_PAD);
                let ch = l.len() as f64 * lh + 2.0 * CARD_PAD + 6.0 + TAP;
                b.boxed(true, Rect::new(PAD, y + sy + 4.0, cw, ch), BoxKind::Card);
                for (k, s) in l.iter().enumerate() {
                    let ly = y + sy + CARD_PAD + 2.0 + k as f64 * lh;
                    b.text_item(true, PAD + CARD_PAD, ly, s, FontKind::Body, Colour::Ink, false);
                }
                let by = y + sy + 4.0 + ch - CARD_PAD - TAP;
                let mut bx = PAD + CARD_PAD;
                for (label, a) in [(tr!("Allow"), Action::Allow), (tr!("Don't"), Action::Refuse)] {
                    let r = Rect::new(bx, by, button_w(b.m, label).max(110.0), TAP);
                    let yes = a == Action::Allow;
                    b.boxed(true, r, if yes { BoxKind::Primary } else { BoxKind::Button });
                    let bh = b.m.line_height(FontKind::Button);
                    let col = if yes { Colour::OnPrimary } else { Colour::Ink };
                    b.text_item(true, r.x + r.w / 2.0, r.y + (TAP - bh) / 2.0, label, FontKind::Button, col, true);
                    if let Some(vis) = r.intersection(&viewport) {
                        hits.push((vis, a));
                    }
                    bx = r.right() + GAP;
                }
                y += ch + 8.0;
            }
            y += 6.0;
        }

        let shown = &t.answer[..t.shown.min(t.answer.len())];
        let running = i == last && v.chat.busy();
        if running && v.chat.asking().is_some() {
            // it waits for the person, not the person for it
        } else if shown.trim().is_empty() && running {
            let s = match v.chat.phase {
                Some(Phase::Loading) => tr!("Loading the model…"),
                Some(Phase::Transcribing) => tr!("Transcribing…"),
                _ => tr!("Thinking…"),
            };
            if !(transcribing && t.question.is_empty()) {
                b.text_item(true, PAD, y + sy, s, FontKind::Body, Colour::Sub, false);
                y += lh;
            }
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
        // reading aloud: one button under a finished answer, Stop while it is read
        if v.chat.readable(i).is_some() {
            let reading = v.chat.speaking == Some(i);
            let label = if reading { tr!("Stop reading") } else { tr!("Read aloud") };
            let r = Rect::new(PAD, y + sy + 4.0, button_w(b.m, label), TAP);
            b.boxed(true, r, if reading { BoxKind::Primary } else { BoxKind::Button });
            let bh = b.m.line_height(FontKind::Button);
            let col = if reading { Colour::OnPrimary } else { Colour::Ink };
            b.text_item(true, r.x + r.w / 2.0, r.y + (TAP - bh) / 2.0, label, FontKind::Button, col, true);
            if let Some(vis) = r.intersection(&viewport) {
                hits.push((vis, if reading { Action::StopReading } else { Action::ReadAloud(i) }));
            }
            y += TAP + 8.0;
        }
        y += 2.0 * GAP;
    }
    let content_h = y;

    if v.chat.turns.is_empty() {
        let cy = viewport.y + viewport.h * 0.38;
        b.text_item(false, w / 2.0, cy, tr!("Ask the assistant anything."), FontKind::Title, Colour::Ink, true);
        let th = b.m.line_height(FontKind::Title);
        let how = tr!("Type, write with the pen, speak, or show an image. It all stays on this device.");
        for (k, l) in wrap(b.m, FontKind::Small, how, w - 2.0 * PAD).iter().enumerate() {
            let y = cy + th + 6.0 + k as f64 * (small + 2.0);
            b.text_item(false, w / 2.0, y, l, FontKind::Small, Colour::Sub, true);
        }
    }

    // ---- the bar on top ----
    let th = b.m.line_height(FontKind::Title);
    let title_x = if v.menu {
        let r = crate::panel::menu_rect();
        crate::panel::menu_button(&mut b, r);
        hits.push((r, Action::Panel));
        r.right() + 12.0
    } else {
        PAD
    };
    let system = c.tools.as_ref().filter(|t| !t.rows.is_empty());
    // in a narrow window the buttons give up some of the room beside their words
    let mut row =
        vec![button_w(b.m, tr!("New")), button_w(b.m, tr!("Aloud: off")).max(button_w(b.m, tr!("Aloud: on")))];
    row.extend(system.map(|_| button_w(b.m, tr!("Tools"))));
    let n = row.len() as f64;
    let over = title_x + row.iter().sum::<f64>() + (n - 1.0) * GAP + PAD - w;
    let less = (over / n).clamp(0.0, 20.0);
    let new_w = row[0] - less;
    let new_r = Rect::new(w - PAD - new_w, (BAR_H - TAP) / 2.0, new_w, TAP);
    button(&mut b, new_r, tr!("New"), BoxKind::Button, Colour::Ink);
    hits.push((new_r, Action::New));
    let aloud_label = if c.aloud { tr!("Aloud: on") } else { tr!("Aloud: off") };
    let aloud_w = row[1] - less;
    let aloud_r = Rect::new(new_r.x - GAP - aloud_w, new_r.y, aloud_w, TAP);
    button(
        &mut b,
        aloud_r,
        aloud_label,
        if c.aloud { BoxKind::Primary } else { BoxKind::Button },
        if c.aloud { Colour::OnPrimary } else { Colour::Ink },
    );
    hits.push((aloud_r, Action::Aloud));
    let mut left = aloud_r.x;
    if let Some(t) = system {
        let tw = row[2] - less;
        let r = Rect::new(aloud_r.x - GAP - tw, new_r.y, tw, TAP);
        let (kind, col) = if t.any() { (BoxKind::Primary, Colour::OnPrimary) } else { (BoxKind::Button, Colour::Ink) };
        button(&mut b, r, tr!("Tools"), kind, col);
        hits.push((r, Action::Tools));
        left = r.x;
    }
    if title_x + b.m.width(FontKind::Title, tr!("Assistant")) + 8.0 <= left {
        b.text_item(false, title_x, (BAR_H - th) / 2.0, tr!("Assistant"), FontKind::Title, Colour::Ink, false);
    }
    b.push(false, Shape::Bar(Rect::new(0.0, BAR_H - 1.0, w, 1.0), Colour::Sub), Rect::new(0.0, BAR_H - 1.0, w, 1.0));

    // ---- the input zone ----
    b.push(false, Shape::Bar(Rect::new(0.0, zone_y, w, 1.0), Colour::Sub), Rect::new(0.0, zone_y, w, 1.0));
    let mut zy = zone_y + 10.0;
    if !notice_lines.is_empty() {
        for (k, l) in notice_lines.iter().enumerate() {
            b.text_item(false, PAD, zy + k as f64 * (small + 2.0), l, FontKind::Small, Colour::Ink, false);
        }
        zy += notice_h;
    }
    if !c.images.is_empty() {
        let mut x = PAD;
        for (i, th) in c.images.iter().enumerate() {
            let r = Rect::new(x, zy, th.w as f64, th.h as f64);
            b.push(false, Shape::Thumb(r, th.clone()), Rect::new(r.x - 2.0, r.y - 2.0, r.w + 4.0, r.h + 4.0));
            // a tap on the picture takes it off the question again
            let x_r = Rect::new(r.right() - 22.0, r.y, 22.0, 22.0);
            b.push(
                false,
                Shape::Text {
                    x: x_r.x + 11.0,
                    y: x_r.y,
                    text: "×".into(),
                    font: FontKind::Button,
                    colour: Colour::Ink,
                    centre: true,
                },
                Rect::new(x_r.x - 2.0, x_r.y - 2.0, 26.0, 28.0),
            );
            hits.push((Rect::new(r.x, r.y, r.w.max(TAP), r.h.max(TAP)), Action::RemoveImage(i)));
            x += th.w as f64 + 12.0;
        }
        zy += thumbs_h;
    }
    let mut pad_rect = None;
    if let Some(p) = &c.pen {
        let pad = Rect::new(PAD, zy, w - 2.0 * PAD, pad_h);
        pad_rect = Some(pad);
        b.boxed(false, pad, BoxKind::Field);
        // the ruled line the writing sits on
        let base = Rect::new(pad.x + CARD_PAD, pad.y + pad.h * 0.7, pad.w - 2.0 * CARD_PAD, 1.0);
        b.push(false, Shape::Bar(base, Colour::Sub), Rect::new(base.x, base.y - 1.0, base.w, 3.0));
        for ink in &p.ink {
            let bounds = ink
                .pts
                .iter()
                .fold(None, |a: Option<(f32, f32, f32, f32)>, &(x, y)| {
                    Some(match a {
                        None => (x, y, x, y),
                        Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                    })
                })
                .map(|(x0, y0, x1, y1)| {
                    Rect::new(x0 as f64 - 3.0, y0 as f64 - 3.0, (x1 - x0) as f64 + 6.0, (y1 - y0) as f64 + 6.0)
                })
                .unwrap_or_default();
            b.push(false, Shape::Ink(ink.clone()), bounds);
        }
        if p.ink.is_empty() {
            let msg = if p.available { tr!("Write here with the pen") } else { tr!("Handwriting is not available") };
            b.text_item(false, pad.x + pad.w / 2.0, pad.y + pad.h * 0.35, msg, FontKind::Body, Colour::Sub, true);
        }
        zy += pad_h + 8.0;
        // the reading, to check, and what to do with it
        let use_w = button_w(b.m, tr!("Use"));
        let clear_w = button_w(b.m, tr!("Clear"));
        let use_r = Rect::new(w - PAD - use_w, zy, use_w, TAP);
        let clear_r = Rect::new(use_r.x - GAP - clear_w, zy, clear_w, TAP);
        let ready = !p.text.trim().is_empty();
        button(
            &mut b,
            use_r,
            tr!("Use"),
            if ready { BoxKind::Primary } else { BoxKind::Button },
            if ready { Colour::OnPrimary } else { Colour::Sub },
        );
        button(
            &mut b,
            clear_r,
            tr!("Clear"),
            BoxKind::Button,
            if p.ink.is_empty() { Colour::Sub } else { Colour::Ink },
        );
        hits.push((use_r, Action::PenUse));
        hits.push((clear_r, Action::PenClear));
        let tw = clear_r.x - GAP - PAD;
        let lines = wrap(b.m, FontKind::Body, &p.text, tw);
        let shown = lines.last().cloned().unwrap_or_default();
        if !shown.is_empty() {
            b.text_item(false, PAD, zy + (TAP - lh) / 2.0 + 2.0, &shown, FontKind::Body, Colour::Ink, false);
        }
        zy += TAP + 8.0;
        if cand_n > 1 {
            // the candidates after the best one, to pick instead
            let mut x = PAD;
            for (i, t) in p.candidates.iter().enumerate().take(cand_n) {
                let cwid = (b.m.width(FontKind::Button, t) + 28.0).clamp(TAP, w - 2.0 * PAD);
                if x + cwid > w - PAD && i > 0 {
                    break;
                }
                let r = Rect::new(x, zy, cwid, TAP);
                button(
                    &mut b,
                    r,
                    t,
                    if i == 0 { BoxKind::Primary } else { BoxKind::Button },
                    if i == 0 { Colour::OnPrimary } else { Colour::Ink },
                );
                hits.push((r, Action::Candidate(i)));
                x += cwid + GAP;
            }
            zy += TAP + 8.0;
        }
    }
    let field = Rect::new(PAD, zy, field_w, field_h);
    b.boxed(false, field, BoxKind::Field);
    hits.push((field, Action::Field));
    let (tx0, ty0) = (field.x + CARD_PAD, field.y + (field_h - n_in * lh) / 2.0 + 2.0);
    if c.listening {
        b.text_item(
            false,
            field.x + CARD_PAD,
            field.y + (field_h - lh) / 2.0 + 2.0,
            tr!("Listening… release to send"),
            FontKind::Body,
            Colour::Ink,
            false,
        );
    } else {
        if v.input.is_empty() {
            b.text_item(
                false,
                field.x + CARD_PAD,
                field.y + (field_h - lh) / 2.0 + 2.0,
                tr!("Ask something…"),
                FontKind::Body,
                Colour::Sub,
                false,
            );
        }
        for (k, &(a, e)) in in_lines.iter().enumerate() {
            let l = v.input[a..e].trim_end();
            let y = ty0 + k as f64 * lh;
            if !l.is_empty() {
                b.text_item(false, tx0, y, l, FontKind::Body, Colour::Ink, false);
            }
            let (pa, pe) = (v.pending.0.max(a), v.pending.1.min(e));
            if pa < pe {
                let x = tx0 + b.m.width(FontKind::Body, &v.input[a..pa]);
                let pw = b.m.width(FontKind::Body, &v.input[pa..pe]);
                b.bar(Rect::new(x, y + lh - 4.0, pw, 1.0), Colour::Ink);
            }
        }
        if v.focused {
            let k = caret_line(&lines, v.caret).saturating_sub(first_in);
            let lw = b.m.width(FontKind::Body, &v.input[lines[first_in + k].0..v.caret]);
            // spaces at the end of a line may be wider than the field
            let x = (tx0 + lw + 1.0).min(field.right() - CARD_PAD);
            b.bar(Rect::new(x, ty0 + k as f64 * lh, 2.0, lh - 4.0), Colour::Ink);
        }
    }
    let field_lines = FieldLines { x: tx0, y: ty0, lh, first: first_in, lines };
    let btn = Rect::new(w - PAD - btn_w, field.bottom() - TAP, btn_w, TAP);
    let pen_text = c.pen.as_ref().is_some_and(|p| !p.text.trim().is_empty());
    let ready = stoppable || !v.input.trim().is_empty() || pen_text || !c.images.is_empty();
    button(
        &mut b,
        btn,
        btn_label,
        if ready { BoxKind::Primary } else { BoxKind::Button },
        if ready { Colour::OnPrimary } else { Colour::Sub },
    );
    hits.push((btn, Action::SendStop));
    zy += field_h + 8.0;
    // the tools: pen, microphone (held), image, screenshot
    let tools: [(Action, &str, bool); 4] = [
        (Action::Pen, tr!("Pen"), c.pen.is_some()),
        (Action::Mic, if c.listening { tr!("Listening…") } else { tr!("Hold to talk") }, c.listening),
        (Action::Image, tr!("Image"), false),
        (Action::Screenshot, tr!("Screenshot"), false),
    ];
    // each as wide as its words need, the rest of the row shared evenly (the microphone's keeps
    // its width while it listens)
    let need =
        [tr!("Pen"), tr!("Hold to talk"), tr!("Image"), tr!("Screenshot")].map(|l| b.m.width(FontKind::Button, l));
    let spare = (w - 2.0 * PAD - 3.0 * GAP - need.iter().sum::<f64>()) / 4.0;
    let mut tx = PAD;
    for ((a, label, on), need) in tools.iter().zip(need) {
        let r = Rect::new(tx, zy, need + spare, TAP);
        tx = r.right() + GAP;
        button(
            &mut b,
            r,
            label,
            if *on { BoxKind::Primary } else { BoxKind::Button },
            if *on { Colour::OnPrimary } else { Colour::Ink },
        );
        hits.push((r, *a));
    }

    if let Some(t) = system.filter(|t| t.open) {
        let mut over = crate::tools::sheet(&mut b, t, w, h);
        over.append(&mut hits);
        hits = over;
    }

    Scene { items: b.items, hits, viewport, content_h, window, pad: pad_rect, field: field_lines }
}

/// The screen of a first start without a model (spec 002 Scenario 7): what is on offer with its
/// size, source and licence, a Download button that means "I have read the licence", then the
/// progress, or the reason a try failed with Try again. It has no animation: the bar and the
/// numbers change when the service reports, about once a second.
pub fn build_setup(m: &mut dyn Measure, st: &ModelState, notice: Option<&str>, w: f64, h: f64) -> Scene {
    let window = Rect::new(0.0, 0.0, w, h);
    let viewport = Rect::new(0.0, BAR_H, w, (h - BAR_H).max(0.0));
    let lh = m.line_height(FontKind::Body) * 1.3;
    let small = m.line_height(FontKind::Small) * 1.25;
    let mut b = Builder { m, items: Vec::new(), viewport, shift: 0.0 };
    let mut hits = Vec::new();
    b.push(false, Shape::Fill(window), window);
    let th = b.m.line_height(FontKind::Title);
    b.text_item(false, PAD, (BAR_H - th) / 2.0, tr!("Assistant"), FontKind::Title, Colour::Ink, false);
    b.push(false, Shape::Bar(Rect::new(0.0, BAR_H - 1.0, w, 1.0), Colour::Sub), Rect::new(0.0, BAR_H - 1.0, w, 1.0));

    let cw = w - 2.0 * PAD;
    let mut y = BAR_H + 20.0;
    let lines = |b: &mut Builder, y: &mut f64, text: &str, font: FontKind, colour: Colour, step: f64| {
        for l in wrap(b.m, font, text, cw) {
            if !l.is_empty() {
                b.text_item(false, PAD, *y, &l, font, colour, false);
            }
            *y += step;
        }
    };
    lines(&mut b, &mut y, tr!("The assistant needs its model"), FontKind::Title, Colour::Ink, th * 1.2);
    y += 4.0;
    lines(
        &mut b,
        &mut y,
        tr!("It is downloaded once and then works on this device alone. Nothing you say or write is sent anywhere."),
        FontKind::Body,
        Colour::Ink,
        lh,
    );
    y += 10.0;

    if let Some(o) = &st.offer {
        // the card: what, how big, from where, under which licence
        let inner = cw - 2.0 * CARD_PAD;
        let mut rows: Vec<(String, FontKind, Colour)> = vec![(o.name.clone(), FontKind::Body, Colour::Ink)];
        rows.push((
            tr!(
                "Download {size}, needs {room} on this device",
                size = size_words(o.download_bytes),
                room = size_words(o.disk_bytes)
            ),
            FontKind::Small,
            Colour::Ink,
        ));
        rows.push((tr!("From {source}", source = o.source_name), FontKind::Small, Colour::Sub));
        rows.push((tr!("Licence: {name}", name = o.license_name), FontKind::Small, Colour::Ink));
        if !o.license_summary.is_empty() {
            rows.push((o.license_summary.clone(), FontKind::Small, Colour::Sub));
        }
        let mut wrapped: Vec<(String, FontKind, Colour)> = Vec::new();
        for (t, f, c) in rows {
            for l in wrap(b.m, f, &t, inner) {
                wrapped.push((l, f, c));
            }
        }
        let body_h: f64 = wrapped.iter().map(|(_, f, _)| if *f == FontKind::Body { lh } else { small }).sum();
        let card_h = body_h + 2.0 * CARD_PAD;
        b.boxed(false, Rect::new(PAD, y, cw, card_h), BoxKind::Card);
        let mut cy = y + CARD_PAD - 2.0;
        for (l, f, c) in &wrapped {
            b.text_item(false, PAD + CARD_PAD, cy, l, *f, *c, false);
            cy += if *f == FontKind::Body { lh } else { small };
        }
        y += card_h + 10.0;
        // the licence text: a button that opens it
        let lic_w = button_w(b.m, tr!("Read the licence"));
        let lic = Rect::new(PAD, y, lic_w, TAP);
        button(&mut b, lic, tr!("Read the licence"), BoxKind::Button, Colour::Ink);
        hits.push((lic, Action::ModelLicense));
        y += TAP + 14.0;
    }

    if st.working() {
        let (words, frac) = match st.state.as_str() {
            "downloading" => (
                tr!(
                    "Downloading… {done} of {total}",
                    done = size_words(st.done_bytes),
                    total = size_words(st.total_bytes)
                ),
                if st.total_bytes > 0 { st.done_bytes as f64 / st.total_bytes as f64 } else { 0.0 },
            ),
            "verifying" => (tr!("Checking what was downloaded…").to_string(), 1.0),
            _ => (tr!("Setting the model up…").to_string(), 1.0),
        };
        let bar = Rect::new(PAD, y, cw, 18.0);
        b.boxed(false, bar, BoxKind::Field);
        let fill = Rect::new(bar.x + 3.0, bar.y + 3.0, ((bar.w - 6.0) * frac.clamp(0.0, 1.0)).max(0.0), bar.h - 6.0);
        if fill.w > 0.0 {
            b.push(
                false,
                Shape::Bar(fill, Colour::Ink),
                Rect::new(fill.x - 1.0, fill.y - 1.0, fill.w + 2.0, fill.h + 2.0),
            );
        }
        y += bar.h + 10.0;
        lines(&mut b, &mut y, &words, FontKind::Body, Colour::Ink, lh);
        if st.state == "downloading" {
            let stop_w = button_w(b.m, tr!("Stop"));
            let stop = Rect::new(PAD, y + 4.0, stop_w, TAP);
            button(&mut b, stop, tr!("Stop"), BoxKind::Button, Colour::Ink);
            hits.push((stop, Action::ModelStop));
        }
    } else if st.offer.is_some() {
        if st.state == "failed" {
            let icon = 28.0;
            let l = wrap(b.m, FontKind::Body, failure_words(st.error.as_deref()), cw - 2.0 * CARD_PAD - icon - 8.0);
            let eh = (l.len() as f64 * lh + 2.0 * CARD_PAD - 4.0).max(icon + 2.0 * CARD_PAD);
            b.boxed(false, Rect::new(PAD, y, cw, eh), BoxKind::Error);
            b.push(
                false,
                Shape::Icon {
                    name: "dialog-warning-symbolic",
                    cx: PAD + CARD_PAD + icon / 2.0,
                    cy: y + CARD_PAD + icon / 2.0,
                    px: icon,
                },
                Rect::new(PAD + CARD_PAD - 2.0, y + CARD_PAD - 2.0, icon + 4.0, icon + 4.0),
            );
            for (k, s) in l.iter().enumerate() {
                b.text_item(
                    false,
                    PAD + CARD_PAD + icon + 8.0,
                    y + CARD_PAD - 2.0 + k as f64 * lh,
                    s,
                    FontKind::Body,
                    Colour::Ink,
                    false,
                );
            }
            y += eh + 12.0;
        } else {
            lines(
                &mut b,
                &mut y,
                tr!("By tapping Download you accept the licence above."),
                FontKind::Small,
                Colour::Sub,
                small,
            );
            y += 6.0;
        }
        let label = if st.state == "failed" { tr!("Try again") } else { tr!("Download") };
        let bw = button_w(b.m, tr!("Download")).max(button_w(b.m, tr!("Try again"))) + 24.0;
        let r = Rect::new(PAD, y, bw, TAP + 6.0);
        button(&mut b, r, label, BoxKind::Primary, Colour::OnPrimary);
        hits.push((r, Action::ModelDownload));
        y += TAP + 6.0;
    }
    if let Some(n) = notice {
        y += 14.0;
        lines(&mut b, &mut y, n, FontKind::Small, Colour::Ink, small);
    }
    Scene {
        items: b.items,
        hits,
        viewport: Rect::new(0.0, BAR_H, w, 0.0),
        content_h: 0.0,
        window,
        pad: None,
        field: FieldLines::default(),
    }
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
        View {
            chat,
            input,
            caret: input.len(),
            pending: (0, 0),
            focused: false,
            menu: true,
            scroll: 0.0,
            w: 400.0,
            h: 600.0,
            compose: &NO_COMPOSE,
        }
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
    fn an_edited_text_keeps_every_character_in_its_lines() {
        let mut m = fixed();
        for text in ["", "one two  three ", "abcdefghijkl mn", "a\nbc\n", "Straße über  alles   ", "     "] {
            let l = edit_lines(&mut m, FontKind::Body, text, 40.0);
            assert_eq!(l.first().unwrap().0, 0, "{text:?}");
            assert_eq!(l.last().unwrap().1, text.len(), "{text:?}");
            assert!(l.windows(2).all(|p| p[0].1 == p[1].0), "{text:?}: {l:?}");
            for (a, b) in &l {
                assert!(m.width(FontKind::Body, text[*a..*b].trim_end()) <= 40.0, "{text:?}: {l:?}");
            }
        }
        assert_eq!(edit_lines(&mut m, FontKind::Body, "one two three", 40.0), [(0, 4), (4, 8), (8, 13)]);
    }

    #[test]
    fn the_caret_stands_where_the_text_is_edited() {
        let mut m = fixed();
        let chat = Chat::default();
        let long = "word ".repeat(200);
        let caret = |s: &Scene| {
            s.items.iter().find_map(|i| match i.shape {
                Shape::Bar(r, Colour::Ink) if r.w == 2.0 && r.y > s.viewport.bottom() => Some(r),
                _ => None,
            })
        };
        let at =
            |m: &mut Fixed, text: &str, caret: usize| build(m, &View { caret, focused: true, ..view(&chat, text) });
        let a = caret(&at(&mut m, "Hello", 5)).unwrap();
        let b = caret(&at(&mut m, "Hello", 2)).unwrap();
        assert_eq!(a.x - b.x, 3.0 * 8.0);
        assert_eq!(caret(&at(&mut m, "Hello ", 6)).unwrap().x - a.x, 8.0, "a space moves the caret");
        // the caret's line shows, also above the last four
        for c in [0, 300, long.len()] {
            let s = at(&mut m, &long, c);
            let r = caret(&s).expect("the caret shows");
            let f = s.hits.iter().find(|h| h.1 == Action::Field).unwrap().0;
            assert!(r.y >= f.y && r.bottom() <= f.bottom() + 1.0, "{r:?} in {f:?}");
        }
    }

    #[test]
    fn a_tap_and_the_arrows_find_their_place() {
        let mut m = fixed();
        let chat = Chat::default();
        let text = "word ".repeat(20);
        let s = build(&mut m, &View { focused: true, ..view(&chat, &text) });
        let f = &s.field;
        for want in [0, 3, 7, 60, text.len()] {
            let l = caret_line(&f.lines, want);
            if l < f.first {
                continue;
            }
            let x = f.x + (want - f.lines[l].0) as f64 * 8.0 + 2.0;
            let y = f.y + (l - f.first) as f64 * f.lh + 3.0;
            assert_eq!(f.at(&mut m, &text, x, y), want);
        }
        let n = f.lines[0].1;
        assert_eq!(f.vertical(&mut m, &text, 3, true), n + 3);
        assert_eq!(f.vertical(&mut m, &text, n + 3, false), 3);
        assert_eq!(f.vertical(&mut m, &text, 3, false), 0);
        assert_eq!(f.vertical(&mut m, &text, text.len(), true), text.len());
    }

    #[test]
    fn pending_text_is_underlined() {
        let mut m = fixed();
        let chat = Chat::default();
        let s = build(&mut m, &View { pending: (2, 5), focused: true, ..view(&chat, "Hello") });
        let u = s.items.iter().find_map(|i| match i.shape {
            Shape::Bar(r, Colour::Ink) if r.h == 1.0 => Some(r),
            _ => None,
        });
        let u = u.expect("the line under it");
        assert_eq!((u.x - s.field.x, u.w), (16.0, 24.0));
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

    fn thumb(w: u32, h: u32) -> Thumb {
        Thumb { id: w as u64 * 1000 + h as u64, w, h, grey: Arc::new(vec![128; (w * h) as usize]) }
    }

    fn texts(s: &Scene) -> Vec<String> {
        s.items
            .iter()
            .filter_map(|i| match &i.shape {
                Shape::Text { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn an_image_is_shown_small_beside_its_question() {
        let mut m = fixed();
        let mut chat = Chat::default();
        chat.ask_with("What is in this picture of a harbour?", vec![thumb(96, 64)]);
        let s = build(&mut m, &view(&chat, ""));
        let th = s.items.iter().find_map(|i| match &i.shape {
            Shape::Thumb(r, _) => Some(*r),
            _ => None,
        });
        let th = th.expect("the picture is in the scene");
        let card = s
            .items
            .iter()
            .find_map(|i| match &i.shape {
                Shape::Box(r, BoxKind::Card) => Some(*r),
                _ => None,
            })
            .unwrap();
        assert!(card.contains(th.x, th.y) && card.contains(th.right() - 1.0, th.bottom() - 1.0), "{th:?} in {card:?}");
        // the words wrap beside it, not under it
        for i in &s.items {
            if let Shape::Text { x, text, .. } = &i.shape {
                if text.contains("harbour") || text.contains("picture") {
                    assert!(i.bounds.right() <= th.x + 1.0, "{text}: {:?} vs {th:?}", i.bounds);
                    assert!(*x < th.x);
                }
            }
        }
    }

    #[test]
    fn pending_images_show_above_the_input_and_can_be_taken_off() {
        let mut m = fixed();
        let chat = Chat::default();
        let c = Compose { images: vec![thumb(60, 40), thumb(40, 40)], ..Compose::default() };
        let s = build(&mut m, &View { compose: &c, ..view(&chat, "") });
        assert_eq!(s.items.iter().filter(|i| matches!(i.shape, Shape::Thumb(..))).count(), 2);
        assert!(s.hits.iter().any(|(_, a)| *a == Action::RemoveImage(1)));
        // an image alone is enough to send
        let send = s.items.iter().find(|i| matches!(&i.shape, Shape::Box(_, BoxKind::Primary)));
        assert!(send.is_some(), "Send is ready with an image and no words");
    }

    #[test]
    fn every_input_has_a_big_enough_button() {
        let mut m = fixed();
        let chat = Chat::default();
        let s = build(&mut m, &view(&chat, ""));
        for a in
            [Action::Pen, Action::Mic, Action::Image, Action::Screenshot, Action::SendStop, Action::New, Action::Aloud]
        {
            let (r, _) = s.hits.iter().find(|(_, x)| *x == a).unwrap_or_else(|| panic!("{a:?} has no button"));
            assert!(r.h >= TAP - 0.5 && r.w >= TAP, "{a:?}: {r:?}");
        }
    }

    #[test]
    fn the_microphone_shows_listening_while_held() {
        let mut m = fixed();
        let chat = Chat::default();
        let idle = build(&mut m, &view(&chat, ""));
        let c = Compose { listening: true, ..Compose::default() };
        let held = build(&mut m, &View { compose: &c, ..view(&chat, "") });
        assert!(texts(&idle).contains(&"Hold to talk".to_string()));
        assert!(texts(&held).contains(&"Listening… release to send".to_string()));
        assert!(texts(&held).contains(&"Listening…".to_string()));
        // only the field and the button change
        for r in damage(&idle, &held) {
            assert!(r.y >= idle.viewport.bottom(), "{r:?}");
        }
    }

    #[test]
    fn the_pen_area_shows_the_reading_and_its_candidates() {
        let mut m = fixed();
        let chat = Chat::default();
        let none = build(&mut m, &view(&chat, ""));
        assert!(none.pad.is_none());
        let y0 = {
            let c0 = Compose { pen: Some(PenView::default()), ..Compose::default() };
            build(&mut m, &View { compose: &c0, ..view(&chat, "") }).pad.unwrap().y as f32 + 30.0
        };
        let pen = PenView {
            ink: vec![Ink { id: 0, n: 2, pts: Arc::new(vec![(30.0, y0), (90.0, y0 + 20.0)]) }],
            text: "hello".into(),
            candidates: vec!["hello".into(), "hells".into(), "hella".into()],
            available: true,
        };
        let c = Compose { pen: Some(pen), ..Compose::default() };
        let s = build(&mut m, &View { compose: &c, ..view(&chat, "") });
        let pad = s.pad.expect("the writing area");
        assert!(pad.w > 300.0 && pad.h >= 90.0);
        assert!(s.viewport.bottom() <= pad.y, "the conversation ends above the writing area");
        assert!(s.items.iter().any(|i| matches!(i.shape, Shape::Ink(_))));
        let t = texts(&s);
        assert!(t.iter().filter(|x| *x == "hello").count() >= 2, "the reading and the best candidate");
        for a in [Action::PenUse, Action::PenClear, Action::Candidate(0), Action::Candidate(1), Action::Candidate(2)] {
            let (r, _) = s.hits.iter().find(|(_, x)| *x == a).unwrap_or_else(|| panic!("{a:?}"));
            assert!(r.h >= TAP - 0.5);
        }
        // a new stroke changes only the writing area
        let mut c2 = c.clone();
        c2.pen.as_mut().unwrap().ink.push(Ink { id: 1, n: 2, pts: Arc::new(vec![(100.0, y0), (150.0, y0 + 30.0)]) });
        let s2 = build(&mut m, &View { compose: &c2, ..view(&chat, "") });
        let d = damage(&s, &s2);
        assert_eq!(d.len(), 1);
        assert!(pad.intersects(&d[0]) && d[0].h < pad.h + 20.0, "{d:?}");
    }

    #[test]
    fn an_answer_can_be_read_aloud_and_the_reading_stopped() {
        let mut m = fixed();
        let mut chat = Chat::default();
        chat.ask("Hi");
        let running = build(&mut m, &view(&chat, ""));
        assert!(!running.hits.iter().any(|(_, a)| matches!(a, Action::ReadAloud(_))), "not while it is written");
        chat.push_text("Hello there friend. ");
        chat.finish("finished");
        let s = build(&mut m, &view(&chat, ""));
        let (r, _) = s.hits.iter().find(|(_, a)| *a == Action::ReadAloud(0)).expect("Read aloud");
        assert!(r.h >= TAP - 0.5 && s.viewport.contains(r.x, r.y));
        chat.set_speaking(Some(0));
        let s2 = build(&mut m, &view(&chat, ""));
        assert!(s2.hits.iter().any(|(_, a)| *a == Action::StopReading));
        assert!(texts(&s2).contains(&"Stop reading".to_string()));
        // the main button stops too
        assert!(texts(&s2).contains(&"Stop".to_string()) && !texts(&s2).contains(&"Send".to_string()));
        // an empty answer or an error has nothing to read
        let mut c = Chat::default();
        c.ask("x");
        c.finish("finished");
        assert!(!build(&mut m, &view(&c, "")).hits.iter().any(|(_, a)| matches!(a, Action::ReadAloud(_))));
    }

    #[test]
    fn a_spoken_question_shows_that_it_is_transcribed() {
        let mut m = fixed();
        let mut chat = Chat::default();
        chat.ask_spoken("", vec![]);
        let s = build(&mut m, &view(&chat, ""));
        assert!(texts(&s).contains(&"Transcribing…".to_string()));
        chat.transcribed("what time is sunset");
        let t = texts(&build(&mut m, &view(&chat, "")));
        assert!(t.iter().any(|x| x.contains("sunset")) && t.contains(&"Thinking…".to_string()));
    }

    #[test]
    fn a_notice_is_shown_in_plain_words_above_the_input() {
        let mut m = fixed();
        let chat = Chat::default();
        let c = Compose { notice: Some("No microphone was found.".into()), ..Compose::default() };
        let s = build(&mut m, &View { compose: &c, ..view(&chat, "") });
        assert!(texts(&s).iter().any(|t| t.contains("No microphone")));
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
