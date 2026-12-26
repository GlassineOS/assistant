// SPDX-License-Identifier: GPL-2.0-or-later
//! The main view drawn without a screen: to a cairo image surface, saved as PNG files for a
//! look at the states (`GLASSINE_ASSISTANT_PNG_DIR`, else `target/png`), and checked: drawing
//! only the damaged rectangles of a change gives the same picture as drawing it all.

use cairo::{Context, Format, ImageSurface};
use glassine_assistant_app::chat::{plain, Chat, Phase};
use glassine_assistant_app::edit::Edit;
use glassine_assistant_app::media;
use glassine_assistant_app::paint::{paint, UiMeasure};
use glassine_assistant_app::panel::{self, Mode, PanelView, Row};
use glassine_assistant_app::scene::{build_follow, damage, Compose, Ink, PenView, Rect, Scene, View};
use glassine_ui::{voice_in, Voice};
use std::path::PathBuf;
use std::sync::Arc;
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
        self.scene_c(chat, input, focused, scroll, h, &glassine_assistant_app::scene::NO_COMPOSE)
    }

    fn scene_c(&mut self, chat: &Chat, input: &str, focused: bool, scroll: f64, h: f64, compose: &Compose) -> Scene {
        let view =
            View { chat, input, caret: input.len(), pending: (0, 0), focused, menu: true, scroll, w: W, h, compose };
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

/// A picture to ask about: a harbour-ish gradient with a horizon and a sun, as a real PNG.
fn picture() -> media::Picked {
    let img = image::RgbImage::from_fn(640, 420, |x, y| {
        let (dx, dy) = (x as f32 - 460.0, y as f32 - 120.0);
        if (dx * dx + dy * dy).sqrt() < 50.0 {
            image::Rgb([255, 250, 200])
        } else if y < 260 {
            let v = 150 + (y / 4) as u8;
            image::Rgb([v, v, 255])
        } else {
            let v = 40 + ((y - 260) / 3) as u8 + (((x / 24) % 2) * 20) as u8;
            image::Rgb([v / 2, v, v])
        }
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    media::load("harbour.png", out.into_inner()).unwrap()
}

/// Handwriting for the pictures: a few wavy strokes inside the area, as the pen reports them.
fn writing(x0: f64, y0: f64, strokes: usize) -> Vec<Ink> {
    (0..strokes)
        .map(|k| {
            let pts: Vec<(f32, f32)> = (0..40)
                .map(|i| {
                    let t = i as f64 / 39.0;
                    let x = x0 + 20.0 + k as f64 * 70.0 + t * 55.0;
                    let y = y0 + 40.0 - (t * 9.0).sin() * 14.0 - t * 12.0 * ((k % 2) as f64);
                    (x as f32, y as f32)
                })
                .collect();
            Ink { id: k as u32, n: pts.len(), pts: Arc::new(pts) }
        })
        .collect()
}

fn pad_y(r: &mut Rig) -> f64 {
    let c = Compose { pen: Some(PenView::default()), ..Compose::default() };
    r.scene_c(&Chat::default(), "", false, 0.0, H, &c).pad.unwrap().y
}

fn modalities(r: &mut Rig) -> Vec<(&'static str, Scene)> {
    let mut v = Vec::new();
    let py = pad_y(r);
    let strokes = writing(16.0, py, 4);
    let mut chat = story();
    chat.finish("finished");
    // the pen: while writing (a reading, no candidates yet) and at the pause (candidates)
    let writing_now = Compose {
        pen: Some(PenView { ink: strokes[..3].to_vec(), text: "Wha".into(), candidates: vec![], available: true }),
        ..Compose::default()
    };
    v.push(("pen-writing", r.scene_c(&chat, "Please tell me", true, 0.0, H, &writing_now)));
    let paused = Compose {
        pen: Some(PenView {
            ink: strokes.clone(),
            text: "What time".into(),
            candidates: vec!["What time".into(), "What tine".into(), "Whet time".into()],
            available: true,
        }),
        ..Compose::default()
    };
    v.push(("pen-candidates", r.scene_c(&chat, "Please tell me", true, 0.0, H, &paused)));
    let nopen = Compose { pen: Some(PenView { available: false, ..PenView::default() }), ..Compose::default() };
    v.push(("pen-unavailable", r.scene_c(&Chat::default(), "", false, 0.0, H, &nopen)));
    // the microphone
    let held = Compose { listening: true, aloud: true, ..Compose::default() };
    v.push(("recording", r.scene_c(&chat, "", false, 0.0, H, &held)));
    let mut c = Chat::default();
    c.ask_spoken("", vec![]);
    v.push(("transcribing", r.scene(&c, "", false, 0.0, H)));
    c.transcribed("What is the tallest building in the world?");
    c.push_text("The tallest building is the Burj Khalifa in Dubai, at ");
    v.push(("spoken-question", r.scene(&c, "", false, 0.0, H)));
    // images
    let pic = picture();
    let pending = Compose { images: vec![pic.thumb.clone()], aloud: true, ..Compose::default() };
    v.push(("image-pending", r.scene_c(&Chat::default(), "What boats are in this harbour?", true, 0.0, H, &pending)));
    let mut c = Chat::default();
    c.ask_with("What boats are in this harbour?", vec![pic.thumb.clone()]);
    c.push_text("The picture shows a calm harbour under a pale sky, with a low sun over the water. I cannot make out any boats, ");
    c.push_text("only the reflections of the quay on the water.");
    c.finish("finished");
    v.push(("image-question", r.scene_c(&c, "", false, 0.0, H, &Compose { aloud: true, ..Compose::default() })));
    // reading aloud
    c.set_speaking(Some(0));
    v.push(("reading-aloud", r.scene_c(&c, "", false, 0.0, H, &Compose { aloud: true, ..Compose::default() })));
    let sorry = Compose { notice: Some(audio_words()), aloud: true, ..Compose::default() };
    v.push(("no-microphone", r.scene_c(&chat, "", false, 0.0, H, &sorry)));
    v
}

fn audio_words() -> String {
    glassine_assistant_app::audio::AudioError::NoDevice.plain(true).to_string()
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
    v.extend(modalities(r));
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

type Step = (Chat, String, bool, Compose);

/// Draws each step incrementally (only the damage, snapped to device pixels as the window does)
/// and checks it equals drawing the whole step; returns the share of the window redrawn.
fn check_incremental(r: &mut Rig, steps: &[Step], png: &str) -> f64 {
    let mut cur = r.surface();
    let mut old = r.scene(&Chat::default(), "", false, 0.0, H);
    r.draw(&cur, &old, &[old.window]);
    let mut redrawn = 0.0;
    let mut total = 0.0;
    for (i, (c, input, focus, compose)) in steps.iter().enumerate() {
        let new = r.scene_c(c, input, *focus, 0.0, H, compose);
        let d = damage(&old, &new);
        // as the window does: whole device pixels
        let snapped: Vec<_> = d
            .iter()
            .map(|r| {
                let (x0, y0) = ((r.x * S).floor().max(0.0), (r.y * S).floor().max(0.0));
                let (x1, y1) = ((r.right() * S).ceil().min(W * S), (r.bottom() * S).ceil().min(H * S));
                glassine_assistant_app::scene::Rect::new(x0 / S, y0 / S, (x1 - x0) / S, (y1 - y0) / S)
            })
            .collect();
        r.draw(&cur, &new, &snapped);
        let mut full = r.render(&new);
        let (a, b) = (pixels(&mut cur), pixels(&mut full));
        // equal, but for a rounding of 2/255 at the antialiased edge of a box that is redrawn inside
        // a clip (cairo rounds the coverage of such a pixel differently); a missed change is far off
        let off = |x: &u8, y: &u8| x.abs_diff(*y) > 2;
        if a.iter().zip(&b).any(|(x, y)| off(x, y)) {
            let p = a.iter().zip(&b).position(|(x, y)| off(x, y)).unwrap() / 4;
            let stride = (W * S) as usize;
            let (px, py) = ((p % stride) as f64 / S, (p / stride) as f64 / S);
            for it in new.items.iter().filter(|it| it.bounds.contains(px, py)) {
                eprintln!("new item at the mismatch: {:?} bounds {:?}", it.shape, it.bounds);
            }
            for it in old.items.iter().filter(|it| it.bounds.contains(px, py)) {
                eprintln!("old item at the mismatch: {:?} bounds {:?}", it.shape, it.bounds);
            }
            save(&cur, "mismatch-incremental.png");
            save(&full, "mismatch-full.png");
            panic!("step {i}: the damage missed a change, first at ({}, {}); damage {d:?}", p % stride, p / stride);
        }
        redrawn += d.iter().map(|x| x.w * x.h).sum::<f64>();
        total += W * H;
        old = new;
    }
    save(&cur, png);
    redrawn / total
}

#[test]
fn drawing_only_the_damage_equals_drawing_everything() {
    let _g = lock();
    let mut r = Rig::new("white", "eink");
    // typing, an answer growing word by word, the answer ending
    let mut chat = Chat::default();
    chat.ask("Why is the sky blue?");
    let none = Compose::default();
    let mut steps: Vec<Step> = vec![(chat.clone(), String::new(), false, none.clone())];
    for w in "Sunlight is made of all colours. The air scatters blue light much more than red. ".split_inclusive(' ') {
        chat.push_text(w);
        steps.push((chat.clone(), String::new(), false, none.clone()));
    }
    chat.finish("finished");
    steps.push((chat.clone(), String::new(), false, none.clone()));
    steps.push((chat.clone(), "And at sunset".into(), true, none.clone()));
    let mut err = chat.clone();
    err.ask("again");
    err.fail(plain(Some("no-model"), None));
    steps.push((err, "again".into(), true, none.clone()));
    // growing by a word changes a small part of the window
    let share = check_incremental(&mut r, &steps, "incremental-final.png");
    assert!(share < 0.2, "{share}");
}

#[test]
fn the_other_ways_to_ask_redraw_only_what_changed() {
    let _g = lock();
    let mut r = Rig::new("white", "eink");
    let py = pad_y(&mut r);
    let strokes = writing(16.0, py, 4);
    let mut chat = Chat::default();
    chat.ask("Why is the sky blue?");
    chat.push_text("Sunlight is made of all colours. ");
    chat.finish("finished");
    let c0 = Compose { aloud: true, ..Compose::default() };
    let mut steps: Vec<Step> = vec![(chat.clone(), String::new(), false, c0.clone())];
    // the pen opens, strokes arrive, the reading grows, candidates come, one is used
    let mut pen = PenView { available: true, ..PenView::default() };
    steps.push((chat.clone(), String::new(), false, Compose { pen: Some(pen.clone()), ..c0.clone() }));
    for (k, text) in ["", "Wh", "What", "What time"].iter().enumerate() {
        pen.ink = strokes[..=k.min(3)].to_vec();
        pen.text = text.to_string();
        steps.push((chat.clone(), String::new(), false, Compose { pen: Some(pen.clone()), ..c0.clone() }));
    }
    pen.candidates = vec!["What time".into(), "What tine".into()];
    steps.push((chat.clone(), String::new(), false, Compose { pen: Some(pen.clone()), ..c0.clone() }));
    steps.push((chat.clone(), "What time".into(), true, c0.clone()));
    // the microphone is held, the question is transcribed and answered, then read aloud
    steps.push((chat.clone(), "What time".into(), false, Compose { listening: true, ..c0.clone() }));
    let mut spoken = chat.clone();
    spoken.ask_spoken("What time", vec![]);
    steps.push((spoken.clone(), String::new(), false, c0.clone()));
    spoken.transcribed("is sunset");
    steps.push((spoken.clone(), String::new(), false, c0.clone()));
    spoken.push_text("Sunset is at six in the evening, ");
    steps.push((spoken.clone(), String::new(), false, c0.clone()));
    spoken.push_text("more or less. ");
    spoken.finish("finished");
    spoken.set_speaking(Some(1));
    steps.push((spoken.clone(), String::new(), false, c0.clone()));
    spoken.set_speaking(None);
    steps.push((spoken.clone(), String::new(), false, c0.clone()));
    // an image is added, asked about, and a device note comes and goes
    let pic = picture();
    steps.push((
        spoken.clone(),
        "What is this?".into(),
        true,
        Compose { images: vec![pic.thumb.clone()], ..c0.clone() },
    ));
    let mut q = spoken.clone();
    q.ask_with("What is this?", vec![pic.thumb.clone()]);
    steps.push((q.clone(), String::new(), false, c0.clone()));
    q.push_text("A harbour. ");
    q.finish("finished");
    steps.push((q.clone(), String::new(), false, c0.clone()));
    steps.push((q, String::new(), false, Compose { notice: Some(audio_words()), ..c0.clone() }));
    steps.push((spoken, String::new(), false, c0));
    let share = check_incremental(&mut r, &steps, "incremental-modalities-final.png");
    assert!(share < 0.5, "{share}");
}

// Spec 002 Scenario 7, FR-013: the first start without a model. The three screens (the offer,
// the download, a failure) are drawn and saved, and the progress changes only its own part of
// the screen: no full-window redraw while the bytes count up.
#[test]
fn the_model_offer_screens_and_their_incremental_progress() {
    use glassine_assistant_app::model::ModelState;
    use glassine_assistant_app::scene::build_setup;
    let _l = lock();
    let mut r = Rig::new("editorial", "light");
    let offer = serde_json::json!({
        "id": "m", "name": "LFM3-Omni 2B (4-bit, Q4_K_M)", "download_bytes": 1_369_000_000u64, "disk_bytes": 1_369_000_000u64,
        "source": {"name": "Hugging Face, LiquidAI/LFM3-Omni-2B-GGUF (Liquid AI)", "url": "https://huggingface.co/x"},
        "license": {"name": "LFM Open License v1.0", "url": "https://huggingface.co/x/LICENSE",
            "summary": "You may use, change and share the model for free. Commercial use is licensed only while your organisation's annual revenue is below US$ 10 million; above that you need a licence from Liquid AI. Read the full text before you agree."}
    });
    let state = |state: &str, done: u64, err: Option<&str>| {
        ModelState::parse(&serde_json::json!({
            "state": state, "offer": offer, "installed": null,
            "error": err.map(|c| serde_json::json!({"code": c, "message": "x"})),
            "progress": {"done_bytes": done, "total_bytes": 1_369_000_000u64}
        }))
    };
    let scene = |r: &mut Rig, st: &ModelState, n: Option<&str>| build_setup(&mut r.m, st, n, W, H);
    let offer_scene = scene(&mut r, &state("none", 0, None), None);
    save(&r.render(&offer_scene), "model-offer.png");
    let actions: Vec<_> = offer_scene.hits.iter().map(|(_, a)| *a).collect();
    use glassine_assistant_app::scene::Action;
    assert!(actions.contains(&Action::ModelDownload) && actions.contains(&Action::ModelLicense));
    let a = scene(&mut r, &state("downloading", 212_000_000, None), None);
    let b = scene(&mut r, &state("downloading", 431_000_000, None), None);
    save(&r.render(&b), "model-downloading.png");
    assert!(b.hits.iter().any(|(_, x)| *x == Action::ModelStop));
    assert!(!b.hits.iter().any(|(_, x)| *x == Action::ModelDownload));
    let failed =
        scene(&mut r, &state("failed", 0, Some("no-connection")), Some("The licence could not be opened here."));
    save(&r.render(&failed), "model-failed.png");
    assert!(failed.hits.iter().any(|(_, x)| *x == Action::ModelDownload));
    // the progress step touches the bar and the numbers, a small part of the window
    let dmg = damage(&a, &b);
    assert!(!dmg.is_empty());
    let area: f64 = dmg.iter().map(|d| d.w * d.h).sum();
    assert!(area < 0.15 * W * H, "the progress redrew {:.0} % of the window", 100.0 * area / (W * H));
    // drawing only the damage gives the picture of drawing it all
    let mut inc = r.render(&a);
    r.draw(&inc, &b, &dmg);
    let mut full = r.render(&b);
    assert!(pixels(&mut inc) == pixels(&mut full), "the incremental picture differs from the full one");
}

/// The side panel over the conversation (narrow) and beside it (wide), in its states.
#[test]
fn the_side_panel_renders_and_redraws_only_what_changed() {
    let _g = lock();
    let row = |t: &str, w: &str| Row { title: t.into(), when: w.into() };
    let mut rows = vec![
        row("What is the difference between e-ink and an LCD screen?", "14:05"),
        row("Zug nach München morgen früh", "09:12"),
        row("Rezept für Kürbissuppe", "23 Dec"),
    ];
    rows.extend((0..20).map(|i| row(&format!("An older conversation {i}"), "3 Nov")));
    let p = |open: Option<(usize, Mode)>, all: bool| PanelView {
        rows: rows.clone(),
        current: Some(0),
        open,
        keep: true,
        confirm_all: all,
        ..PanelView::default()
    };
    let states = [
        ("list", p(None, false)),
        ("menu", p(Some((1, Mode::Menu)), false)),
        ("rename", p(Some((1, Mode::Rename(Edit::new("Zug nach München")))), false)),
        ("delete", p(Some((1, Mode::Delete)), false)),
        ("delete-all", p(None, true)),
        ("none", PanelView { keep: false, ..PanelView::default() }),
    ];
    for (voice, w, h) in [("white", 600.0, 800.0), ("editorial", 936.0, 800.0)] {
        let mut r = Rig::new(voice, "eink");
        let (pw, docked) = panel::place(w);
        let chat = story();
        let mut cur = ImageSurface::create(Format::Rgb24, (w * S) as i32, (h * S) as i32).unwrap();
        let mut old = Scene::default();
        for (name, view) in &states {
            let main = build_follow(
                &mut r.m,
                &View {
                    chat: &chat,
                    input: "And colour screens",
                    caret: 3,
                    pending: (0, 0),
                    focused: true,
                    menu: !docked,
                    scroll: 0.0,
                    w: if docked { w - pw } else { w },
                    h,
                    compose: &glassine_assistant_app::scene::NO_COMPOSE,
                },
                true,
            )
            .0;
            let (new, _) = panel::add(&mut r.m, main, view, w, h);
            let whole = |d: &Rect| {
                let (x0, y0) = ((d.x * S).floor().max(0.0), (d.y * S).floor().max(0.0));
                let (x1, y1) = ((d.right() * S).ceil().min(w * S), (d.bottom() * S).ceil().min(h * S));
                Rect::new(x0 / S, y0 / S, (x1 - x0) / S, (y1 - y0) / S)
            };
            let d: Vec<Rect> = damage(&old, &new).iter().map(whole).collect();
            r.draw(&cur, &new, &d);
            let mut full = ImageSurface::create(Format::Rgb24, (w * S) as i32, (h * S) as i32).unwrap();
            r.draw(&full, &new, &[new.window]);
            save(&full, &format!("panel-{voice}-{name}.png"));
            assert!(
                pixels(&mut cur).iter().zip(&pixels(&mut full)).all(|(a, b)| a.abs_diff(*b) <= 2),
                "{voice} {name}"
            );
            old = new;
        }
    }
}
