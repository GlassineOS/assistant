// SPDX-License-Identifier: GPL-2.0-or-later
use glassine_assistant_app::{service, wl};
use smithay_client_toolkit::reexports::calloop::channel;

fn main() {
    let (tx, rx) = channel::channel();
    let cmd = service::spawn(move |m| {
        let _ = tx.send(m);
    });
    if let Err(e) = wl::run(cmd, rx) {
        eprintln!("glassine-assistant-app: {e}");
        std::process::exit(1);
    }
}
