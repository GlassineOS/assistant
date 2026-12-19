// SPDX-License-Identifier: GPL-2.0-or-later
//! The main view drawn without a screen: to a cairo image surface, saved as PNG files for a
//! look at the states (`GLASSINE_ASSISTANT_PNG_DIR`, else `target/png`), and checked: drawing
//! only the damaged rectangles of a change gives the same picture as drawing it all.

use cairo::{Context, Format, ImageSurface};
use glassine_assistant_app::chat::{plain, Chat, Phase};
use glassine_assistant_app::paint::{paint, UiMeasure};
use glassine_assistant_app::scene::{build_follow, damage, Scene, View};
use glassine_ui::{voice_in, Voice};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

/// the drawing library is not for several threads at once: the tests take turns
static LIB: Mutex<()> = Mutex::new(());
fn lock() -> MutexGuard<'static, ()> {
    LIB.lock().unwrap_or_else(|e| e.into_inner())
}

const W: f64 = 600.0;
const H: f64 = 800.0;
const S: f64 = 1.5;

fn out_dir() -> PathBuf {
    let d = std::env::var("GLASSINE_ASSISTANT_PNG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("png"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

struct Rig {
    v: Voice,
    m: UiMeasure,
}

impl Rig {
    fn new(voice: &str, scheme: &str) -> Rig {
        glassine_ui::init();
        let v = voice_in(voice, scheme);
        let cr = Context::new(ImageSurface::create(Format::Rgb24, 1, 1).unwrap()).unwrap();
        Rig { v, m: UiMeasure::new(cr, v) }
    }

    fn scene(&mut self, chat: &Chat, input: &str, focused: bool, scroll: f64, h: f64) -> Scene {
        let view = View { chat, input, focused, scroll, w: W, h };
        build_follow(&mut self.m, &view, true).0
    }

    fn surface(&self) -> ImageSurface {
        ImageSurface::create(Format::Rgb24, (W * S) as i32, (H * S) as i32).unwrap()
    }

    fn draw(&self, surface: &ImageSurface, scene: &Scene, dmg: &[glassine_assistant_app::scene::Rect]) {
        let cr = Context::new(surface).unwrap();
        cr.scale(S, S);
        paint(&cr, self.v, scene, dmg);
    }

    fn render(&self, scene: &Scene) -> ImageSurface {
        let s = self.surface();
        self.draw(&s, scene, &[scene.window]);
        s
    }
}

fn save(s: &ImageSurface, name: &str) {
    let mut f = std::fs::File::create(out_dir().join(name)).unwrap();
    s.write_to_png(&mut f).unwrap();
}

fn pixels(s: &mut ImageSurface) -> Vec<u8> {
    s.flush();
    s.data().unwrap().to_vec()
}

fn story() -> Chat {
    let mut c = Chat::default();
    c.ask("What is the difference between e-ink and an LCD screen?");
    c.push_text("An LCD lights its pixels from behind, so it needs power all the time to show anything. ");
    c.push_text("E-ink holds its picture without power and is read by reflected light, like paper. ");
    c.finish("finished");
    c.ask("Why does it flicker when the page changes?");
    c.push_text("To change a page, the ink particles are driven to white and then to black. This takes a moment, and the whole panel may flash to clear ghosts of the old page. The words I am writing now come in");
    c.push_text(" one");
    c
}

fn states(r: &mut Rig) -> Vec<(&'static str, Scene)> {
    let mut v = Vec::new();
    v.push(("empty", r.scene(&Chat::default(), "", false, 0.0, H)));
    let mut c = Chat::default();
    c.ask("Hello");
    v.push(("waiting", r.scene(&c, "", false, 0.0, H)));
    c.set_phase(Phase::Loading);
    v.push(("loading", r.scene(&c, "", false, 0.0, H)));
    v.push(("streaming", r.scene(&story(), "", false, 0.0, H)));
    let mut c = Chat::default();
    c.ask("What is the capital of Australia, and why is it not Sydney?");
    c.fail(plain(Some("not-enough-memory"), None));
    v.push(("error-memory", r.scene(&c, "What is the capital of Australia, and why is it not Sydney?", true, 0.0, H)));
    let mut c = story();
    c.finish("stopped");
    v.push(("stopped", r.scene(&c, "", false, 0.0, H)));
    // the keyboard is up: the window is lower, the field is at its bottom
    v.push(("typing-keyboard", r.scene(&story(), "And what about colour screens, do they", true, 0.0, H * 0.58)));
    let mut c = Chat::default();
    for i in 0..8 {
        c.ask(&format!("Question number {i}: tell me something about topic {i}."));
        c.push_text("This is a reasonably long answer that takes up several lines on the screen so that the conversation grows past one page. ");
        c.finish("finished");
    }
    v.push(("long", r.scene(&c, "", false, 0.0, H)));
    v
}

#[test]
fn the_states_render_to_png() {
    let _g = lock();
    for (voice, scheme) in [("white", "eink"), ("editorial", "eink"), ("white", "paper")] {
        let mut r = Rig::new(voice, scheme);
        for (name, scene) in states(&mut r) {
            let mut s = r.render(&scene);
            // the screen is not blank: there is ink
            let px = pixels(&mut s);
            let bg = px[0..4].to_vec();
            assert!(px.chunks(4).any(|p| p != bg.as_slice()), "{name} drew nothing");
            save(&s, &format!("{voice}-{scheme}-{name}.png"));
        }
    }
}

#[test]
fn drawing_only_the_damage_equals_drawing_everything() {
    let _g = lock();
    let mut r = Rig::new("white", "eink");
    // typing, an answer growing word by word, the answer ending
    let mut chat = Chat::default();
    chat.ask("Why is the sky blue?");
    let mut steps: Vec<(Chat, String, bool)> = vec![(chat.clone(), String::new(), false)];
    for w in "Sunlight is made of all colours. The air scatters blue light much more than red. ".split_inclusive(' ') {
        chat.push_text(w);
        steps.push((chat.clone(), String::new(), false));
    }
    chat.finish("finished");
    steps.push((chat.clone(), String::new(), false));
    steps.push((chat.clone(), "And at sunset".into(), true));
    let mut err = chat.clone();
    err.ask("again");
    err.fail(plain(Some("no-model"), None));
    steps.push((err, "again".into(), true));

    let mut cur = r.surface();
    let mut old = r.scene(&Chat::default(), "", false, 0.0, H);
    r.draw(&cur, &old, &[old.window]);
    let mut redrawn = 0.0;
    let mut total = 0.0;
    for (i, (c, input, focus)) in steps.iter().enumerate() {
        let new = r.scene(c, input, *focus, 0.0, H);
        let d = damage(&old, &new);
        r.draw(&cur, &new, &d);
        let mut full = r.render(&new);
        let (a, b) = (pixels(&mut cur), pixels(&mut full));
        if a != b {
            let p = a.iter().zip(&b).position(|(x, y)| x != y).unwrap() / 4;
            let stride = (W * S) as usize;
            panic!("step {i}: the damage missed a change, first at ({}, {})", p % stride, p / stride);
        }
        redrawn += d.iter().map(|x| x.w * x.h).sum::<f64>();
        total += W * H;
        old = new;
    }
    // growing by a word changes a small part of the window
    assert!(redrawn / total < 0.2, "{}", redrawn / total);
    save(&cur, "incremental-final.png");
}
