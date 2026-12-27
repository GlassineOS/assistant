// SPDX-License-Identifier: GPL-2.0-or-later
//! The service's configuration (docs/service.md, Configuration). A JSON object; every key
//! is optional. Device configuration (the model's memory need, its speed) lives in the
//! model manifest and the engine, not here.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Config {
    /// the engine: program and arguments (docs/engine.md)
    pub engine_command: Vec<String>,
    /// the model manifest; the front reads `memory_bytes` from it (FR-022). Its directory is
    /// where an installed model goes (docs/model-install.md). Default: the person's own
    /// (`$XDG_DATA_HOME/glassine/assistant/model.json`), else the system's when only that exists.
    pub model_manifest: PathBuf,
    /// `model_manifest` was named in the configuration: no other manifest is looked for
    pub manifest_named: bool,
    /// the manifest of a model the system itself ships
    pub system_manifest: PathBuf,
    /// the model catalog files, then the directories whose `*.json` add to it (FR-027)
    pub catalog_files: Vec<PathBuf>,
    pub catalog_dirs: Vec<PathBuf>,
    /// the architecture the catalog is read for (`std::env::consts::ARCH`)
    pub catalog_arch: String,
    /// where the processor topology is read (`/sys/devices/system/cpu`)
    pub cpu_sysfs: PathBuf,
    /// memory kept free beyond the model's need (FR-022)
    pub memory_margin: u64,
    /// the engine leaves after this long without work (FR-021)
    pub idle: Duration,
    /// the service leaves after this long without clients and engine
    pub service_idle: Duration,
    /// program and arguments run with the app id and the permission when a non-system app
    /// asks for the first time; draws the person's prompt (FR-003)
    pub ask_command: Option<Vec<String>>,
    pub system_apps_file: PathBuf,
    /// where the tools of the system are declared (docs/tools.md)
    pub tools_dir: PathBuf,
    /// time allowed for one run of a provider's program
    pub tool_timeout: Duration,
    pub permissions_file: PathBuf,
    pub usage_file: PathBuf,
    /// release the idle engine at once below this MemAvailable (FR-021)
    pub low_memory: u64,
    /// ... or above this share of time stalled on memory (`some avg10`, percent)
    pub low_memory_psi: f64,
    /// the longest request line (FR-009, FR-011); the engine may state less
    pub max_request_bytes: usize,
    /// the longest text result of any request
    pub max_result_chars: usize,
    pub max_requests_per_app: usize,
    pub max_conversations_per_app: usize,
    /// time allowed for an engine step beyond the `max_step_ms` it states
    pub step_grace: Duration,
    /// time allowed for the engine to load the model
    pub load_timeout: Duration,
    /// where callers' process records are read; `/proc` always, except in test builds
    pub proc_root: PathBuf,
    /// test builds only: more sockets, each with the process (of `proc_root`) its callers are
    /// taken for
    #[cfg(feature = "test-hooks")]
    pub test_sockets: Vec<(PathBuf, i32)>,
    pub meminfo: PathBuf,
    pub psi: PathBuf,
    /// poll memory while the engine idles
    pub poll: Duration,
}

fn xdg(var: &str, home_rel: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(home_rel),
    }
}

impl Default for Config {
    fn default() -> Config {
        Config {
            engine_command: vec!["/usr/libexec/glassine-assistant/engine".into()],
            model_manifest: xdg("XDG_DATA_HOME", ".local/share").join("glassine/assistant/model.json"),
            manifest_named: false,
            system_manifest: "/usr/share/glassine/assistant/model.json".into(),
            catalog_files: vec!["/usr/share/glassine/assistant/models.json".into()],
            catalog_dirs: vec![
                "/etc/glassine/assistant/models.d".into(),
                xdg("XDG_DATA_HOME", ".local/share").join("glassine/assistant/models.d"),
            ],
            catalog_arch: std::env::consts::ARCH.into(),
            cpu_sysfs: "/sys/devices/system/cpu".into(),
            memory_margin: 512 << 20,
            idle: Duration::from_secs(300),
            service_idle: Duration::from_secs(60),
            ask_command: None,
            system_apps_file: "/usr/share/glassine/assistant/system-apps".into(),
            tools_dir: "/usr/share/glassine/tools".into(),
            tool_timeout: Duration::from_secs(15),
            permissions_file: xdg("XDG_CONFIG_HOME", ".config").join("glassine/assistant-apps.json"),
            usage_file: xdg("XDG_STATE_HOME", ".local/state").join("glassine/assistant-usage.json"),
            low_memory: 256 << 20,
            low_memory_psi: 10.0,
            max_request_bytes: 32 << 20,
            max_result_chars: 1 << 20,
            max_requests_per_app: 8,
            max_conversations_per_app: 8,
            step_grace: Duration::from_millis(2000),
            load_timeout: Duration::from_secs(120),
            proc_root: "/proc".into(),
            #[cfg(feature = "test-hooks")]
            test_sockets: Vec::new(),
            meminfo: "/proc/meminfo".into(),
            psi: "/proc/pressure/memory".into(),
            poll: Duration::from_secs(1),
        }
    }
}

fn secs(v: &Value) -> Option<Duration> {
    v.as_f64().filter(|s| *s >= 0.0 && s.is_finite()).map(Duration::from_secs_f64)
}

fn strings(v: &Value) -> Option<Vec<String>> {
    v.as_array()?.iter().map(|s| s.as_str().map(str::to_string)).collect()
}

impl Config {
    /// The manifest of the model in use: the one the configuration names, else the person's
    /// own when it exists, else the system's when it exists, else the person's (where an
    /// installed model goes).
    pub fn manifest_path(&self) -> PathBuf {
        if self.manifest_named || self.model_manifest.exists() || !self.system_manifest.exists() {
            self.model_manifest.clone()
        } else {
            self.system_manifest.clone()
        }
    }

    /// Where an installed model goes: the directory of the person's manifest.
    pub fn model_dir(&self) -> PathBuf {
        self.model_manifest.parent().map(Path::to_path_buf).unwrap_or_default()
    }

    /// Where the configuration is looked for when none is named: the person's, then the
    /// system's.
    pub fn default_files() -> Vec<PathBuf> {
        vec![
            xdg("XDG_CONFIG_HOME", ".config").join("glassine/assistant-service.json"),
            "/etc/glassine/assistant/service.json".into(),
        ]
    }

    pub fn from_json(v: &Value) -> Result<Config, String> {
        let mut c = Config::default();
        let o = v.as_object().ok_or("the configuration is not an object")?;
        for (k, v) in o {
            let bad = || format!("{k}: wrong type");
            match k.as_str() {
                "engine_command" => {
                    let a = strings(v).filter(|a| !a.is_empty()).ok_or_else(bad)?;
                    c.engine_command = a;
                }
                "model_manifest" => {
                    c.model_manifest = v.as_str().ok_or_else(bad)?.into();
                    c.manifest_named = true;
                }
                "catalog_files" => c.catalog_files = strings(v).ok_or_else(bad)?.into_iter().map(Into::into).collect(),
                "catalog_dirs" => c.catalog_dirs = strings(v).ok_or_else(bad)?.into_iter().map(Into::into).collect(),
                "catalog_arch" => c.catalog_arch = v.as_str().filter(|a| !a.is_empty()).ok_or_else(bad)?.into(),
                "cpu_sysfs" => c.cpu_sysfs = v.as_str().ok_or_else(bad)?.into(),
                "memory_margin_mb" => c.memory_margin = v.as_u64().ok_or_else(bad)? << 20,
                "idle_seconds" => c.idle = secs(v).ok_or_else(bad)?,
                "service_idle_seconds" => c.service_idle = secs(v).ok_or_else(bad)?,
                "ask_command" => c.ask_command = if v.is_null() { None } else { Some(strings(v).ok_or_else(bad)?) },
                "system_apps_file" => c.system_apps_file = v.as_str().ok_or_else(bad)?.into(),
                "tools_dir" => c.tools_dir = v.as_str().ok_or_else(bad)?.into(),
                "tool_timeout_seconds" => c.tool_timeout = secs(v).ok_or_else(bad)?,
                "permissions_file" => c.permissions_file = v.as_str().ok_or_else(bad)?.into(),
                "usage_file" => c.usage_file = v.as_str().ok_or_else(bad)?.into(),
                "low_memory_mb" => c.low_memory = v.as_u64().ok_or_else(bad)? << 20,
                "low_memory_psi" => c.low_memory_psi = v.as_f64().ok_or_else(bad)?,
                "max_request_bytes" => c.max_request_bytes = v.as_u64().ok_or_else(bad)? as usize,
                "max_result_chars" => c.max_result_chars = v.as_u64().ok_or_else(bad)? as usize,
                "max_requests_per_app" => c.max_requests_per_app = v.as_u64().ok_or_else(bad)? as usize,
                "max_conversations_per_app" => c.max_conversations_per_app = v.as_u64().ok_or_else(bad)? as usize,
                "step_grace_seconds" => c.step_grace = secs(v).ok_or_else(bad)?,
                "load_timeout_seconds" => c.load_timeout = secs(v).ok_or_else(bad)?,
                #[cfg(feature = "test-hooks")]
                "proc_root" => c.proc_root = v.as_str().ok_or_else(bad)?.into(),
                #[cfg(feature = "test-hooks")]
                "test_sockets" => {
                    let o = v.as_object().ok_or_else(bad)?;
                    for (path, pid) in o {
                        c.test_sockets.push((path.into(), pid.as_i64().ok_or_else(bad)? as i32));
                    }
                }
                "meminfo" => c.meminfo = v.as_str().ok_or_else(bad)?.into(),
                "psi" => c.psi = v.as_str().ok_or_else(bad)?.into(),
                "poll_seconds" => c.poll = secs(v).ok_or_else(bad)?,
                other => return Err(format!("unknown key {other}")),
            }
        }
        Ok(c)
    }

    /// `file`: the one named, else the first of the default places that exists, else the
    /// defaults.
    pub fn load(file: Option<&Path>) -> Result<Config, String> {
        let files: Vec<PathBuf> = match file {
            Some(f) => vec![f.to_path_buf()],
            None => Config::default_files(),
        };
        for f in files {
            match std::fs::read_to_string(&f) {
                Ok(t) => {
                    let v: Value = serde_json::from_str(&t).map_err(|e| format!("{}: {e}", f.display()))?;
                    return Config::from_json(&v).map_err(|e| format!("{}: {e}", f.display()));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && file.is_none() => continue,
                Err(e) => return Err(format!("{}: {e}", f.display())),
            }
        }
        Ok(Config::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_and_fractions() {
        let c = Config::from_json(&json!({"idle_seconds": 0.25, "memory_margin_mb": 1, "ask_command": ["x", "y"]}))
            .unwrap();
        assert_eq!(c.idle, Duration::from_millis(250));
        assert_eq!(c.memory_margin, 1 << 20);
        assert_eq!(c.ask_command, Some(vec!["x".to_string(), "y".to_string()]));
        assert!(Config::from_json(&json!({"nope": 1})).is_err());
        assert!(Config::from_json(&json!({"idle_seconds": "x"})).is_err());
    }

    // FR-001: no installed build can be told to take a caller for another process
    #[cfg(not(feature = "test-hooks"))]
    #[test]
    fn the_release_build_has_no_fake_proc() {
        assert!(Config::from_json(&json!({"proc_root": "/tmp/x"})).is_err());
        assert!(Config::from_json(&json!({"test_sockets": {"/tmp/s": 1}})).is_err());
        assert_eq!(Config::default().proc_root, std::path::PathBuf::from("/proc"));
    }
}
