// SPDX-License-Identifier: GPL-2.0-or-later
//! The app in German (spec 002 FR-009): every screen's words fit, and they are the catalogue's.
//! A program of its own: the language is the whole process's. PNGs as in render.rs.

use cairo::{Context, Format, ImageSurface};
use glassine_assistant_app::chat::{plain, Chat};
use glassine_assistant_app::edit::Edit;
use glassine_assistant_app::model::ModelState;
use glassine_assistant_app::paint::{paint, UiMeasure};
use glassine_assistant_app::panel::{self, Mode, PanelView, Row};
use glassine_assistant_app::scene::{
    build_follow, build_setup, Action, Compose, FontKind, Measure, PenView, Rect, Scene, Shape, View,
};
use glassine_assistant_app::text;
use glassine_assistant_app::tools::{Call, CallState, ToolsView};
use glassine_ui::voice_in;
use std::path::{Path, PathBuf};

fn catalogue() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("locale");
    let tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/i18n");
    let done = std::process::Command::new("python3").arg(tool).arg("compile").arg(&dir).status().unwrap();
    assert!(done.success());
    std::env::set_var("GLASSINE_LOCALEDIR", &dir);
    text::set("de_DE.UTF-8");
    assert_eq!(text::language(), "de");
}

fn screens(m: &mut UiMeasure, w: f64, h: f64) -> Vec<(&'static str, Scene)> {
    let mut v = Vec::new();
    let mut chat = Chat::default();
    chat.ask("Was steht morgen an?");
    chat.push_text("Morgen um 9:30 Uhr ist der Zahnarzt. ");
    chat.finish("stopped");
    let mut asks = chat.clone();
    asks.ask("Trag den Zahnarzt ein");
    asks.tool(Call {
        id: "t".into(),
        name: "Kalender".into(),
        text: "„Zahnarzt“ am Mo, 28. Dez. 2026, 09:30–10:30 eintragen?".into(),
        state: CallState::Ask,
    });
    let mut failed = chat.clone();
    failed.ask("Und dann?");
    failed.fail(plain(Some("not-enough-memory"), None));
    let row = |n: &str, d: &str, on| (n.to_string(), d.to_string(), on);
    let tools = |open| {
        let rows = vec![
            row("Einstellungen", "Bildschirmlicht, Textgröße, WLAN und wie es dem Gerät geht", true),
            row("Kalender", "Zeigt deine Termine und trägt neue ein", false),
        ];
        Compose { tools: Some(ToolsView { rows, open }), ..Compose::default() }
    };
    let pen = Compose { pen: Some(PenView { available: true, ..PenView::default() }), ..tools(false) };
    let nopen = Compose { pen: Some(PenView::default()), aloud: true, ..tools(false) };
    let none = Chat::default();
    for (name, chat, c) in [
        ("empty", &none, tools(false)),
        ("answer", &chat, tools(false)),
        ("tools", &chat, tools(true)),
        ("ask", &asks, tools(false)),
        ("error", &failed, tools(false)),
        ("pen", &none, pen),
        ("no-pen", &none, nopen),
        ("listening", &chat, Compose { listening: true, ..tools(false) }),
    ] {
        let view = View {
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
        v.push((name, build_follow(m, &view, true).0));
    }
    let rows: Vec<Row> =
        (0..30).map(|i| Row { title: format!("Gespräch {i}"), when: "12. Sept. 2025".into() }).collect();
    let title = Edit::new("Gespräch");
    for (name, rows, open, confirm_all, keep) in [
        ("panel", &rows[..], Some((1, Mode::Menu)), false, true),
        ("panel-delete", &rows[..3], Some((1, Mode::Delete)), false, false),
        ("panel-rename", &rows[..3], Some((0, Mode::Rename(title))), false, true),
        ("panel-all", &rows[..3], None, true, true),
        ("panel-empty", &rows[..0], None, false, false),
    ] {
        let p = PanelView { rows: rows.to_vec(), current: Some(0), first: 0, open, keep, confirm_all };
        let (pw, docked) = panel::place(w);
        let main = if docked { w - pw } else { w };
        let view = View {
            chat: &chat,
            input: "",
            caret: 0,
            pending: (0, 0),
            focused: false,
            menu: !docked,
            scroll: 0.0,
            w: main,
            h,
            compose: &glassine_assistant_app::scene::NO_COMPOSE,
        };
        let under = build_follow(m, &view, true).0;
        v.push((name, panel::add(m, under, &p, w, h).0));
    }
    let all: serde_json::Value =
        serde_json::from_str(include_str!("../../../data/models.json")).expect("the catalog is JSON");
    let e = &all["models"][0];
    for (name, state, error) in [
        ("model", "none", None),
        ("model-loading", "downloading", None),
        ("model-failed", "failed", Some("no-connection")),
    ] {
        let st = ModelState::parse(&serde_json::json!({
            "state": state, "installed": null, "error": error.map(|c| serde_json::json!({"code": c, "message": "x"})),
            "offer": {"id": "m", "name": e["name"], "download_bytes": 1_369_000_000u64, "disk_bytes": 1_369_000_000u64,
                "source": e["source"], "license": {"name": e["license"]["name"], "url": e["license"]["url"],
                    "summary": e["license"]["summary[de]"]}},
            "progress": {"done_bytes": 431_000_000u64, "total_bytes": 1_369_000_000u64}
        }));
        v.push((name, build_setup(m, &st, None, w, h)));
    }
    v
}

fn overlaps(m: &mut UiMeasure, s: &Scene) -> Option<String> {
    // the buttons under a sheet or panel are covered on purpose: only words against the window
    s.items.iter().find_map(|i| match &i.shape {
        Shape::Text { x, text, font, centre, .. } => {
            let w = m.width(*font, text);
            let left = if *centre { x - w / 2.0 } else { *x };
            (left < 0.0 || left + w > s.window.w).then(|| format!("{text}: {left:.0} to {:.0}", left + w))
        }
        _ => None,
    })
}

#[test]
fn every_screen_fits_in_german() {
    catalogue();
    glassine_ui::init();
    let out = std::env::var("GLASSINE_ASSISTANT_PNG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| Path::new(env!("CARGO_TARGET_TMPDIR")).join("png"));
    std::fs::create_dir_all(&out).unwrap();
    for (voice, w, h) in [("white", 600.0, 800.0), ("editorial", 468.0, 624.0), ("white", 936.0, 1200.0)] {
        let v = voice_in(voice, "eink");
        let cr = Context::new(ImageSurface::create(Format::Rgb24, 1, 1).unwrap()).unwrap();
        let mut m = UiMeasure::new(cr, v);
        for (name, s) in screens(&mut m, w, h) {
            let surface = ImageSurface::create(Format::Rgb24, w as i32, h as i32).unwrap();
            paint(&Context::new(&surface).unwrap(), v, &s, &[s.window]);
            surface.write_to_png(&mut std::fs::File::create(out.join(format!("de-{w}-{name}.png"))).unwrap()).unwrap();
            assert_eq!(overlaps(&mut m, &s), None, "{name} at {w}");
            // a button's words stand inside it
            for i in &s.items {
                if let Shape::Text { x, y, text, font: FontKind::Button, centre: true, .. } = &i.shape {
                    let tw = m.width(FontKind::Button, text);
                    if let Some((r, _)) = s.hits.iter().find(|(r, _)| r.h < 80.0 && r.contains(*x, y + 4.0)) {
                        assert!(tw + 6.0 <= r.w, "{name} at {w}: {text} is {tw:.0} wide in {:.0}", r.w);
                    }
                }
            }
            // the bar's buttons stand beside each other (a panel lies over them)
            if name.starts_with("panel") {
                continue;
            }
            let bar: Vec<Rect> = s
                .hits
                .iter()
                .filter(|(r, a)| r.y < 40.0 && r.h < 80.0 && *a != Action::PanelBlank && r.w < w)
                .map(|(r, _)| *r)
                .collect();
            for (i, a) in bar.iter().enumerate() {
                assert!(a.x >= 0.0 && bar[i + 1..].iter().all(|b| !a.intersects(b)), "{name} at {w}: the bar");
            }
        }
    }
}
