// SPDX-License-Identifier: GPL-2.0-or-later
//! The session bus name `org.glassine.Assistant1`: a start and liveness handle only
//! (docs/service.md, Starting the service). A client that finds no socket asks the bus to
//! start the service; the bus starts it from `org.glassine.Assistant1.service`. Nothing
//! is said over the bus. Best effort: with no session bus the service still works.

pub const NAME: &str = "org.glassine.Assistant1";

/// Keep the returned value alive for as long as the name should be owned.
#[cfg(feature = "dbus")]
pub fn own() -> Option<zbus::blocking::Connection> {
    let b = zbus::blocking::connection::Builder::session().ok()?.name(NAME).ok()?;
    b.build().ok()
}

#[cfg(not(feature = "dbus"))]
pub fn own() -> Option<()> {
    None
}
