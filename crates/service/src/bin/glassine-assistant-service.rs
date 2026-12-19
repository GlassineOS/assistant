// SPDX-License-Identifier: GPL-2.0-or-later
//! glassine-assistant-service [--socket PATH] [--config FILE] [--no-bus]
//!
//! The front of the assistant service (docs/service.md). Started by the session bus on the
//! first request (`org.glassine.Assistant1`), leaves after `service_idle_seconds` without
//! clients or engine.

use glassine_assistant_service::{bus, config::Config, core::Msg, server};
use std::path::PathBuf;

fn main() {
    let mut socket: Option<PathBuf> = None;
    let mut config: Option<PathBuf> = None;
    let mut use_bus = true;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--socket" => socket = args.next().map(PathBuf::from),
            "--config" => config = args.next().map(PathBuf::from),
            "--no-bus" => use_bus = false,
            _ => {
                eprintln!("usage: glassine-assistant-service [--socket PATH] [--config FILE] [--no-bus]");
                std::process::exit(2);
            }
        }
    }
    let cfg = Config::load(config.as_deref()).unwrap_or_else(|e| {
        eprintln!("glassine-assistant-service: {e}");
        std::process::exit(2);
    });
    let socket = socket.or_else(server::default_socket).unwrap_or_else(|| {
        eprintln!("glassine-assistant-service: no XDG_RUNTIME_DIR");
        std::process::exit(2);
    });

    // Signals are taken on one thread that waits for them (no polling, FR-025); every other
    // thread has them blocked.
    let mut set: libc::sigset_t = unsafe { std::mem::zeroed() };
    unsafe {
        libc::sigemptyset(&mut set);
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut set, s);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }

    let mut handle = match server::start(cfg, &socket) {
        Ok(Some(h)) => h,
        Ok(None) => {
            eprintln!("glassine-assistant-service: {} is in use", socket.display());
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("glassine-assistant-service: {}: {e}", socket.display());
            std::process::exit(1);
        }
    };
    let tx = handle.sender();
    std::thread::spawn(move || {
        let mut sig = 0;
        unsafe { libc::sigwait(&set, &mut sig) };
        let _ = tx.send(Msg::Shutdown);
    });
    // owned for as long as the service runs; the bus starting the service is the only use
    let _bus = if use_bus { bus::own() } else { None };
    handle.wait();
}
