// SPDX-License-Identifier: GPL-2.0-or-later
//! The side panel with the kept conversations (spec 002 Scenario 5): beside the conversation in
//! a wide window, over it in a narrow one. Its list moves by whole rows, so a step is one update
//! of the screen.

use crate::edit::Edit;
use crate::scene::{
    button, button_w, shift_scene, Action, BoxKind, Builder, Colour, FontKind, Measure, Rect, Scene, BAR_H, PAD, TAP,
};

pub const ROW_H: f64 = 60.0;
const GAP: f64 = 8.0;
/// the least the conversation keeps beside the panel; with less the panel goes over it
const MAIN_MIN: f64 = 480.0;

/// What a row offers besides opening its conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Menu,
    Rename(Edit),
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub title: String,
    pub when: String,
}

#[derive(Clone, Debug, Default)]
pub struct PanelView {
    pub rows: Vec<Row>,
    /// the row of the open conversation
    pub current: Option<usize>,
    /// the first row that shows
    pub first: usize,
    /// the row that shows more than its title
    pub open: Option<(usize, Mode)>,
    /// conversations are kept
    pub keep: bool,
    /// "Delete all" was tapped and waits for a yes
    pub confirm_all: bool,
}

/// The panel's width, and whether it stands beside the conversation.
pub fn place(w: f64) -> (f64, bool) {
    let pw = (w * 0.36).clamp(260.0, 340.0);
    if w - pw >= MAIN_MIN {
        (pw, true)
    } else {
        ((w * 0.8).clamp(0.0, 340.0), false)
    }
}

/// The start of `s` that fits `width`, with "…" when it is cut.
pub fn elide(m: &mut dyn Measure, font: FontKind, s: &str, width: f64) -> String {
    if m.width(font, s) <= width {
        return s.to_string();
    }
    let ends: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
    let (mut lo, mut hi) = (0, ends.len());
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if m.width(font, &format!("{}…", &s[..ends[mid]])) <= width {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    format!("{}…", s[..ends.get(lo).copied().unwrap_or(0)].trim_end())
}

/// Three lines: shows and hides the panel. The caller registers the hit.
pub fn menu_button(b: &mut Builder, r: Rect) {
    b.boxed(false, r, BoxKind::Button);
    for k in 0..3 {
        b.bar(Rect::new(r.x + 13.0, r.y + 14.0 + 7.0 * k as f64, r.w - 26.0, 2.0), Colour::Ink);
    }
}

pub fn menu_rect() -> Rect {
    Rect::new(PAD, (BAR_H - TAP) / 2.0, TAP, TAP)
}

/// How far the list can move, for `rows` rows of which `fit` show.
pub fn last_first(rows: usize, fit: usize) -> usize {
    rows.saturating_sub(fit.max(1))
}

/// Puts the panel into `main`, which was laid out for the width that is left when the panel is
/// `docked`, else for the whole window. Returns how many rows fit.
pub fn add(m: &mut dyn Measure, main: Scene, p: &PanelView, w: f64, h: f64) -> (Scene, usize) {
    let (pw, docked) = place(w);
    let mut s = if docked { shift_scene(main, pw) } else { main };
    s.window = Rect::new(0.0, 0.0, w, h);
    let mut b = Builder::new(m);
    let mut hits: Vec<(Rect, Action)> = Vec::new();
    let (x, iw) = (PAD, pw - 2.0 * PAD);
    let lh = b.m.line_height(FontKind::Body);
    let small = b.m.line_height(FontKind::Small);
    b.fill(Rect::new(0.0, 0.0, pw, h));
    b.bar(Rect::new(pw - 1.0, 0.0, 1.0, h), Colour::Ink);

    // the bar: the same button at the same place as in the conversation's bar
    let menu = menu_rect();
    menu_button(&mut b, menu);
    hits.push((menu, Action::Panel));
    let th = b.m.line_height(FontKind::Title);
    let tx = menu.right() + 12.0;
    let title = elide(b.m, FontKind::Title, tr!("Conversations"), pw - tx - 8.0);
    b.text_item(false, tx, (BAR_H - th) / 2.0, &title, FontKind::Title, Colour::Ink, false);
    b.bar(Rect::new(0.0, BAR_H - 1.0, pw, 1.0), Colour::Sub);

    // the foot: whether conversations are kept, and Delete all
    let ask_all = p.confirm_all && !p.rows.is_empty();
    let foot_h = 10.0
        + if ask_all { small + 6.0 } else { 0.0 }
        + if p.rows.is_empty() { 0.0 } else { TAP + GAP }
        + if ask_all { 0.0 } else { TAP + GAP };
    let foot = h - foot_h;
    b.bar(Rect::new(0.0, foot, pw, 1.0), Colour::Sub);
    let mut y = foot + 10.0;
    if ask_all {
        let q = match p.rows.len() {
            1 => tr!("Delete the conversation for good?").to_string(),
            n => tr!("Delete all {n} conversations for good?", n = n),
        };
        let q = elide(b.m, FontKind::Small, &q, iw);
        b.text_item(false, x, y, &q, FontKind::Small, Colour::Ink, false);
        y += small + 6.0;
        pair(&mut b, &mut hits, x, y, iw, (tr!("Delete all"), Action::DeleteAllYes), (tr!("Keep"), Action::PanelNo));
    } else {
        let r = Rect::new(x, y, iw, TAP);
        let label = if p.keep { tr!("Keep new ones: on") } else { tr!("Keep new ones: off") };
        let (k, c) = if p.keep { (BoxKind::Primary, Colour::OnPrimary) } else { (BoxKind::Button, Colour::Ink) };
        button(&mut b, r, label, k, c);
        hits.push((r, Action::KeepHistory));
        if !p.rows.is_empty() {
            let r = Rect::new(x, y + TAP + GAP, iw, TAP);
            button(&mut b, r, tr!("Delete all"), BoxKind::Button, Colour::Ink);
            hits.push((r, Action::DeleteAll));
        }
    }

    // the list, in whole rows
    let top = BAR_H + GAP;
    let extra = if p.open.is_some() { TAP + GAP } else { 0.0 };
    let room = foot - top - GAP;
    let mut fit = ((room - extra) / ROW_H).floor().max(1.0) as usize;
    let paged = p.rows.len() > fit;
    if paged {
        fit = ((room - extra - TAP - GAP) / ROW_H).floor().max(1.0) as usize;
    }
    let first = p.first.min(last_first(p.rows.len(), fit));
    let mut y = top;
    if p.rows.is_empty() {
        let words = if p.keep { tr!("Nothing here yet.") } else { tr!("Conversations are not kept.") };
        let words = elide(b.m, FontKind::Small, words, iw);
        b.text_item(false, x, y + 8.0, &words, FontKind::Small, Colour::Sub, false);
    }
    for (i, row) in p.rows.iter().enumerate().skip(first).take(fit) {
        let mode = p.open.as_ref().filter(|(k, _)| *k == i).map(|(_, m)| m);
        let rh = ROW_H - 4.0 + if mode.is_some() { TAP + GAP } else { 0.0 };
        let r = Rect::new(x - 8.0, y, iw + 16.0, rh);
        if p.current == Some(i) || mode.is_some() {
            b.boxed(false, r, BoxKind::Card);
        }
        let more = Rect::new(r.right() - TAP, y + (ROW_H - 4.0 - TAP) / 2.0, TAP, TAP);
        let tw = more.x - x - 2.0;
        let line = Rect::new(r.x, r.y, more.x - r.x, ROW_H - 4.0);
        let by = r.y + ROW_H - 4.0;
        if let Some(Mode::Rename(e)) = mode {
            let f = Rect::new(x, y + 6.0, iw, TAP);
            b.boxed(false, f, BoxKind::Field);
            field_line(&mut b, f, e);
            hits.push((f, Action::TitleField));
            pair(&mut b, &mut hits, x, by, iw, (tr!("Save"), Action::RenameYes), (tr!("Cancel"), Action::PanelNo));
        } else {
            let ty = y + (ROW_H - 4.0 - lh - small - 2.0) / 2.0;
            let title = elide(b.m, FontKind::Body, &row.title, tw);
            b.text_item(false, x, ty, &title, FontKind::Body, Colour::Ink, false);
            let sub = if mode == Some(&Mode::Delete) { tr!("Delete it for good?") } else { row.when.as_str() };
            let colour = if mode == Some(&Mode::Delete) { Colour::Ink } else { Colour::Sub };
            b.text_item(false, x, ty + lh + 2.0, sub, FontKind::Small, colour, false);
            for k in 0..3 {
                let c = Rect::new(more.x + TAP / 2.0 - 10.0 + 8.0 * k as f64, more.y + TAP / 2.0 - 2.0, 4.0, 4.0);
                b.bar(c, Colour::Ink);
            }
            hits.push((more, Action::RowMore(i)));
            hits.push((line, Action::Open(i)));
            match mode {
                Some(Mode::Delete) => pair(
                    &mut b,
                    &mut hits,
                    x,
                    by,
                    iw,
                    (tr!("Delete"), Action::DeleteYes),
                    (tr!("Keep"), Action::PanelNo),
                ),
                Some(Mode::Menu) => {
                    pair(&mut b, &mut hits, x, by, iw, (tr!("Rename"), Action::Rename), (tr!("Delete"), Action::Delete))
                }
                _ => {}
            }
        }
        y += rh + 4.0;
    }
    if paged {
        let y = foot - GAP - TAP;
        let bw = (iw - GAP) / 2.0;
        for (k, (label, on)) in
            [(tr!("Newer"), first > 0), (tr!("Older"), first + fit < p.rows.len())].iter().enumerate()
        {
            let r = Rect::new(x + k as f64 * (bw + GAP), y, bw, TAP);
            button(&mut b, r, label, BoxKind::Button, if *on { Colour::Ink } else { Colour::Sub });
            hits.push((r, if k == 0 { Action::Newer } else { Action::Older }));
        }
    }

    // what the panel covers takes no taps; beside a panel that is over the conversation a tap
    // closes it
    hits.push((Rect::new(0.0, 0.0, pw, h), Action::PanelBlank));
    if !docked {
        hits.push((s.window, Action::Panel));
    }
    s.items.append(&mut b.items);
    hits.append(&mut s.hits);
    s.hits = hits;
    (s, fit)
}

/// Two buttons side by side, the first the one that does it.
fn pair(
    b: &mut Builder,
    hits: &mut Vec<(Rect, Action)>,
    x: f64,
    y: f64,
    w: f64,
    one: (&str, Action),
    two: (&str, Action),
) {
    let need = button_w(b.m, one.0);
    let bw = ((w - GAP) / 2.0).max(need.min(w - GAP - TAP));
    let r = Rect::new(x, y, bw, TAP);
    button(b, r, one.0, BoxKind::Primary, Colour::OnPrimary);
    hits.push((r, one.1));
    let r = Rect::new(x + bw + GAP, y, w - bw - GAP, TAP);
    button(b, r, two.0, BoxKind::Button, Colour::Ink);
    hits.push((r, two.1));
}

/// One line of text being edited, moved so that the caret shows.
fn field_line(b: &mut Builder, f: Rect, e: &Edit) {
    let (text, caret, _) = e.shown();
    let w = f.w - 24.0;
    let mut from = 0;
    while b.m.width(FontKind::Body, &text[from..caret]) > w {
        from += text[from..].chars().next().map_or(1, char::len_utf8);
    }
    let mut to = text.len();
    while to > caret && b.m.width(FontKind::Body, &text[from..to]) > w {
        to = text[..to].char_indices().next_back().map_or(caret, |(i, _)| i);
    }
    let lh = b.m.line_height(FontKind::Body);
    let y = f.y + (f.h - lh) / 2.0;
    if to > from {
        b.text_item(false, f.x + 12.0, y, &text[from..to], FontKind::Body, Colour::Ink, false);
    }
    let cx = f.x + 12.0 + b.m.width(FontKind::Body, &text[from..caret]);
    b.bar(Rect::new(cx + 1.0, y, 2.0, lh), Colour::Ink);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::Chat;
    use crate::scene::{build, damage, Fixed, Shape, View, NO_COMPOSE};

    fn rows(n: usize) -> Vec<Row> {
        (0..n).map(|i| Row { title: format!("A question number {i} about things"), when: "12:30".into() }).collect()
    }

    fn scene(p: &PanelView, w: f64, h: f64) -> (Scene, usize) {
        let mut m = Fixed { cw: 8.0, lh: 16.0 };
        let mut chat = Chat::default();
        chat.ask("What is e-ink?");
        chat.push_text("A display. ");
        chat.finish("finished");
        let (pw, docked) = place(w);
        let main = build(
            &mut m,
            &View {
                chat: &chat,
                input: "",
                caret: 0,
                pending: (0, 0),
                focused: false,
                menu: !docked,
                scroll: 0.0,
                w: if docked { w - pw } else { w },
                h,
                compose: &NO_COMPOSE,
            },
        );
        add(&mut m, main, p, w, h)
    }

    /// What a tap at the middle of the first area of `a` does.
    fn tap(s: &Scene, a: Action) -> Option<Action> {
        let (r, _) = s.hits.iter().find(|(_, x)| *x == a)?;
        let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        s.hits.iter().find(|(r, _)| r.contains(x, y)).map(|(_, a)| *a)
    }

    #[test]
    fn beside_the_conversation_in_a_wide_window_over_it_in_a_narrow_one() {
        assert!(place(936.0).1 && !place(600.0).1 && !place(400.0).1);
        let p = PanelView { rows: rows(3), keep: true, ..PanelView::default() };
        let (wide, _) = scene(&p, 936.0, 1200.0);
        let pw = place(936.0).0;
        assert_eq!(wide.viewport.x, pw);
        for a in [Action::Field, Action::New, Action::SendStop, Action::ReadAloud(0)] {
            assert_eq!(tap(&wide, a), Some(a), "{a:?} works beside the panel");
        }
        let at = |s: &Scene, x: f64, y: f64| s.hits.iter().find(|(r, _)| r.contains(x, y)).map(|(_, a)| *a);
        let (narrow, _) = scene(&p, 600.0, 800.0);
        assert_eq!(at(&narrow, 590.0, 780.0), Some(Action::Panel), "a tap beside it closes it");
        assert_eq!(at(&narrow, 3.0, 3.0), Some(Action::PanelBlank), "nothing under it is hit");
    }

    #[test]
    fn everything_in_it_can_be_hit_and_fits() {
        for (w, h) in [(936.0, 1200.0), (600.0, 800.0), (600.0, 450.0), (468.0, 700.0)] {
            for open in [None, Some(Mode::Menu), Some(Mode::Delete), Some(Mode::Rename(Edit::new("A title")))] {
                let p = PanelView {
                    rows: rows(40),
                    current: Some(0),
                    open: open.clone().map(|m| (0, m)),
                    keep: true,
                    ..PanelView::default()
                };
                let (s, fit) = scene(&p, w, h);
                let pw = place(w).0;
                assert!(fit >= 1);
                let mut want =
                    vec![Action::Panel, Action::KeepHistory, Action::DeleteAll, Action::Newer, Action::Older];
                want.extend(match open {
                    None => vec![Action::Open(0), Action::RowMore(0)],
                    Some(Mode::Menu) => vec![Action::Open(0), Action::Rename, Action::Delete],
                    Some(Mode::Delete) => vec![Action::DeleteYes, Action::PanelNo],
                    Some(Mode::Rename(_)) => vec![Action::TitleField, Action::RenameYes, Action::PanelNo],
                });
                for a in want {
                    assert_eq!(tap(&s, a), Some(a), "{a:?} at {w} x {h}");
                    let r = s.hits.iter().find(|(_, x)| *x == a).unwrap().0;
                    assert!(r.w >= TAP && r.h >= TAP - 0.5 && r.right() <= pw + 1.0 && r.bottom() <= h, "{a:?}: {r:?}");
                }
            }
        }
    }

    #[test]
    fn the_list_moves_by_rows_to_its_end() {
        let mut p = PanelView { rows: rows(40), keep: true, ..PanelView::default() };
        let (_, fit) = scene(&p, 600.0, 800.0);
        p.first = 999;
        let (s, _) = scene(&p, 600.0, 800.0);
        let shown: Vec<usize> =
            s.hits.iter().filter_map(|(_, a)| if let Action::Open(i) = a { Some(*i) } else { None }).collect();
        assert_eq!(shown, (40 - fit..40).collect::<Vec<_>>());
        p.rows.truncate(2);
        let (s, _) = scene(&p, 600.0, 800.0);
        assert!(!s.hits.iter().any(|(_, a)| *a == Action::Older), "no paging for two");
    }

    #[test]
    fn long_titles_are_cut_and_changes_stay_in_the_panel() {
        let mut m = Fixed { cw: 8.0, lh: 16.0 };
        assert_eq!(elide(&mut m, FontKind::Body, "short", 80.0), "short");
        assert_eq!(elide(&mut m, FontKind::Body, "Straßenbahnfahrt", 80.0), "Straßenba…");
        let mut p = PanelView { rows: rows(5), keep: true, ..PanelView::default() };
        let (a, _) = scene(&p, 936.0, 1200.0);
        p.open = Some((1, Mode::Menu));
        let (b, _) = scene(&p, 936.0, 1200.0);
        for r in damage(&a, &b) {
            assert!(r.x < place(936.0).0, "{r:?}");
        }
    }

    #[test]
    fn the_title_being_written_keeps_its_caret_in_view() {
        let title = "a very long title that does not fit into the narrow field of the panel";
        for at in [0, 30, title.len()] {
            let mut e = Edit::new(title);
            e.move_to(at);
            let p = PanelView { rows: rows(1), open: Some((0, Mode::Rename(e))), keep: true, ..PanelView::default() };
            let (s, _) = scene(&p, 600.0, 800.0);
            let f = s.hits.iter().find(|(_, a)| *a == Action::TitleField).unwrap().0;
            let caret = s.items.iter().find_map(|i| match i.shape {
                Shape::Bar(r, _) if r.w == 2.0 && f.contains(r.x, r.y) => Some(r),
                _ => None,
            });
            assert!(caret.is_some(), "at {at}");
        }
    }
}
