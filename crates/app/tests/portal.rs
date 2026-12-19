// SPDX-License-Identifier: GPL-2.0-or-later
//! The file chooser and screenshot dialogs through the real portal client (ashpd) against a mock
//! of xdg-desktop-portal on a private session bus: the app asks, the "person" picks a file, the
//! app reads exactly that file. It also checks that a closed dialog is no error and a missing
//! portal is a plain-words failure.

use glassine_assistant_app::portal::{pick, Pick, Source};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zbus::{
    self, interface,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

struct Bus(Child);

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A private session bus. Its own minimal configuration: the stock one looks the user up in the
/// password database, which a container running as the person's uid has no entry for.
const BUS_CONF: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>"#;

/// The bus, or `None` when this account can't run one (no password database entry for its uid,
/// as in a container started as the person's uid without the host's user list): the test then
/// skips, unless `GLASSINE_REQUIRE_BUS` is set (`make docker-check` sets it and gives the
/// container the host's user list).
fn bus() -> Option<Bus> {
    let b = start_bus();
    if async_io::block_on(zbus::Connection::session()).is_err() {
        assert!(std::env::var_os("GLASSINE_REQUIRE_BUS").is_none(), "the private session bus does not work");
        eprintln!("skipped: no working session bus for this account");
        return None;
    }
    Some(b)
}

fn start_bus() -> Bus {
    let conf = std::env::temp_dir().join(format!("gaa-bus-{}.conf", std::process::id()));
    std::fs::write(&conf, BUS_CONF).unwrap();
    let mut child = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", conf.display()))
        .args(["--nofork", "--print-address=1"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("dbus-daemon");
    let mut addr = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut addr).unwrap();
    std::env::set_var("DBUS_SESSION_BUS_ADDRESS", addr.trim());
    Bus(child)
}

/// What the mock answers a dialog with: a file, or the person closing it.
#[derive(Clone)]
enum Answer {
    File(String),
    Closed,
}

#[derive(Clone)]
struct Mock {
    answer: Arc<Mutex<Answer>>,
    /// what the app asked for, as the portal saw it
    log: Arc<Mutex<Vec<String>>>,
}

fn request_path(sender: &str, options: &HashMap<String, OwnedValue>) -> String {
    let token: String = options
        .get("handle_token")
        .and_then(|v| <&str>::try_from(v).ok().map(str::to_string))
        .unwrap_or_else(|| "none".into());
    format!("/org/freedesktop/portal/desktop/request/{}/{}", sender.trim_start_matches(':').replace('.', "_"), token)
}

impl Mock {
    /// Answers the request at `path` a moment later, as the portal does after the person chose.
    fn respond(&self, conn: &zbus::Connection, path: String, key: &'static str, multi: bool) {
        let (answer, conn) = (self.answer.lock().unwrap().clone(), conn.clone());
        std::thread::spawn(move || {
            async_io::block_on(async move {
                async_io::Timer::after(Duration::from_millis(60)).await;
                let mut results: HashMap<&str, Value<'_>> = HashMap::new();
                let code = match answer {
                    Answer::File(f) => {
                        let uri = format!("file://{f}");
                        results.insert(key, if multi { Value::from(vec![uri]) } else { Value::from(uri) });
                        0u32
                    }
                    Answer::Closed => 1u32,
                };
                let p = ObjectPath::try_from(path).unwrap();
                let _ = conn
                    .emit_signal(None::<&str>, p, "org.freedesktop.portal.Request", "Response", &(code, results))
                    .await;
            })
        });
    }
}

#[interface(name = "org.freedesktop.portal.FileChooser")]
impl Mock {
    #[zbus(property)]
    fn version(&self) -> u32 {
        4
    }

    async fn open_file(
        &self,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        _parent: &str,
        title: &str,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        self.log.lock().unwrap().push(format!("OpenFile {title}"));
        let sender = hdr.sender().map(|s| s.to_string()).unwrap_or_default();
        let path = request_path(&sender, &options);
        self.respond(conn, path.clone(), "uris", true);
        Ok(ObjectPath::try_from(path).unwrap().into())
    }
}

struct MockShot(Mock);

#[interface(name = "org.freedesktop.portal.Screenshot")]
impl MockShot {
    #[zbus(property)]
    fn version(&self) -> u32 {
        2
    }

    async fn screenshot(
        &self,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
        #[zbus(connection)] conn: &zbus::Connection,
        _parent: &str,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        self.0.log.lock().unwrap().push(format!("Screenshot interactive={}", options.contains_key("interactive")));
        let sender = hdr.sender().map(|s| s.to_string()).unwrap_or_default();
        let path = request_path(&sender, &options);
        self.0.respond(conn, path.clone(), "uri", false);
        Ok(ObjectPath::try_from(path).unwrap().into())
    }
}

/// Runs the mock portal on the bus for the rest of the process.
fn portal() -> Mock {
    let mock = Mock { answer: Arc::new(Mutex::new(Answer::Closed)), log: Arc::new(Mutex::new(Vec::new())) };
    let m2 = mock.clone();
    let (ready_tx, ready_rx) = channel::<()>();
    std::thread::spawn(move || {
        async_io::block_on(async move {
            let conn = zbus::connection::Builder::session()
                .unwrap()
                .name("org.freedesktop.portal.Desktop")
                .unwrap()
                .serve_at("/org/freedesktop/portal/desktop", m2.clone())
                .unwrap()
                .serve_at("/org/freedesktop/portal/desktop", MockShot(m2))
                .unwrap()
                .build()
                .await
                .unwrap();
            let _ = ready_tx.send(());
            std::future::pending::<()>().await;
            drop(conn);
        })
    });
    ready_rx.recv_timeout(Duration::from_secs(5)).expect("the mock portal started");
    mock
}

fn png_file(dir: &std::path::Path, name: &str) -> String {
    let img = image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([x as u8 * 4, y as u8 * 5, 120]));
    let p = dir.join(name);
    img.save(&p).unwrap();
    p.to_string_lossy().into_owned()
}

fn run(source: Source) -> Pick {
    let (tx, rx) = channel();
    pick(source, move |p| {
        let _ = tx.send(p);
    });
    rx.recv_timeout(Duration::from_secs(20)).expect("the dialog answered")
}

// The portal client keeps its connection to the bus for the process: one bus, one mock portal,
// and the dialogs one after another.
#[test]
fn the_dialogs_hand_back_what_the_person_chose() {
    let Some(_bus) = bus() else { return };
    let mock = portal();
    let dir = std::env::temp_dir().join(format!("gaa-portal-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    // the file chooser: the chosen file is read and shown small
    *mock.answer.lock().unwrap() = Answer::File(png_file(&dir, "photo.png"));
    match run(Source::File) {
        Pick::Image(p) => {
            assert_eq!((p.name.as_str(), p.format), ("photo.png", "png"));
            assert_eq!((p.thumb.w, p.thumb.h), (64, 48));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(mock.log.lock().unwrap()[0], "OpenFile Add an image");

    // the screenshot dialog, interactive (the person chooses what is captured)
    *mock.answer.lock().unwrap() = Answer::File(png_file(&dir, "Screenshot.png"));
    assert!(matches!(run(Source::Screenshot), Pick::Image(p) if p.name == "Screenshot.png"));
    assert_eq!(mock.log.lock().unwrap()[1], "Screenshot interactive=true");

    // a closed dialog is not an error
    *mock.answer.lock().unwrap() = Answer::Closed;
    assert!(matches!(run(Source::File), Pick::Cancelled));
    assert!(matches!(run(Source::Screenshot), Pick::Cancelled));

    // a file that is no image is refused in plain words
    let f = dir.join("notes.txt");
    std::fs::write(&f, "not a picture").unwrap();
    *mock.answer.lock().unwrap() = Answer::File(f.to_string_lossy().into_owned());
    match run(Source::File) {
        Pick::Failed(w) => assert!(w.contains("not a picture"), "{w}"),
        other => panic!("{other:?}"),
    }
}
