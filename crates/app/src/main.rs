// SPDX-License-Identifier: GPL-2.0-or-later
use glassine_assistant_app::{service, text, wl};
use smithay_client_toolkit::reexports::calloop::channel;

fn main() {
    text::init();
    let (tx, rx) = channel::channel();
    let msg_tx = tx.clone();
    let cmd = service::spawn(move |m| {
        let _ = tx.send(m);
    });
    if let Err(e) = wl::run(cmd, rx, msg_tx) {
        eprintln!("glassine-assistant-app: {e}");
        std::process::exit(1);
    }
}
