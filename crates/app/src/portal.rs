// SPDX-License-Identifier: GPL-2.0-or-later
//! Images through the system's portals (xdg-desktop-portal): the file chooser and the
//! screenshot dialog (spec 002 FR-003). The app never opens a file or looks at the screen by
//! itself: it only reads the file the portal hands back, after the person chose it.

use crate::media::{self, Picked};
use ashpd::desktop::file_chooser::{FileFilter, SelectedFiles};
use ashpd::desktop::screenshot::Screenshot;
use ashpd::desktop::ResponseError;
use ashpd::Error;

/// What a dialog came to.
#[derive(Debug)]
pub enum Pick {
    Image(Picked),
    /// the person closed the dialog
    Cancelled,
    /// the words for the person
    Failed(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    File,
    Screenshot,
}

fn failed(e: &Error) -> Pick {
    match e {
        Error::Response(ResponseError::Cancelled) => Pick::Cancelled,
        _ => Pick::Failed(tr!(
            "The system's file and screenshot dialogs are not available right now. Try again in a moment."
        )),
    }
}

async fn ask(source: Source) -> Pick {
    let uri = match source {
        Source::File => {
            let req = SelectedFiles::open_file()
                .title(tr!("Add an image"))
                .modal(true)
                .multiple(false)
                .filter(FileFilter::new(tr!("Images")).mimetype("image/png").mimetype("image/jpeg"));
            match req.send().await.and_then(|r| r.response()) {
                Ok(f) => f.uris().first().cloned(),
                Err(e) => return failed(&e),
            }
        }
        Source::Screenshot => match Screenshot::request().interactive(true).modal(true).send().await {
            Ok(r) => match r.response() {
                Ok(s) => Some(s.uri().clone()),
                Err(e) => return failed(&e),
            },
            Err(e) => return failed(&e),
        },
    };
    let Some(path) = uri.and_then(|u| u.to_file_path().ok()) else { return Pick::Cancelled };
    match media::load_file(&path) {
        Ok(p) => Pick::Image(p),
        Err(e) => Pick::Failed(e.plain()),
    }
}

/// Opens the dialog on its own thread; `done` gets what came of it.
pub fn pick(source: Source, done: impl FnOnce(Pick) + Send + 'static) {
    let _ = std::thread::Builder::new().name("assistant-portal".into()).spawn(move || {
        done(pollster::block_on(ask(source)));
    });
}

/// Opens an address (the model's licence text) with the system's default program, through the
/// portal; `done` gets whether it worked. Only https addresses are opened.
pub fn open_url(url: &str, done: impl FnOnce(bool) + Send + 'static) {
    let url = url.to_string();
    let _ = std::thread::Builder::new().name("assistant-portal-uri".into()).spawn(move || {
        let ok = match ashpd::url::Url::parse(&url) {
            Ok(u) if u.scheme() == "https" => pollster::block_on(async {
                ashpd::desktop::open_uri::OpenFileRequest::default().send_uri(&u).await.is_ok()
            }),
            _ => false,
        };
        done(ok);
    });
}
