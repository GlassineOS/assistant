// SPDX-License-Identifier: GPL-2.0-or-later
//! The model offer (spec 002 Scenario 7, FR-013): when no model is installed the app shows what
//! the service offers and asks the service, through the public interface, to install it. The
//! download itself is the service's: it goes on when this window is closed, and the app only
//! follows its state about once a second.

use crate::service::Msg;
use glassine_assistant_client::{Client, Error};
use serde_json::Value;
use std::time::Duration;

/// The model on offer, with what the person must see before agreeing (service FR-028).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Offer {
    pub name: String,
    pub download_bytes: u64,
    pub disk_bytes: u64,
    pub source_name: String,
    pub source_url: String,
    pub license_name: String,
    pub license_url: String,
    pub license_summary: String,
}

/// What the service says about the model installation.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ModelState {
    /// `none`, `downloading`, `verifying`, `installing`, `installed`, `failed`
    pub state: String,
    pub offer: Option<Offer>,
    pub done_bytes: u64,
    pub total_bytes: u64,
    /// the error code of a failure (`no-space`, `no-connection`, ...)
    pub error: Option<String>,
}

impl ModelState {
    pub fn parse(v: &Value) -> ModelState {
        let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
        let offer = v.get("offer").filter(|o| o.is_object()).map(|o| Offer {
            name: s(o, "name"),
            download_bytes: o["download_bytes"].as_u64().unwrap_or(0),
            disk_bytes: o["disk_bytes"].as_u64().unwrap_or(0),
            source_name: s(&o["source"], "name"),
            source_url: s(&o["source"], "url"),
            license_name: s(&o["license"], "name"),
            license_url: s(&o["license"], "url"),
            license_summary: s(&o["license"], "summary"),
        });
        ModelState {
            state: s(v, "state"),
            offer,
            done_bytes: v["progress"]["done_bytes"].as_u64().unwrap_or(0),
            total_bytes: v["progress"]["total_bytes"].as_u64().unwrap_or(0),
            error: v["error"]["code"].as_str().map(str::to_string),
        }
    }

    /// The conversation can start: a model is installed.
    pub fn ready(&self) -> bool {
        self.state == "installed"
    }

    /// The service is fetching or putting the model together.
    pub fn working(&self) -> bool {
        matches!(self.state.as_str(), "downloading" | "verifying" | "installing")
    }

    /// The offer screen has something to show: there is a model on offer and none installed.
    pub fn needs_offer(&self) -> bool {
        !self.ready() && (self.offer.is_some() || self.working() || self.state == "failed")
    }
}

/// `1.32 GB`, `412 MB`: what the person reads of a size.
pub fn size_words(bytes: u64) -> String {
    const MB: u64 = 1 << 20;
    if bytes >= 1000 * MB {
        format!("{} GB", crate::text::number(bytes as f64 / (1u64 << 30) as f64, 2))
    } else {
        format!("{} MB", (bytes + MB / 2) / MB)
    }
}

/// The words for a failure of the installation, by its code (spec 002 FR-010: never silent, always
/// what the person can do).
pub fn failure_words(code: Option<&str>) -> &'static str {
    match code {
        Some("no-space") => {
            tr!("There is not enough free space on this device for the model. Free some space, then try again.")
        }
        Some("no-connection") => {
            tr!("The download was interrupted because the connection failed. Check the network, then try again: it continues where it stopped.")
        }
        Some("download-failed") => tr!("The server did not give the model. Try again in a while."),
        Some("checksum-mismatch") => {
            tr!("The downloaded file is not the one that was expected, so it was deleted. Try again.")
        }
        Some("install-failed") => tr!("The model could not be set up on this device. Try again."),
        _ => tr!("The model could not be installed. Try again."),
    }
}

/// Follows the installation on a thread of its own: tells the window when the state changes,
/// every second while the service works and every few seconds otherwise, and ends when a model
/// is installed (or when the service has no installation at all).
pub fn watch(tx: impl Fn(Msg) + Send + 'static) {
    let _ = std::thread::Builder::new().name("assistant-model".into()).spawn(move || {
        let mut client: Option<Client> = None;
        let mut last: Option<ModelState> = None;
        loop {
            if client.is_none() {
                client = Client::connect().ok();
            }
            let r = match client.as_mut() {
                Some(c) => c.model_state(),
                None => Err(Error::NotRunning("no connection".into())),
            };
            let wait = match r {
                Ok(v) => {
                    let st = ModelState::parse(&v);
                    let (ready, working) = (st.ready(), st.working());
                    if last.as_ref() != Some(&st) {
                        tx(Msg::Model(st.clone()));
                        last = Some(st);
                    }
                    if ready {
                        return;
                    }
                    if working {
                        Duration::from_secs(1)
                    } else {
                        Duration::from_secs(3)
                    }
                }
                // a service that does not know the installation: the app goes on as it was
                Err(Error::Service { code, .. }) if code == "unknown-method" => return,
                Err(_) => {
                    // the service is not there (yet): try again, with a new connection
                    client = None;
                    Duration::from_secs(3)
                }
            };
            std::thread::sleep(wait);
        }
    });
}

/// What the person asked of the installation.
#[derive(Clone, Debug)]
pub enum Do {
    /// start (or continue) it: `license_url` is the licence that was shown
    Install {
        license_url: String,
    },
    Cancel,
}

/// Does `what` on a thread of its own and tells the window the state it came to, or in words why not.
pub fn act(what: Do, tx: impl Fn(Msg) + Send + 'static) {
    let _ = std::thread::Builder::new().name("assistant-model-act".into()).spawn(move || {
        let r = Client::connect().and_then(|mut c| match &what {
            // the person tapped Download: that is the licence statement
            Do::Install { license_url } => c.model_install(None, true, Some(license_url)),
            Do::Cancel => c.model_cancel(),
        });
        match r {
            Ok(v) => tx(Msg::Model(ModelState::parse(&v))),
            Err(e) => tx(Msg::ModelFailed(match e {
                Error::Service { ref code, .. } if code == "busy" => {
                    tr!("The download is still stopping. Try again in a moment.")
                }
                Error::Service { ref code, .. } if code == "bad-request" => {
                    tr!("The model on offer has changed. Close the assistant and open it again.")
                }
                _ => tr!("The assistant service could not be reached. Try again in a moment."),
            })),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn offer() -> Value {
        json!({"id": "m", "name": "Model", "download_bytes": 1320194464u64, "disk_bytes": 1320194464u64,
            "source": {"name": "Somewhere", "url": "https://example.org"},
            "license": {"name": "L", "url": "https://example.org/L", "summary": "be kind"}})
    }

    #[test]
    fn the_state_of_the_service_is_read() {
        let s = ModelState::parse(&json!({"state": "downloading", "offer": offer(), "installed": null, "error": null,
            "progress": {"done_bytes": 5, "total_bytes": 10}}));
        assert!(s.working() && !s.ready() && s.needs_offer());
        assert_eq!((s.done_bytes, s.total_bytes), (5, 10));
        assert_eq!(s.offer.as_ref().unwrap().license_url, "https://example.org/L");
        let s = ModelState::parse(
            &json!({"state": "failed", "offer": offer(), "error": {"code": "no-space", "message": "x"}}),
        );
        assert_eq!(s.error.as_deref(), Some("no-space"));
        assert!(s.needs_offer());
        let s = ModelState::parse(&json!({"state": "installed", "offer": offer(), "error": null}));
        assert!(s.ready() && !s.needs_offer());
        // no model and nothing on offer for this device: nothing to show, the conversation says no-model
        let s = ModelState::parse(&json!({"state": "none", "offer": null, "error": null}));
        assert!(!s.needs_offer());
    }

    #[test]
    fn sizes_are_words() {
        assert_eq!(size_words(1320194464), "1.23 GB");
        assert_eq!(size_words(433 << 20), "433 MB");
        assert_eq!(size_words(0), "0 MB");
        assert_eq!(size_words(1000 << 20), "0.98 GB");
    }

    #[test]
    fn every_failure_has_words() {
        for c in ["no-space", "no-connection", "download-failed", "checksum-mismatch", "install-failed", "other"] {
            let w = failure_words(Some(c));
            assert!(w.ends_with('.') && (w.contains("try again") || w.contains("Try again")), "{c}");
        }
        assert!(failure_words(None).contains("Try again"));
    }
}
