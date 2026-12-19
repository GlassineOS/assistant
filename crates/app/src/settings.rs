// SPDX-License-Identifier: GPL-2.0-or-later
//! The app's own settings, kept in the person's config directory
//! (`$XDG_CONFIG_HOME/glassine/assistant-app.json`): for now whether the answers of spoken
//! questions are read aloud (spec 002 FR-005), on by default.

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// read the answers of spoken questions aloud
    pub aloud: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { aloud: true }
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
            .map(|v| Settings { aloud: v["read_aloud"].as_bool().unwrap_or(true) })
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(p, serde_json::json!({"read_aloud": self.aloud}).to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_by_default_and_remembered() {
        let dir = std::env::temp_dir().join(format!("gaa-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::env::set_var("XDG_CONFIG_HOME", &dir);
        assert!(Settings::load().aloud, "on by default");
        Settings { aloud: false }.save();
        assert!(!Settings::load().aloud);
        Settings { aloud: true }.save();
        assert!(Settings::load().aloud);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
