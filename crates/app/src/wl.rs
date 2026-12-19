// SPDX-License-Identifier: GPL-2.0-or-later
//! The window: Wayland (xdg-shell), touch, pointer, keyboard, the on-screen keyboard
//! (`zwp_text_input_v3`), the surface's fractional scale, and the shared-memory buffers.
//! Only the rectangles that changed are drawn, copied and damaged (spec 002 FR-004); the app
//! never asks for a refresh of the whole screen and leaves the pacing to the display.

use crate::chat::{plain, Chat, Phase};
use crate::paint::{paint, voice_name, UiMeasure};
use crate::scene::{build_follow, damage, max_scroll, Action, Rect, Scene, View};
use crate::service::{Cmd, Msg};
use glassine_assistant_client::{Canceller, Request};
use glassine_ui::{voice, Voice};
use smithay_client_toolkit::reexports::calloop::{channel, EventLoop, LoopHandle};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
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
}

pub struct App {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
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
    canceller: Option<Canceller>,
    request: Option<Request>,
    stop_pending: bool,
    new_after_stop: bool,
}

impl App {
    fn scale(&self) -> f64 {
        if self.frac > 0 && self.viewport.is_some() {
            self.frac as f64 / 120.0
        } else {
            self.int_scale.max(1) as f64
        }
    }

    // ---- what the person does ----

    fn redraw(&mut self) {
        self.dirty = true;
        if !self.frame_pending {
            self.draw();
        }
    }

    fn send(&mut self) {
        let text = self.input.trim().to_string();
        if self.chat.busy() || text.is_empty() {
            return;
        }
        // the same question again after a failure replaces the failed one
        if self.chat.failed_question() == Some(text.as_str()) {
            self.chat.turns.pop();
        }
        self.chat.ask(&text);
        let _ = self.cmd.send(Cmd::Ask(text));
        self.input.clear();
        self.follow = true;
        self.stop_pending = false;
        self.request = None;
        self.ti_sync();
        self.redraw();
    }

    fn stop(&mut self) {
        match (&mut self.canceller, &self.request) {
            (Some(c), Some(r)) => {
                let _ = c.stop(r);
            }
            // the request has not been announced yet: stop it when it is
            _ => self.stop_pending = true,
        }
    }

    fn new_conversation(&mut self) {
        if self.chat.busy() {
            self.stop();
            self.new_after_stop = true;
            return;
        }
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
        self.ti_sync();
        self.redraw();
    }

    fn backspace(&mut self) {
        self.input.pop();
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

    fn tap(&mut self, x: f64, y: f64) {
        let hit = self.scene.hits.iter().find(|(r, _)| r.contains(x, y)).map(|(_, a)| *a);
        match hit {
            Some(Action::New) => self.new_conversation(),
            Some(Action::SendStop) => {
                if self.chat.busy() {
                    self.stop()
                } else {
                    self.send()
                }
            }
            Some(Action::Field) => self.focus(true),
            None => self.focus(false),
        }
    }

    fn scroll_by(&mut self, dy: f64) {
        let max = max_scroll(self.scene.content_h, self.scene.viewport.h);
        self.scroll = (self.scroll + dy).clamp(0.0, max);
        self.follow = self.scroll >= max - 1.0;
        self.redraw();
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
            Msg::Running => self.chat.set_phase(Phase::Running),
            Msg::Text(t) => self.chat.push_text(&t),
            Msg::End(reason) => {
                self.chat.finish(&reason);
                self.over();
            }
            Msg::Failed { code, permission } => {
                self.chat.fail(plain(code.as_deref(), permission.as_deref()));
                // the question stays: one tap on Send asks again
                if self.input.trim().is_empty() {
                    if let Some(q) = self.chat.failed_question() {
                        self.input = q.to_string();
                    }
                }
                self.over();
            }
        }
        self.redraw();
    }

    fn over(&mut self) {
        self.request = None;
        self.stop_pending = false;
        if std::mem::take(&mut self.new_after_stop) {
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
        let view = View { chat: &self.chat, input: &self.input, focused: self.focused, scroll: self.scroll, w, h };
        let (scene, scroll) = build_follow(&mut self.measure, &view, self.follow);
        self.scroll = scroll;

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
        self.gesture = Gesture {
            active: true,
            id,
            start: (x, y),
            last_y: y,
            in_view: self.scene.viewport.contains(x, y),
            dragging: false,
        };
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
        if g.active && g.id == id && !g.dragging {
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
        self.gesture = Gesture::default();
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

pub fn run(cmd: Sender<Cmd>, rx: channel::Channel<Msg>) -> Result<(), String> {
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
        canceller: None,
        request: None,
        stop_pending: false,
        new_after_stop: false,
    };
    while !app.exit {
        event_loop.dispatch(None, &mut app).map_err(|e| e.to_string())?;
    }
    Ok(())
}
