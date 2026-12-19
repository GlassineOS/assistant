// SPDX-License-Identifier: GPL-2.0-or-later
//! A virtual pointer for the live run of the app (tools/live/run.sh): the headless compositor
//! has no input devices, so the seat has no pointer. This makes one (wlr virtual pointer) and
//! obeys lines on stdin, in window units of a W x H output:
//!   `move X Y`, `press`, `release`, `click`, `sleep MS`, `quit`.

use std::io::BufRead;
use wayland_client::{
    delegate_noop,
    globals::registry_queue_init,
    protocol::{wl_pointer::ButtonState, wl_registry, wl_seat::WlSeat},
    Connection, Dispatch, QueueHandle,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

struct S;
delegate_noop!(S: ignore WlSeat);
delegate_noop!(S: ignore ZwlrVirtualPointerManagerV1);
delegate_noop!(S: ignore ZwlrVirtualPointerV1);
impl Dispatch<wl_registry::WlRegistry, wayland_client::globals::GlobalListContents> for S {
    fn event(
        _: &mut S,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &wayland_client::globals::GlobalListContents,
        _: &Connection,
        _: &QueueHandle<S>,
    ) {
    }
}

fn main() {
    let (w, h): (u32, u32) = (
        std::env::var("W").ok().and_then(|v| v.parse().ok()).unwrap_or(600),
        std::env::var("H").ok().and_then(|v| v.parse().ok()).unwrap_or(800),
    );
    let conn = Connection::connect_to_env().expect("a Wayland display");
    let (globals, mut queue) = registry_queue_init::<S>(&conn).unwrap();
    let qh = queue.handle();
    let seat: WlSeat = globals.bind(&qh, 1..=1, ()).expect("a seat");
    let mgr: ZwlrVirtualPointerManagerV1 = globals.bind(&qh, 1..=1, ()).expect("the virtual pointer manager");
    let ptr = mgr.create_virtual_pointer(Some(&seat), &qh, ());
    let mut t = 0u32;
    let mut s = S;
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        let p: Vec<&str> = line.split_whitespace().collect();
        t += 20;
        match p.as_slice() {
            ["move", x, y] => {
                ptr.motion_absolute(t, x.parse().unwrap(), y.parse().unwrap(), w, h);
                ptr.frame();
            }
            ["press"] => {
                ptr.button(t, 0x110, ButtonState::Pressed);
                ptr.frame();
            }
            ["release"] => {
                ptr.button(t, 0x110, ButtonState::Released);
                ptr.frame();
            }
            ["click"] => {
                ptr.button(t, 0x110, ButtonState::Pressed);
                ptr.frame();
                ptr.button(t + 10, 0x110, ButtonState::Released);
                ptr.frame();
            }
            ["sleep", ms] => std::thread::sleep(std::time::Duration::from_millis(ms.parse().unwrap())),
            ["quit"] => break,
            _ => eprintln!("vptr: ?? {line}"),
        }
        conn.flush().unwrap();
        queue.roundtrip(&mut s).unwrap();
    }
}
