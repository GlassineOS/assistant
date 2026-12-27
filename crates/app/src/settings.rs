// SPDX-License-Identifier: GPL-2.0-or-later
//! The app's own settings, kept in the person's config directory
//! (`$XDG_CONFIG_HOME/glassine/assistant-app.json`): whether every answer is read aloud (spec 002
//! FR-005, off by default), whether conversations are kept (FR-007, on by default), whether
//! the side panel stands open beside the conversation, and the tools a new conversation starts with
//! (spec 003 FR-010: the last choice, none at first).

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// read every answer aloud
    pub aloud: bool,
    /// keep conversations on the device
    pub keep: bool,
    /// the side panel is open, where there is room for it beside the conversation
    pub panel: bool,
    /// the tool providers a new conversation starts with
    pub tools: Vec<String>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { aloud: false, keep: true, panel: false, tools: Vec::new() }
    }
}

fn path() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(dir.join("glassine/assistant-app.json"))
}

impl Settings {
    pub fn load() -> Settings {
        path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .map(|v| Settings {
                aloud: v["read_aloud"].as_bool().unwrap_or(false),
                keep: v["keep_conversations"].as_bool().unwrap_or(true),
                panel: v["panel"].as_bool().unwrap_or(false),
                tools: crate::store::strings(&v["tools"]),
            })
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(
            p,
            serde_json::json!({"read_aloud": self.aloud, "keep_conversations": self.keep, "panel": self.panel, "tools": self.tools})
                .to_string(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_by_default_and_remembered() {
        let dir = std::env::temp_dir().join(format!("gaa-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::env::set_var("XDG_CONFIG_HOME", &dir);
        assert!(!Settings::load().aloud, "off by default");
        assert!(Settings::load().keep, "on by default");
        for s in [
            Settings { aloud: true, keep: false, panel: true, tools: vec!["org.example.T".into()] },
            Settings::default(),
        ] {
            s.save();
            assert_eq!(Settings::load(), s);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
