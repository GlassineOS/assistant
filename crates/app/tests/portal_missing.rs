// SPDX-License-Identifier: GPL-2.0-or-later
//! With no portal on the bus (or no bus), a dialog fails in plain words and never hangs.

use glassine_assistant_app::portal::{pick, Pick, Source};
use std::sync::mpsc::channel;
use std::time::Duration;

#[test]
fn no_portal_is_a_plain_failure() {
    // no session bus at all
    std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/gaa-no-bus");
    let (tx, rx) = channel();
    pick(Source::File, move |p| {
        let _ = tx.send(p);
    });
    match rx.recv_timeout(Duration::from_secs(20)).expect("the dialog answered") {
        Pick::Failed(w) => assert!(w.contains("not available"), "{w}"),
        other => panic!("{other:?}"),
    }
}
