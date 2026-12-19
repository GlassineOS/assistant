// SPDX-License-Identifier: GPL-2.0-or-later
//! A mock of xdg-desktop-portal's file chooser and screenshot dialogs for the live run of the
//! app (tools/live/run.sh): every dialog is answered, a moment later, with the file given as the
//! argument, as if the person had chosen it. Usage: mock-portal FILE

use std::collections::HashMap;
use std::time::Duration;
use zbus::{
    interface,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

struct Mock {
    file: String,
}

fn request_path(sender: &str, options: &HashMap<String, OwnedValue>) -> String {
    let token = options.get("handle_token").and_then(|v| <&str>::try_from(v).ok()).unwrap_or("none");
    format!("/org/freedesktop/portal/desktop/request/{}/{token}", sender.trim_start_matches(':').replace('.', "_"))
}

impl Mock {
    fn respond(&self, conn: &zbus::Connection, path: String, key: &'static str, multi: bool) {
        let (uri, conn) = (format!("file://{}", self.file), conn.clone());
        std::thread::spawn(move || {
            async_io::block_on(async move {
                async_io::Timer::after(Duration::from_millis(300)).await;
                let mut results: HashMap<&str, Value<'_>> = HashMap::new();
                results.insert(key, if multi { Value::from(vec![uri]) } else { Value::from(uri) });
                let p = ObjectPath::try_from(path).unwrap();
                let _ = conn
                    .emit_signal(None::<&str>, p, "org.freedesktop.portal.Request", "Response", &(0u32, results))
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
        _title: &str,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<OwnedObjectPath> {
        let path = request_path(&hdr.sender().map(|s| s.to_string()).unwrap_or_default(), &options);
        self.respond(conn, path.clone(), "uris", true);
        Ok(ObjectPath::try_from(path).unwrap().into())
    }
}

struct Shot(Mock);

#[interface(name = "org.freedesktop.portal.Screenshot")]
impl Shot {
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
        let path = request_path(&hdr.sender().map(|s| s.to_string()).unwrap_or_default(), &options);
        self.0.respond(conn, path.clone(), "uri", false);
        Ok(ObjectPath::try_from(path).unwrap().into())
    }
}

fn main() {
    let file = std::env::args().nth(1).expect("usage: mock-portal FILE");
    async_io::block_on(async move {
        let _conn = zbus::connection::Builder::session()
            .unwrap()
            .name("org.freedesktop.portal.Desktop")
            .unwrap()
            .serve_at("/org/freedesktop/portal/desktop", Mock { file: file.clone() })
            .unwrap()
            .serve_at("/org/freedesktop/portal/desktop", Shot(Mock { file }))
            .unwrap()
            .build()
            .await
            .unwrap();
        std::future::pending::<()>().await;
    });
}
