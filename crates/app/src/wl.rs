// SPDX-License-Identifier: GPL-2.0-or-later
//! The window: Wayland (xdg-shell), touch, pointer, keyboard, the on-screen keyboard
//! (`zwp_text_input_v3`), the surface's fractional scale, and the shared-memory buffers.
//! Only the rectangles that changed are drawn, copied and damaged (spec 002 FR-004); the app
//! never asks for a refresh of the whole screen and leaves the pacing to the display.

use crate::audio::{self, AudioError, Player, Recorder};
use crate::chat::{plain_for, Ask, Chat, Phase};
use crate::media::Picked;
use crate::model::{self, Do, ModelState};
use crate::paint::{paint, voice_name, UiMeasure};
use crate::pen::proto::{
    glassine_handwriting_manager_v1::{self as hw_manager, GlassineHandwritingManagerV1},
    glassine_handwriting_v1::{self as hw_pen, GlassineHandwritingV1},
};
use crate::pen::{Pen, Report};
use crate::portal::{self, Pick, Source};
use crate::scene::{build_follow, build_setup, damage, max_scroll, Action, Compose, PenView, Rect, Scene, View};
use crate::service::{Cmd, Msg, Question, Voiced, HEARD_NOTHING};
use crate::settings::Settings;
use glassine_assistant_client::{Canceller, Request};
use glassine_ui::{voice, Voice};
use smithay_client_toolkit::reexports::calloop::{channel, EventLoop, LoopHandle};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_compositor, delegate_keyboard, delegate_output, delegate_pointer, delegate_registry, delegate_seat,
    delegate_shm, delegate_touch, delegate_xdg_shell, delegate_xdg_window,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        touch::TouchHandler,
        Capability, SeatHandler, SeatState,
    },
    shell::{
        xdg::{
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
            XdgShell,
        },
        WaylandSurface,
    },
    shm::{
        slot::{Buffer, SlotPool},
        Shm, ShmHandler,
    },
};
use std::sync::mpsc::Sender;
use wayland_client::{
    delegate_noop,
    globals::{registry_queue_init, GlobalList},
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch},
    Connection, Dispatch, QueueHandle,
};
use wayland_protocols::wp::{
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, wp_fractional_scale_v1,
        wp_fractional_scale_v1::WpFractionalScaleV1,
    },
    text_input::zv3::client::{
        zwp_text_input_manager_v3::ZwpTextInputManagerV3,
        zwp_text_input_v3::{self, ChangeCause, ContentHint, ContentPurpose, ZwpTextInputV3},
    },
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

/// How far a finger moves before a touch is a drag and no tap (window units).
const SLOP: f64 = 10.0;
const DEFAULT_SIZE: (u32, u32) = (600, 800);

#[derive(Clone, Copy, Default)]
struct IRect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl IRect {
    fn union(self, o: IRect) -> IRect {
        if self.w <= 0 || self.h <= 0 {
            return o;
        }
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        IRect { x, y, w: (self.x + self.w).max(o.x + o.w) - x, h: (self.y + self.h).max(o.y + o.h) - y }
    }
}

struct ShmBuf {
    buffer: Buffer,
    /// what the buffer lacks of the canvas (the changes it missed while the other was shown)
    need: IRect,
    fresh: bool,
}

#[derive(Default)]
struct Gesture {
    active: bool,
    id: i32,
    start: (f64, f64),
    last_y: f64,
    in_view: bool,
    dragging: bool,
    /// the touch went down on the microphone button: it is held, not tapped
    mic: bool,
}

/// What the service thread is working on, for the words of a failure and for what the
/// messages mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Job {
    Idle,
    /// a recording is being turned into words
    Transcribe,
    Answer,
    /// the answer of this turn is being read aloud
    Speak(usize),
}

pub struct App {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    compositor: CompositorState,
    window: Window,
    pool: SlotPool,
    qh: QueueHandle<App>,
    loop_handle: LoopHandle<'static, App>,
    exit: bool,
    configured: bool,

    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    touch: Option<wl_touch::WlTouch>,
    touch_pos: (f64, f64),
    ctrl: bool,

    viewport: Option<WpViewport>,
    frac: u32,
    int_scale: i32,
    ti_manager: Option<ZwpTextInputManagerV3>,
    ti: Option<ZwpTextInputV3>,
    ti_in: bool,
    ti_on: bool,
    ti_commit: Option<String>,
    ti_delete: u32,

    voice: Voice,
    measure: UiMeasure,
    canvas: Option<cairo::ImageSurface>,
    bufs: Vec<ShmBuf>,
    scene: Scene,
    size: (f64, f64),
    dirty: bool,
    frame_pending: bool,

    chat: Chat,
    input: String,
    focused: bool,
    scroll: f64,
    follow: bool,
    gesture: Gesture,

    cmd: Sender<Cmd>,
    msg_tx: channel::Sender<Msg>,
    canceller: Option<Canceller>,
    request: Option<Request>,
    stop_pending: bool,
    new_after_stop: bool,

    // the other ways to ask
    settings: Settings,
    job: Job,
    /// images that go with the next question
    images: Vec<Picked>,
    /// the question that failed, with its images, to put back
    last_images: Vec<Picked>,
    /// a plain-words note about a device or a dialog
    notice: Option<String>,
    portal_open: bool,
    recorder: Option<Recorder>,
    player: Option<Player>,
    player_gen: u64,
    /// speech that arrives for a request that was stopped is dropped
    drop_audio: bool,
    /// the turn the speech that is arriving belongs to
    speech_turn: usize,
    // the pen
    hw_manager: Option<GlassineHandwritingManagerV1>,
    hw_text: bool,
    hw: Option<GlassineHandwritingV1>,
    pen_open: bool,
    pen: Pen,
    pad_area: Option<Rect>,
    /// what the service says about the model installation; the offer screen shows while no model is installed
    model: Option<ModelState>,
}

impl App {
    /// The first-start screen (spec 002 Scenario 7) is up instead of the conversation.
    fn setup_active(&self) -> bool {
        self.model.as_ref().is_some_and(|m| m.needs_offer())
    }

    fn scale(&self) -> f64 {
        if self.frac > 0 && self.viewport.is_some() {
            self.frac as f64 / 120.0
        } else {
            self.int_scale.max(1) as f64
        }
    }

    // ---- the pen ----

    /// The pen's writing area is open: the handwriting object takes strokes there. It is made
    /// on the first use and destroyed when the area is closed.
    fn pen_toggle(&mut self) {
        self.notice = None;
        if self.pen_open {
            self.pen_open = false;
            self.pen_discard();
            if let Some(hw) = self.hw.take() {
                hw.destroy();
            }
            self.pad_area = None;
        } else {
            self.pen_open = true;
            if let (Some(m), None) = (&self.hw_manager, &self.hw) {
                let hw = m.get_handwriting(self.window.wl_surface(), &self.qh, ());
                hw.set_text(1);
                self.hw = Some(hw);
            }
            self.pen_context();
        }
        self.redraw();
    }

    /// What is already in the question is the field's text before the writing.
    fn pen_context(&mut self) {
        if let Some(hw) = &self.hw {
            hw.set_context(
                hw_pen::Purpose::Normal,
                0,
                self.input.chars().rev().take(1000).collect::<Vec<_>>().into_iter().rev().collect(),
                String::new(),
                String::new(),
            );
        }
    }

    /// Where the pen writes follows the layout (the area moves when the keyboard comes up).
    fn pen_area(&mut self, pad: Option<Rect>) {
        if pad == self.pad_area {
            return;
        }
        self.pad_area = pad;
        let (Some(hw), Some(r)) = (&self.hw, pad) else { return };
        if let Ok(region) = Region::new(&self.compositor) {
            region.add(r.x as i32, r.y as i32, r.w.ceil() as i32, r.h.ceil() as i32);
            hw.set_area(Some(region.wl_region()));
        }
    }

    fn pen_report(&mut self, r: Report, text: &str) {
        let (Some(hw), Some(serial)) = (&self.hw, self.pen.serial()) else { return };
        match r {
            Report::Picked(rank) => hw.report(serial, hw_pen::Action::Picked, rank, text.to_string()),
            Report::Accepted => hw.report(serial, hw_pen::Action::Accepted, 0, text.to_string()),
            Report::Discarded => hw.report(serial, hw_pen::Action::Discarded, 0, String::new()),
        }
    }

    /// The writing goes into the question as `text`, and the area is empty again.
    fn pen_take(&mut self, r: Report, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        self.pen_report(r, text);
        if !self.input.is_empty() && !self.input.ends_with(char::is_whitespace) {
            self.input.push(' ');
        }
        self.input.push_str(text);
        self.pen.clear();
        if let Some(hw) = &self.hw {
            hw.clear();
        }
        self.pen_context();
        self.focused = true;
        self.ti_sync();
        self.redraw();
    }

    /// "Use": the best reading goes into the question.
    fn pen_use(&mut self) {
        let text = self.pen.text().to_string();
        self.pen_take(Report::Accepted, &text);
    }

    fn pen_pick(&mut self, i: usize) {
        if let Some(t) = self.pen.candidates().get(i).cloned() {
            self.pen_take(if i == 0 { Report::Accepted } else { Report::Picked(i as u32) }, &t);
        }
    }

    /// The writing is thrown away.
    fn pen_discard(&mut self) {
        if !self.pen.is_empty() {
            self.pen_report(Report::Discarded, "");
        }
        self.pen.clear();
        if let Some(hw) = &self.hw {
            hw.clear();
        }
        self.redraw();
    }

    // ---- what the person does ----

    fn redraw(&mut self) {
        self.dirty = true;
        if !self.frame_pending {
            self.draw();
        }
    }

    fn send(&mut self) {
        if self.setup_active() {
            return;
        }
        // the writing waiting to be confirmed goes in with the question
        if self.pen_open && self.pen.has_text() {
            self.pen_use();
        }
        let text = self.input.trim().to_string();
        if self.chat.busy() || (text.is_empty() && self.images.is_empty()) {
            return;
        }
        self.notice = None;
        if self.chat.speaking.is_some() {
            self.silence();
        }
        // the same question again after a failure replaces the failed one
        if self.chat.failed_question() == Some(text.as_str()) {
            self.chat.turns.pop();
        }
        let images = std::mem::take(&mut self.images);
        self.chat.ask_with(&text, images.iter().map(|p| p.thumb.clone()).collect());
        self.last_images = images.clone();
        let _ = self.cmd.send(Cmd::Ask(Question { text, images, aloud: self.settings.aloud }));
        self.job = Job::Answer;
        self.input.clear();
        self.follow = true;
        self.stop_pending = false;
        self.request = None;
        self.drop_audio = false;
        self.ti_sync();
        self.pen_context();
        self.redraw();
    }

    // ---- speaking and listening ----

    /// The microphone button went down: record while it is held.
    fn start_recording(&mut self) {
        self.notice = None;
        if self.chat.busy() || self.recorder.is_some() {
            self.redraw();
            return;
        }
        // speaking over the assistant silences it
        self.silence();
        match Recorder::start() {
            Ok(r) => self.recorder = Some(r),
            Err(e) => self.notice = Some(e.plain(true).to_string()),
        }
        self.redraw();
    }

    /// The button was let go: the recording is the question.
    fn finish_recording(&mut self) {
        let Some(rec) = self.recorder.take() else { return };
        let r = match rec.finish() {
            Ok(r) if r.peak() < 40 => Err(AudioError::Silent),
            Ok(r) if r.samples.len() < r.rate as usize / 4 => {
                self.notice = Some("That was too short. Hold the button while you speak.".into());
                self.redraw();
                return;
            }
            r => r,
        };
        match r {
            Err(e) => self.notice = Some(e.plain(true).to_string()),
            Ok(r) => {
                if self.pen_open && self.pen.has_text() {
                    self.pen_use();
                }
                let prefix = self.input.trim().to_string();
                let images = std::mem::take(&mut self.images);
                self.chat.ask_spoken(&prefix, images.iter().map(|p| p.thumb.clone()).collect());
                self.last_images = images.clone();
                let _ = self.cmd.send(Cmd::Voice(Voiced {
                    rate: r.rate,
                    pcm: r.pcm(),
                    prefix,
                    images,
                    aloud: self.settings.aloud,
                }));
                self.job = Job::Transcribe;
                self.input.clear();
                self.follow = true;
                self.stop_pending = false;
                self.request = None;
                self.drop_audio = false;
                self.ti_sync();
            }
        }
        self.redraw();
    }

    /// Reads the answer of turn `i` aloud.
    fn read_aloud(&mut self, i: usize) {
        let Some(text) = self.chat.readable(i).map(str::to_string) else { return };
        if self.chat.busy() {
            return;
        }
        self.silence();
        self.notice = None;
        self.chat.set_speaking(Some(i));
        self.speech_turn = i;
        self.job = Job::Speak(i);
        self.request = None;
        self.stop_pending = false;
        self.drop_audio = false;
        let _ = self.cmd.send(Cmd::Speak(text));
        self.redraw();
    }

    /// Silences the speech at once: the sound stops and what the service still sends of it
    /// is dropped. The request itself is stopped by [`App::stop`].
    fn silence(&mut self) {
        if let Some(p) = self.player.take() {
            p.stop();
        }
        if self.chat.speaking.is_some() {
            self.chat.set_speaking(None);
            self.drop_audio = matches!(self.job, Job::Speak(_) | Job::Answer);
        }
    }

    /// Speech arrived: it plays as it comes.
    fn audio(&mut self, rate: u32, channels: u32, pcm: &[u8]) {
        if self.drop_audio {
            return;
        }
        if self.player.is_none() {
            self.player_gen += 1;
            let (gen, tx) = (self.player_gen, self.msg_tx.clone());
            let tx2 = tx.clone();
            match Player::start(rate.max(8000), move |r| {
                let _ = match r {
                    Ok(()) => tx.send(Msg::Spoken(gen)),
                    Err(e) => tx.send(Msg::SoundFailed(e.plain(false).to_string())),
                };
            }) {
                Ok(p) => self.player = Some(p),
                Err(e) => {
                    let _ = tx2;
                    self.drop_audio = true;
                    self.notice = Some(e.plain(false).to_string());
                    return;
                }
            }
            let turn = match self.job {
                Job::Speak(i) => i,
                _ => self.chat.turns.len().saturating_sub(1),
            };
            self.speech_turn = turn;
            self.chat.set_speaking(Some(turn));
            // the text of the answer goes on while it is spoken (the engine writes and speaks in
            // one go): it is complete at its `end`, not when the first speech arrives
        }
        if let Some(p) = &self.player {
            let samples = audio::to_player_samples(pcm, rate, channels, p.rate());
            p.push(&samples);
        }
    }

    /// Stops what is going on: a recording, the speech, the answer or transcription.
    fn stop(&mut self) {
        if let Some(r) = self.recorder.take() {
            r.cancel();
        }
        self.silence();
        match (&mut self.canceller, &self.request) {
            (Some(c), Some(r)) => {
                let _ = c.stop(r);
            }
            // the request has not been announced yet: stop it when it is
            _ if self.job != Job::Idle => self.stop_pending = true,
            _ => {}
        }
        self.redraw();
    }

    fn new_conversation(&mut self) {
        if self.chat.busy() || self.job != Job::Idle {
            self.stop();
            self.new_after_stop = true;
            return;
        }
        self.silence();
        self.chat.clear();
        let _ = self.cmd.send(Cmd::New);
        self.scroll = 0.0;
        self.follow = true;
        self.redraw();
    }

    fn type_text(&mut self, s: &str) {
        for part in s.split_inclusive(['\n', '\r']) {
            let end = part.ends_with(['\n', '\r']);
            self.input.push_str(part.trim_end_matches(['\n', '\r']));
            if end {
                self.send();
            }
        }
        self.focused = true;
        self.pen_context();
        self.ti_sync();
        self.redraw();
    }

    fn backspace(&mut self) {
        self.input.pop();
        self.pen_context();
        self.ti_sync();
        self.redraw();
    }

    fn focus(&mut self, on: bool) {
        if self.focused != on {
            self.focused = on;
            self.ti_sync();
            self.redraw();
        }
    }

    /// The system's file or screenshot dialog.
    fn pick_image(&mut self, source: Source) {
        if self.portal_open {
            return;
        }
        self.notice = None;
        self.portal_open = true;
        let tx = self.msg_tx.clone();
        portal::pick(source, move |p| {
            let _ = tx.send(Msg::Picked(p));
        });
        self.redraw();
    }

    fn tap(&mut self, x: f64, y: f64) {
        let hit = self.scene.hits.iter().find(|(r, _)| r.contains(x, y)).map(|(_, a)| *a);
        if hit.is_some() && hit != Some(Action::Field) {
            self.notice = None;
        }
        match hit {
            Some(Action::New) => self.new_conversation(),
            Some(Action::SendStop) => {
                if self.chat.busy() || self.chat.speaking.is_some() || self.job != Job::Idle {
                    self.stop()
                } else {
                    self.send()
                }
            }
            Some(Action::Field) => self.focus(true),
            Some(Action::Pen) => self.pen_toggle(),
            Some(Action::Mic) => {} // acts on the touch going down
            Some(Action::Image) => self.pick_image(Source::File),
            Some(Action::Screenshot) => self.pick_image(Source::Screenshot),
            Some(Action::Aloud) => {
                self.settings.aloud = !self.settings.aloud;
                self.settings.save();
                self.redraw();
            }
            Some(Action::PenUse) => self.pen_use(),
            Some(Action::PenClear) => self.pen_discard(),
            Some(Action::Candidate(i)) => self.pen_pick(i),
            Some(Action::ReadAloud(i)) => self.read_aloud(i),
            Some(Action::StopReading) => self.stop(),
            Some(Action::ModelDownload) => {
                // the tap is the person's statement that they have seen the licence
                if let Some(o) = self.model.as_ref().and_then(|m| m.offer.as_ref()) {
                    let tx = self.msg_tx.clone();
                    model::act(Do::Install { license_url: o.license_url.clone() }, move |m| {
                        let _ = tx.send(m);
                    });
                }
            }
            Some(Action::ModelStop) => {
                let tx = self.msg_tx.clone();
                model::act(Do::Cancel, move |m| {
                    let _ = tx.send(m);
                });
            }
            Some(Action::ModelLicense) => {
                if let Some(o) = self.model.as_ref().and_then(|m| m.offer.as_ref()) {
                    let tx = self.msg_tx.clone();
                    portal::open_url(&o.license_url, move |ok| {
                        let _ = tx.send(Msg::LicenseOpened(ok));
                    });
                }
            }
            Some(Action::RemoveImage(i)) => {
                if i < self.images.len() {
                    self.images.remove(i);
                }
                self.redraw();
            }
            None => self.focus(false),
        }
    }

    fn scroll_by(&mut self, dy: f64) {
        let max = max_scroll(self.scene.content_h, self.scene.viewport.h);
        self.scroll = (self.scroll + dy).clamp(0.0, max);
        self.follow = self.scroll >= max - 1.0;
        self.redraw();
    }

    /// What kind of request failed, for the words.
    fn ask_kind(&self) -> Ask {
        match self.job {
            Job::Transcribe => Ask::Voice,
            Job::Speak(_) => Ask::Speak,
            _ if !self.last_images.is_empty() => Ask::Image,
            _ => Ask::Text,
        }
    }

    pub fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::Connected(c) => self.canceller = Some(c),
            Msg::Started(r) => {
                self.request = Some(r);
                if self.stop_pending {
                    self.stop_pending = false;
                    self.stop();
                }
            }
            Msg::Loading => self.chat.set_phase(Phase::Loading),
            Msg::Running => {
                if self.job != Job::Transcribe {
                    self.chat.set_phase(Phase::Running)
                }
            }
            Msg::Text(t) => self.chat.push_text(&t),
            Msg::Transcript(t) => {
                self.chat.transcribed(&t);
                self.job = Job::Answer;
                self.request = None;
            }
            Msg::Audio { rate, channels, pcm } => self.audio(rate, channels, &pcm),
            Msg::End(reason) => {
                match self.job {
                    Job::Speak(_) => {}
                    _ if self.chat.busy() => self.chat.finish(&reason),
                    _ => {}
                }
                // no more speech follows: the player ends when it has played what it has
                match &self.player {
                    Some(p) => p.finish(),
                    None => self.chat.set_speaking(None),
                }
                self.over();
            }
            Msg::Failed { code, permission } => {
                let words = if code.as_deref() == Some(HEARD_NOTHING) {
                    "No words could be made out. Hold the button, speak, and let go to send."
                } else {
                    plain_for(self.ask_kind(), code.as_deref(), permission.as_deref())
                };
                match self.job {
                    Job::Speak(_) => {
                        self.notice = Some(words.to_string());
                        if let Some(p) = self.player.take() {
                            p.stop();
                        }
                        self.chat.set_speaking(None);
                    }
                    _ => {
                        if self.chat.busy() || self.chat.transcribing() {
                            self.chat.fail(words);
                        } else {
                            // the answer was complete and its speech failed
                            self.notice = Some(words.to_string());
                        }
                        // the question stays: one tap on Send asks again
                        if self.input.trim().is_empty() {
                            if let Some(q) = self.chat.failed_question() {
                                self.input = q.to_string();
                                self.images = self.last_images.clone();
                            }
                        }
                        match &self.player {
                            Some(p) => p.finish(),
                            None => self.chat.set_speaking(None),
                        }
                    }
                }
                self.over();
            }
            Msg::Spoken(gen) => {
                if gen == self.player_gen {
                    self.player = None;
                    self.chat.set_speaking(None);
                }
            }
            Msg::SoundFailed(words) => {
                self.player = None;
                self.chat.set_speaking(None);
                self.notice = Some(words);
            }
            Msg::Model(st) => {
                if st.ready() || st.working() {
                    self.notice = None;
                }
                self.model = Some(st);
            }
            Msg::ModelFailed(words) => self.notice = Some(words.to_string()),
            Msg::LicenseOpened(ok) => {
                self.notice = (!ok).then(|| match self.model.as_ref().and_then(|m| m.offer.as_ref()) {
                    Some(o) => format!("The licence could not be opened here. Its text is at {}", o.license_url),
                    None => "The licence could not be opened here.".to_string(),
                });
            }
            Msg::Picked(p) => {
                self.portal_open = false;
                match p {
                    Pick::Image(img) => self.images.push(img),
                    Pick::Cancelled => {}
                    Pick::Failed(words) => self.notice = Some(words.to_string()),
                }
            }
        }
        self.redraw();
    }

    fn over(&mut self) {
        self.request = None;
        self.stop_pending = false;
        self.job = Job::Idle;
        if std::mem::take(&mut self.new_after_stop) {
            self.silence();
            self.chat.clear();
            let _ = self.cmd.send(Cmd::New);
            self.scroll = 0.0;
        }
        self.ti_sync();
    }

    // ---- the on-screen keyboard ----

    fn ti_sync(&mut self) {
        let Some(ti) = &self.ti else { return };
        if !self.ti_in {
            return;
        }
        if !self.focused {
            if self.ti_on {
                ti.disable();
                ti.commit();
                self.ti_on = false;
            }
            return;
        }
        if !self.ti_on {
            ti.enable();
            self.ti_on = true;
        }
        let n = self.input.len() as i32;
        ti.set_surrounding_text(self.input.clone(), n, n);
        ti.set_text_change_cause(ChangeCause::Other);
        ti.set_content_type(ContentHint::None, ContentPurpose::Normal);
        if let Some((r, _)) = self.scene.hits.iter().find(|(_, a)| *a == Action::Field) {
            ti.set_cursor_rectangle(r.x as i32, r.y as i32, r.w as i32, r.h as i32);
        }
        ti.commit();
    }

    // ---- drawing ----

    fn draw(&mut self) {
        if !self.configured {
            return;
        }
        self.dirty = false;
        let s = self.scale();
        let (w, h) = self.size;
        let (bw, bh) = ((w * s).round() as i32, (h * s).round() as i32);
        let compose = self.compose();
        let view = View {
            chat: &self.chat,
            input: &self.input,
            focused: self.focused,
            scroll: self.scroll,
            w,
            h,
            compose: &compose,
        };
        let setup = self.model.clone().filter(|m| m.needs_offer());
        let (scene, scroll) = match &setup {
            Some(st) => (build_setup(&mut self.measure, st, self.notice.as_deref(), w, h), 0.0),
            None => build_follow(&mut self.measure, &view, self.follow),
        };
        self.scroll = scroll;
        self.pen_area(scene.pad);

        let resized = self.canvas.as_ref().map(|c| (c.width(), c.height())) != Some((bw, bh));
        let dmg = if resized { vec![scene.window] } else { damage(&self.scene, &scene) };
        if dmg.is_empty() {
            self.scene = scene;
            return; // nothing on the screen changed: nothing is committed
        }
        if resized {
            self.bufs.clear();
            self.canvas = cairo::ImageSurface::create(cairo::Format::Rgb24, bw, bh).ok();
        }
        // device pixels of every rectangle: all the pixels it touches
        let dev: Vec<IRect> = dmg
            .iter()
            .filter_map(|r| {
                let (x0, y0) = (((r.x * s).floor() as i32).max(0), ((r.y * s).floor() as i32).max(0));
                let (x1, y1) = (((r.right() * s).ceil() as i32).min(bw), ((r.bottom() * s).ceil() as i32).min(bh));
                (x1 > x0 && y1 > y0).then_some(IRect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 })
            })
            .collect();
        let Some(bi) = self.free_buffer(bw, bh) else {
            return; // both buffers are on screen: the next frame draws (self.scene is the old one)
        };
        let Some(canvas) = self.canvas.as_mut() else { return };
        {
            let Ok(cr) = cairo::Context::new(&*canvas) else { return };
            cr.scale(s, s);
            let dw: Vec<Rect> =
                dev.iter().map(|r| Rect::new(r.x as f64 / s, r.y as f64 / s, r.w as f64 / s, r.h as f64 / s)).collect();
            paint(&cr, self.voice, &scene, &dw);
        }
        canvas.flush();
        let bound = dev.iter().fold(IRect::default(), |a, b| a.union(*b));
        for (i, b) in self.bufs.iter_mut().enumerate() {
            b.need = b.need.union(bound);
            if i == bi && b.fresh {
                b.need = IRect { x: 0, y: 0, w: bw, h: bh };
            }
        }
        let stride = bw as usize * 4;
        {
            let Ok(data) = canvas.data() else { return };
            let b = &mut self.bufs[bi];
            if let Some(px) = b.buffer.canvas(&mut self.pool) {
                for y in b.need.y..b.need.y + b.need.h {
                    let o = y as usize * stride + b.need.x as usize * 4;
                    let n = b.need.w as usize * 4;
                    px[o..o + n].copy_from_slice(&data[o..o + n]);
                }
            }
        }
        let b = &mut self.bufs[bi];
        b.need = IRect::default();
        let surface = self.window.wl_surface().clone();
        if let Some(vp) = &self.viewport {
            surface.set_buffer_scale(1);
            vp.set_destination(w.round() as i32, h.round() as i32);
        } else {
            surface.set_buffer_scale(s as i32);
        }
        if b.fresh {
            surface.damage_buffer(0, 0, bw, bh);
            b.fresh = false;
        } else {
            for r in &dev {
                surface.damage_buffer(r.x, r.y, r.w, r.h);
            }
        }
        let _ = b.buffer.attach_to(&surface);
        surface.frame(&self.qh, surface.clone());
        self.frame_pending = true;
        self.window.commit();
        self.scene = scene;
    }

    /// What goes into the next question besides its words, and the state of its controls.
    fn compose(&self) -> Compose {
        Compose {
            images: self.images.iter().map(|p| p.thumb.clone()).collect(),
            pen: self.pen_open.then(|| PenView {
                ink: self.pen.ink(),
                text: self.pen.text().to_string(),
                candidates: self.pen.candidates().to_vec(),
                available: self.hw.is_some() && self.hw_text,
            }),
            listening: self.recorder.is_some(),
            notice: self.notice.clone(),
            aloud: self.settings.aloud,
        }
    }

    /// A buffer the compositor is not holding.
    fn free_buffer(&mut self, bw: i32, bh: i32) -> Option<usize> {
        for i in 0..self.bufs.len() {
            if self.bufs[i].buffer.canvas(&mut self.pool).is_some() {
                return Some(i);
            }
        }
        if self.bufs.len() < 2 {
            let (buffer, _) = self.pool.create_buffer(bw, bh, bw * 4, wl_shm::Format::Xrgb8888).ok()?;
            self.bufs.push(ShmBuf { buffer, need: IRect::default(), fresh: true });
            return Some(self.bufs.len() - 1);
        }
        None
    }
}

// ---- Wayland handlers ----

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, f: i32) {
        if f != self.int_scale {
            self.int_scale = f;
            self.canvas = None;
            self.redraw();
        }
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
        if self.dirty {
            self.draw();
        }
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.exit = true;
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window, c: WindowConfigure, _: u32) {
        let w = c.new_size.0.map(|v| v.get()).unwrap_or(DEFAULT_SIZE.0);
        let h = c.new_size.1.map(|v| v.get()).unwrap_or(DEFAULT_SIZE.1);
        self.size = (w as f64, h as f64);
        self.configured = true;
        self.redraw();
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if self.ti.is_none() {
            if let Some(m) = &self.ti_manager {
                self.ti = Some(m.get_text_input(&seat, qh, ()));
            }
        }
    }
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        match cap {
            Capability::Keyboard if self.keyboard.is_none() => {
                self.keyboard = self
                    .seat_state
                    .get_keyboard_with_repeat(
                        qh,
                        &seat,
                        None,
                        self.loop_handle.clone(),
                        Box::new(|app: &mut App, _, e: KeyEvent| app.key(e)),
                    )
                    .ok();
            }
            Capability::Pointer if self.pointer.is_none() => self.pointer = self.seat_state.get_pointer(qh, &seat).ok(),
            Capability::Touch if self.touch.is_none() => self.touch = self.seat_state.get_touch(qh, &seat).ok(),
            _ => {}
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        match cap {
            Capability::Keyboard => drop(self.keyboard.take().map(|k| k.release())),
            Capability::Pointer => drop(self.pointer.take().map(|p| p.release())),
            Capability::Touch => drop(self.touch.take().map(|t| t.release())),
            _ => {}
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl App {
    fn key(&mut self, e: KeyEvent) {
        match e.keysym {
            Keysym::Return | Keysym::KP_Enter => self.send(),
            Keysym::BackSpace => self.backspace(),
            Keysym::Escape => self.focus(false),
            _ => {
                if self.ctrl {
                    return;
                }
                if let Some(s) = e.utf8.filter(|s| !s.chars().any(char::is_control)) {
                    self.type_text(&s);
                }
            }
        }
    }
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        self.key(e);
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        self.key(e);
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {
    }
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        m: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.ctrl = m.ctrl;
    }
}

impl App {
    fn down(&mut self, id: i32, x: f64, y: f64) {
        let mic = self.scene.hits.iter().find(|(r, _)| r.contains(x, y)).map(|(_, a)| *a) == Some(Action::Mic);
        self.gesture = Gesture {
            active: true,
            id,
            start: (x, y),
            last_y: y,
            in_view: self.scene.viewport.contains(x, y),
            dragging: false,
            mic,
        };
        if mic {
            self.start_recording();
        }
    }
    fn moved(&mut self, id: i32, y: f64) {
        let g = &mut self.gesture;
        if !g.active || g.id != id || !g.in_view {
            return;
        }
        if !g.dragging && (y - g.start.1).abs() > SLOP {
            g.dragging = true;
        }
        if g.dragging {
            let dy = g.last_y - y;
            g.last_y = y;
            self.scroll_by(dy);
        }
    }
    fn up(&mut self, id: i32, x: f64, y: f64) {
        let g = std::mem::take(&mut self.gesture);
        if g.active && g.id == id && g.mic {
            self.finish_recording();
        } else if g.active && g.id == id && !g.dragging {
            self.tap(x, y);
        }
    }
}

impl TouchHandler for App {
    fn down(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: u32,
        _: wl_surface::WlSurface,
        id: i32,
        p: (f64, f64),
    ) {
        if !self.gesture.active {
            self.down(id, p.0, p.1);
            self.touch_pos = p;
        }
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        let p = self.touch_pos;
        self.up(id, p.0, p.1);
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, p: (f64, f64)) {
        self.touch_pos = p;
        self.moved(id, p.1);
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        if std::mem::take(&mut self.gesture).mic {
            if let Some(r) = self.recorder.take() {
                r.cancel();
            }
            self.redraw();
        }
    }
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for e in events {
            if &e.surface != self.window.wl_surface() {
                continue;
            }
            let (x, y) = e.position;
            match e.kind {
                PointerEventKind::Press { button: 0x110, .. } => self.down(-1, x, y),
                PointerEventKind::Motion { .. } => self.moved(-1, y),
                PointerEventKind::Release { button: 0x110, .. } => self.up(-1, x, y),
                PointerEventKind::Axis { vertical, .. } if vertical.absolute != 0.0 => {
                    self.scroll_by(vertical.absolute)
                }
                _ => {}
            }
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<WpFractionalScaleV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &WpFractionalScaleV1,
        e: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = e {
            if scale != app.frac {
                app.frac = scale;
                app.canvas = None;
                app.redraw();
            }
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for App {
    fn event(
        app: &mut Self,
        _: &ZwpTextInputV3,
        e: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_text_input_v3::Event::*;
        match e {
            Enter { .. } => {
                app.ti_in = true;
                app.ti_on = false;
                app.ti_sync();
            }
            Leave { .. } => {
                app.ti_in = false;
                app.ti_on = false;
            }
            CommitString { text } => app.ti_commit = text,
            DeleteSurroundingText { before_length, .. } => app.ti_delete = before_length,
            Done { .. } => {
                let del = std::mem::take(&mut app.ti_delete) as usize;
                if del > 0 {
                    let keep = app.input.len().saturating_sub(del);
                    let keep = (0..=keep).rev().find(|i| app.input.is_char_boundary(*i)).unwrap_or(0);
                    app.input.truncate(keep);
                }
                match app.ti_commit.take() {
                    Some(t) => app.type_text(&t),
                    None if del > 0 => {
                        app.ti_sync();
                        app.redraw();
                    }
                    None => {}
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<GlassineHandwritingManagerV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &GlassineHandwritingManagerV1,
        e: hw_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let hw_manager::Event::Capabilities { capabilities } = e {
            let caps = capabilities.into_result().map(|c| c.bits()).unwrap_or(0);
            app.hw_text = caps & 4u32 != 0;
            app.redraw();
        }
    }
}

impl Dispatch<GlassineHandwritingV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &GlassineHandwritingV1,
        e: hw_pen::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if app.pen.event(e) {
            app.redraw();
        }
    }
}

delegate_noop!(App: WpFractionalScaleManagerV1);
delegate_noop!(App: WpViewporter);
delegate_noop!(App: WpViewport);
delegate_noop!(App: ZwpTextInputManagerV3);

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_keyboard!(App);
delegate_pointer!(App);
delegate_touch!(App);
delegate_xdg_shell!(App);
delegate_xdg_window!(App);
delegate_registry!(App);

fn bind<I, D>(globals: &GlobalList, qh: &QueueHandle<D>) -> Option<I>
where
    I: wayland_client::Proxy + 'static,
    D: Dispatch<I, ()> + 'static,
{
    globals.bind::<I, D, ()>(qh, 1..=1, ()).ok()
}

pub fn run(cmd: Sender<Cmd>, rx: channel::Channel<Msg>, msg_tx: channel::Sender<Msg>) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland display: {e}"))?;
    let (globals, queue) = registry_queue_init(&conn).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let mut event_loop: EventLoop<App> = EventLoop::try_new().map_err(|e| e.to_string())?;
    let handle = event_loop.handle();
    WaylandSource::new(conn.clone(), queue).insert(handle.clone()).map_err(|e| e.to_string())?;
    handle
        .insert_source(rx, |ev, _, app: &mut App| {
            if let channel::Event::Msg(m) = ev {
                app.on_msg(m)
            }
        })
        .map_err(|e| e.to_string())?;

    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| format!("no wl_compositor: {e}"))?;
    let xdg = XdgShell::bind(&globals, &qh).map_err(|e| format!("no xdg-shell: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("no wl_shm: {e}"))?;
    let surface = compositor.create_surface(&qh);
    let viewporter: Option<WpViewporter> = bind(&globals, &qh);
    let viewport = viewporter.map(|v| v.get_viewport(&surface, &qh, ()));
    if viewport.is_some() {
        if let Some(m) = bind::<WpFractionalScaleManagerV1, App>(&globals, &qh) {
            m.get_fractional_scale(&surface, &qh, ());
        }
    }
    let window = xdg.create_window(surface, WindowDecorations::RequestServer, &qh);
    window.set_title("Assistant");
    window.set_app_id("glassine-assistant");
    window.set_min_size(Some((240, 320)));
    window.commit();

    glassine_ui::init();
    let v = voice(&voice_name());
    let mcr = cairo::Context::new(&cairo::ImageSurface::create(cairo::Format::Rgb24, 1, 1).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let pool = SlotPool::new(1 << 20, &shm).map_err(|e| e.to_string())?;
    let mut app = App {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        shm,
        compositor,
        window,
        pool,
        qh: qh.clone(),
        loop_handle: event_loop.handle(),
        exit: false,
        configured: false,
        keyboard: None,
        pointer: None,
        touch: None,
        touch_pos: (0.0, 0.0),
        ctrl: false,
        viewport,
        frac: 0,
        int_scale: 1,
        ti_manager: bind(&globals, &qh),
        ti: None,
        ti_in: false,
        ti_on: false,
        ti_commit: None,
        ti_delete: 0,
        voice: v,
        measure: UiMeasure::new(mcr, v),
        canvas: None,
        bufs: Vec::new(),
        scene: Scene::default(),
        size: (DEFAULT_SIZE.0 as f64, DEFAULT_SIZE.1 as f64),
        dirty: false,
        frame_pending: false,
        chat: Chat::default(),
        input: String::new(),
        focused: false,
        scroll: 0.0,
        follow: true,
        gesture: Gesture::default(),
        cmd,
        msg_tx,
        canceller: None,
        request: None,
        stop_pending: false,
        new_after_stop: false,
        settings: Settings::load(),
        job: Job::Idle,
        images: Vec::new(),
        last_images: Vec::new(),
        notice: None,
        portal_open: false,
        recorder: None,
        player: None,
        player_gen: 0,
        drop_audio: false,
        speech_turn: 0,
        hw_manager: bind(&globals, &qh),
        hw_text: false,
        hw: None,
        pen_open: false,
        pen: Pen::default(),
        pad_area: None,
        model: None,
    };
    // no model yet? the service says, and the window offers it (a service without installation
    // says nothing and the conversation shows as before)
    let tx = app.msg_tx.clone();
    model::watch(move |m| {
        let _ = tx.send(m);
    });
    while !app.exit {
        event_loop.dispatch(None, &mut app).map_err(|e| e.to_string())?;
    }
    Ok(())
}
