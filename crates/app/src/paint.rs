// SPDX-License-Identifier: GPL-2.0-or-later
//! Drawing a scene with the GlassineOS UI library, in the person's voice (spec 002: the look of
//! the other apps). Only what is inside the damaged rectangles is drawn.

use crate::scene::{BoxKind, Colour, FontKind, Item, Measure, Rect, Scene, Shape};
use glassine_ui::{Align, BoxStyle, Draw, Font, Layout, Paint, Voice};
use std::collections::HashMap;

/// The voice the person chose in the shell (the same file the other apps read), White if none.
pub fn voice_name() -> String {
    if let Ok(v) = std::env::var("GLASSINE_ASSISTANT_VOICE") {
        if !v.is_empty() {
            return v;
        }
    }
    let dir = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|d| !d.is_empty())
        .or_else(|| std::env::var("HOME").ok().map(|h| format!("{h}/.config")));
    dir.and_then(|d| std::fs::read_to_string(format!("{d}/glassine-shell/theme")).ok())
        .and_then(|t| t.split_whitespace().next().map(str::to_string))
        .unwrap_or_else(|| "white".into())
}

pub fn font(v: Voice, k: FontKind) -> Font {
    match k {
        FontKind::Title => v.n_title_font(),
        FontKind::Body => v.n_body_font(),
        FontKind::Small => {
            let f = v.n_body_font();
            f.with_px(f.px() * 0.85)
        }
        FontKind::Button => v.name_font(),
    }
}

fn colour(v: Voice, c: Colour) -> u32 {
    match c {
        Colour::Ink => v.ink(),
        Colour::Sub => v.sub(),
        Colour::OnPrimary => v.tog_on_fg(),
    }
}

fn box_style(v: Voice, k: BoxKind) -> BoxStyle {
    match k {
        BoxKind::Card => v.card(),
        BoxKind::Button => v.btn(),
        BoxKind::Primary => v.tog_on(),
        BoxKind::Field => v.card(),
        BoxKind::Error => v.card(),
    }
}

/// Text sizes from the library, for the layout; the widths are remembered, so that laying out a
/// long conversation again after every word costs little.
pub struct UiMeasure {
    cr: cairo::Context,
    voice: Voice,
    widths: HashMap<(FontKind, String), f64>,
    heights: HashMap<FontKind, f64>,
}

impl UiMeasure {
    pub fn new(cr: cairo::Context, voice: Voice) -> UiMeasure {
        UiMeasure { cr, voice, widths: HashMap::new(), heights: HashMap::new() }
    }
}

impl Measure for UiMeasure {
    fn width(&mut self, k: FontKind, s: &str) -> f64 {
        if let Some(w) = self.widths.get(&(k, s.to_string())) {
            return *w;
        }
        let w = Layout::new(&self.cr, self.voice).text_size(&font(self.voice, k), s).width;
        if self.widths.len() > 20000 {
            self.widths.clear();
        }
        self.widths.insert((k, s.to_string()), w);
        w
    }
    fn line_height(&mut self, k: FontKind) -> f64 {
        let (cr, v) = (&self.cr, self.voice);
        *self.heights.entry(k).or_insert_with(|| Layout::new(cr, v).text_size(&font(v, k), "Ag").height)
    }
}

fn item(p: &Paint, v: Voice, it: &Item) {
    match &it.shape {
        Shape::Fill(r) => p.fill_rect(r.x, r.y, r.w, r.h, v.screen_bg()),
        Shape::Box(r, k) => p.draw_box(r.x, r.y, r.w, r.h, &box_style(v, *k)),
        Shape::Text { x, y, text, font: f, colour: c, centre } => {
            let a = if *centre { Align::Centre } else { Align::Left };
            p.text(&font(v, *f), text, *x, *y, a, 0.0, colour(v, *c));
        }
        Shape::Bar(r, c) => p.fill_rect(r.x, r.y, r.w, r.h, colour(v, *c)),
        Shape::Icon { name, cx, cy, px } => {
            if !p.icon(name, *px, *cx, *cy, v.ink()) {
                p.icon_material("warning", *px, *cx, *cy, v.ink());
            }
        }
    }
}

/// Draws what is inside `damage` (window units) of `scene` onto `cr`, which is at the
/// window's scale already.
pub fn paint(cr: &cairo::Context, v: Voice, scene: &Scene, damage: &[Rect]) {
    let p = Paint::new(cr, v);
    for d in damage {
        let Some(d) = d.intersection(&scene.window) else { continue };
        let _ = cr.save();
        cr.rectangle(d.x, d.y, d.w, d.h);
        cr.clip();
        for it in scene.items.iter().filter(|i| i.bounds.intersects(&d)) {
            if it.in_view {
                let _ = cr.save();
                let vp = scene.viewport;
                cr.rectangle(vp.x, vp.y, vp.w, vp.h);
                cr.clip();
                item(&p, v, it);
                let _ = cr.restore();
            } else {
                item(&p, v, it);
            }
        }
        let _ = cr.restore();
    }
}
