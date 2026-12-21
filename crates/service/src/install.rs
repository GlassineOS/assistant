// SPDX-License-Identifier: GPL-2.0-or-later
//! Installing the model (spec 001 FR-027 to FR-034, docs/model-install.md): fetch the files of
//! a catalog entry over HTTPS, resumably, check their checksums, split the multimodal projector
//! into the encoder files, write the manifest the engine reads and switch to it in one step.
//!
//! This is the only code of the service that uses the network. It sends nothing but the
//! addresses of the files the catalog names; nothing of the person's goes with it.
//!
//! Work happens on a thread of its own and survives the clients that asked for it; the core only
//! asks for the state and for the three actions (start, cancel, remove).

use crate::catalog::{Catalog, Entry, File as CatFile, Post, Role};
use crate::config::Config;
use crate::core::Msg;
use crate::gguf;
use crate::proto::Fail;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The directory (inside the model directory) where an installation is prepared.
const WORK: &str = ".install";
/// What the installation record is called, inside the installed model's directory.
const RECORD: &str = "install.json";
/// Room kept free beyond what the installation itself takes.
const SLACK: u64 = 64 << 20;
const CHUNK: usize = 64 << 10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Idle,
    Downloading,
    Verifying,
    Installing,
}

#[derive(Clone, Debug)]
pub struct InstallError {
    pub code: &'static str,
    pub message: String,
}

fn err(code: &'static str, message: impl Into<String>) -> InstallError {
    InstallError { code, message: message.into() }
}

struct Inner {
    phase: Phase,
    entry: Option<String>,
    entry_name: String,
    file: String,
    done: u64,
    total: u64,
    failed: Option<InstallError>,
}

struct Shared {
    inner: Mutex<Inner>,
    cancel: AtomicBool,
}

/// What the installer needs of the configuration.
#[derive(Clone)]
struct Setup {
    manifest: PathBuf,
    model_dir: PathBuf,
    catalog_files: Vec<PathBuf>,
    catalog_dirs: Vec<PathBuf>,
    arch: String,
    cpu_sysfs: PathBuf,
}

impl Setup {
    fn of(c: &Config) -> Setup {
        Setup {
            manifest: c.manifest_path(),
            model_dir: c.model_dir(),
            catalog_files: c.catalog_files.clone(),
            catalog_dirs: c.catalog_dirs.clone(),
            arch: c.catalog_arch.clone(),
            cpu_sysfs: c.cpu_sysfs.clone(),
        }
    }
    fn own_manifest(&self) -> PathBuf {
        self.model_dir.join("model.json")
    }
    fn catalog(&self) -> Catalog {
        Catalog::load(&self.catalog_files, &self.catalog_dirs)
    }
}

pub struct Installer {
    cfg: Config,
    shared: Arc<Shared>,
    notify: Sender<Msg>,
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Installer {
    pub fn new(cfg: &Config, notify: Sender<Msg>) -> Installer {
        Installer {
            cfg: cfg.clone(),
            shared: Arc::new(Shared {
                inner: Mutex::new(Inner {
                    phase: Phase::Idle,
                    entry: None,
                    entry_name: String::new(),
                    file: String::new(),
                    done: 0,
                    total: 0,
                    failed: None,
                }),
                cancel: AtomicBool::new(false),
            }),
            notify,
        }
    }

    /// An installation is going on (the service stays up for it).
    pub fn active(&self) -> bool {
        self.shared.inner.lock().map(|i| i.phase != Phase::Idle).unwrap_or(false)
    }

    fn setup(&self) -> Setup {
        // the manifest in use can change with the files on disk (a model installed by hand)
        Setup::of(&self.cfg)
    }

    /// FR-028, FR-030: what an app sees.
    pub fn state(&self) -> Value {
        let s = self.setup();
        let cat = s.catalog();
        let installed = installed_info(&s);
        let offer = cat.for_arch(&s.arch).first().map(|e| e.offer());
        let i = self.shared.inner.lock().unwrap_or_else(|p| p.into_inner());
        let (state, working) = match i.phase {
            Phase::Downloading => ("downloading", true),
            Phase::Verifying => ("verifying", true),
            Phase::Installing => ("installing", true),
            Phase::Idle if i.failed.is_some() => ("failed", false),
            Phase::Idle if installed.is_some() => ("installed", false),
            Phase::Idle => ("none", false),
        };
        let mut v = json!({
            "state": state,
            "installed": installed,
            "offer": offer,
            "error": i.failed.as_ref().map(|e| json!({"code": e.code, "message": e.message})),
        });
        if working {
            v["progress"] = json!({
                "model": i.entry,
                "name": i.entry_name,
                "file": i.file,
                "done_bytes": i.done,
                "total_bytes": i.total,
            });
        }
        v
    }

    /// FR-027: every entry that suits this device, the one on offer first.
    pub fn catalog(&self) -> Value {
        let s = self.setup();
        let cat = s.catalog();
        for p in &cat.problems {
            eprintln!("glassine-assistant-service: model catalog: {p}");
        }
        json!({"models": cat.for_arch(&s.arch).iter().map(|e| e.offer()).collect::<Vec<_>>()})
    }

    /// FR-029: starts the installation of `id` (the entry on offer when none is named).
    /// `accept` must be true, and `license_url`, when given, the licence the person was shown.
    pub fn start(&self, id: Option<&str>, accept: bool, license_url: Option<&str>) -> Result<Value, Fail> {
        if !accept {
            return Err(Fail::bad(
                "accept_license: true is needed; the person must have seen and accepted the licence",
            ));
        }
        let s = self.setup();
        let cat = s.catalog();
        let entry = match id {
            Some(id) => cat.for_arch(&s.arch).into_iter().find(|e| e.id == id),
            None => cat.for_arch(&s.arch).into_iter().next(),
        }
        .cloned()
        .ok_or_else(|| Fail::new("unsupported", "no model is on offer for this device"))?;
        if let Some(u) = license_url {
            if u != entry.license_url {
                return Err(Fail::bad("license_url is not the licence of this model: show the licence again"));
            }
        }
        if installed_info(&s).is_some() {
            return Err(Fail::bad("a model is installed already; remove it first"));
        }
        {
            let mut i = self.shared.inner.lock().unwrap_or_else(|p| p.into_inner());
            if i.phase != Phase::Idle {
                return Err(Fail::new("busy", "an installation is going on"));
            }
            i.phase = Phase::Downloading;
            i.entry = Some(entry.id.clone());
            i.entry_name = entry.name.clone();
            i.file = String::new();
            i.done = 0;
            i.total = entry.download_bytes();
            i.failed = None;
        }
        self.shared.cancel.store(false, Ordering::SeqCst);
        let shared = self.shared.clone();
        let notify = self.notify.clone();
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&s, &entry, &shared)));
            let r = r.unwrap_or_else(|_| Err(err("install-failed", "the installation stopped unexpectedly")));
            {
                let mut i = shared.inner.lock().unwrap_or_else(|p| p.into_inner());
                i.phase = Phase::Idle;
                i.failed = match r {
                    Ok(()) => None,
                    // a stop asked for by the person is not a failure
                    Err(e) if e.code == "cancelled" => None,
                    Err(e) => Some(e),
                };
            }
            let _ = notify.send(Msg::ModelChanged);
        });
        Ok(self.state())
    }

    /// FR-031: stops the installation; what was fetched stays for the next start.
    pub fn cancel(&self) -> Value {
        self.shared.cancel.store(true, Ordering::SeqCst);
        let mut i = self.shared.inner.lock().unwrap_or_else(|p| p.into_inner());
        if i.phase == Phase::Idle {
            i.failed = None;
        }
        drop(i);
        self.state()
    }

    /// FR-034: removes the installed model (when the service installed it) and everything
    /// fetched for an installation.
    pub fn remove(&self) -> Result<Value, Fail> {
        if self.active() {
            return Err(Fail::new("busy", "an installation is going on; stop it first"));
        }
        let s = self.setup();
        if let Some(info) = installed_info(&s) {
            if info["by_service"] != json!(true) {
                return Err(Fail::bad("this model was not installed by the service; it is the person's own to remove"));
            }
            remove_installed(&s).map_err(|e| Fail::new("failed", format!("the model could not be removed: {e}")))?;
        }
        let _ = fs::remove_dir_all(s.model_dir.join(WORK));
        self.shared.inner.lock().unwrap_or_else(|p| p.into_inner()).failed = None;
        let _ = self.notify.send(Msg::ModelChanged);
        Ok(self.state())
    }
}

// ---- what is installed -------------------------------------------------------------------

fn read_json(p: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(p).ok()?).ok()
}

/// The directory of the model the manifest names, and the model's installation record.
fn record_of(manifest: &Path, m: &Value) -> Option<(PathBuf, Value)> {
    let text = m.get("text_model")?.as_str()?;
    let dir = manifest.parent()?.join(text).parent()?.to_path_buf();
    let rec = read_json(&dir.join(RECORD))?;
    Some((dir, rec))
}

/// FR-030: the model that is installed: the manifest is readable and the language model it names
/// is there. `by_service`: this service installed it (and can remove it).
fn installed_info(s: &Setup) -> Option<Value> {
    let m = read_json(&s.manifest)?;
    let text = s.manifest.parent()?.join(m.get("text_model")?.as_str()?);
    if !text.is_file() {
        return None;
    }
    let rec = record_of(&s.manifest, &m);
    let own = s.manifest == s.own_manifest();
    Some(json!({
        "id": rec.as_ref().and_then(|r| r.1.get("id").cloned()),
        "name": rec.as_ref().and_then(|r| r.1.get("name").cloned()),
        "by_service": own && rec.is_some(),
        "disk_bytes": rec.as_ref().and_then(|r| r.1.get("disk_bytes").cloned()),
        "license": rec.as_ref().and_then(|r| r.1.get("license").cloned()),
    }))
}

fn remove_installed(s: &Setup) -> std::io::Result<()> {
    let m = read_json(&s.own_manifest());
    let dir = m.as_ref().and_then(|m| record_of(&s.own_manifest(), m)).map(|(d, _)| d);
    // the manifest first: from then on there is no model, whatever happens to the files
    fs::remove_file(s.own_manifest())?;
    if let Some(d) = dir {
        // only a directory below the model directory, and only one we made (it has the record)
        if d.parent() == Some(&s.model_dir) && d.join(RECORD).is_file() {
            fs::remove_dir_all(d)?;
        }
    }
    Ok(())
}

// ---- the installation --------------------------------------------------------------------

fn set(shared: &Shared, f: impl FnOnce(&mut Inner)) {
    f(&mut shared.inner.lock().unwrap_or_else(|p| p.into_inner()));
}

fn cancelled(shared: &Shared) -> bool {
    shared.cancel.load(Ordering::SeqCst)
}

fn check_cancel(shared: &Shared) -> Result<(), InstallError> {
    if cancelled(shared) {
        Err(err("cancelled", "stopped"))
    } else {
        Ok(())
    }
}

/// Free bytes where `p` is (what a person without special rights can still write).
fn free_bytes(p: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

fn io_err(what: &str, e: std::io::Error) -> InstallError {
    if e.raw_os_error() == Some(libc::ENOSPC) {
        err("no-space", "the device has no room for the model")
    } else {
        err("install-failed", format!("{what}: {e}"))
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The processor cores that are not just a second thread of one: the number of different
/// `thread_siblings_list` of the online cores.
pub fn physical_cores(sysfs: &Path) -> Option<usize> {
    let mut sets = std::collections::BTreeSet::new();
    for e in fs::read_dir(sysfs).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(n) = name.strip_prefix("cpu") else { continue };
        if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if fs::read_to_string(e.path().join("online")).is_ok_and(|o| o.trim() == "0") {
            continue;
        }
        if let Ok(t) = fs::read_to_string(e.path().join("topology/thread_siblings_list")) {
            sets.insert(t.trim().to_string());
        }
    }
    (!sets.is_empty()).then_some(sets.len())
}

fn machine_threads(s: &Setup) -> u64 {
    let n = physical_cores(&s.cpu_sysfs)
        .or_else(|| std::thread::available_parallelism().ok().map(|n| n.get()))
        .unwrap_or(4);
    n.clamp(1, 16) as u64
}

fn run(s: &Setup, e: &Entry, shared: &Shared) -> Result<(), InstallError> {
    fs::create_dir_all(&s.model_dir).map_err(|x| io_err("the model directory", x))?;
    let work = s.model_dir.join(WORK).join(&e.id);
    fs::create_dir_all(&work).map_err(|x| io_err("the work directory", x))?;
    // FR-031: room first (what is fetched already counts)
    let have: u64 = e
        .files
        .iter()
        .map(|f| {
            fs::metadata(work.join(&f.name))
                .or_else(|_| fs::metadata(work.join(format!("{}.part", f.name))))
                .map(|m| m.len().min(f.size))
                .unwrap_or(0)
        })
        .sum();
    let need = e.peak_bytes().saturating_sub(have) + SLACK;
    if let Some(free) = free_bytes(&s.model_dir) {
        if free < need {
            return Err(err(
                "no-space",
                format!("the model needs {} MB of free space and the device has {} MB", need >> 20, free >> 20),
            ));
        }
    }
    let mut done = 0;
    for f in &e.files {
        set(shared, |i| {
            i.file = f.name.clone();
            i.done = done;
            i.phase = Phase::Downloading;
        });
        fetch(f, &work, shared, done)?;
        done += f.size;
        set(shared, |i| i.done = done);
    }
    check_cancel(shared)?;
    set(shared, |i| i.phase = Phase::Installing);
    install(s, e, &work, shared)
}

/// Fetches one file into `dir` (resuming a `.part` file), and renames it to its name only when
/// its checksum is right (FR-031, FR-032).
fn fetch(f: &CatFile, dir: &Path, shared: &Shared, base: u64) -> Result<(), InstallError> {
    let done_path = dir.join(&f.name);
    if fs::metadata(&done_path).is_ok_and(|m| m.len() == f.size) {
        return Ok(()); // fetched and checked before
    }
    let part = dir.join(format!("{}.part", f.name));
    let mut have = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if have > f.size {
        let _ = fs::remove_file(&part);
        have = 0;
    }
    let mut hasher = Sha256::new();
    if have > 0 {
        // the checksum goes on from what is there
        set(shared, |i| i.phase = Phase::Verifying);
        let mut r = fs::File::open(&part).map_err(|e| io_err("a partial file", e))?;
        let mut buf = vec![0u8; 1 << 20];
        let mut left = have;
        while left > 0 {
            check_cancel(shared)?;
            let take = left.min(buf.len() as u64) as usize;
            let n = r.read(&mut buf[..take]).map_err(|e| io_err("a partial file", e))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            left -= n as u64;
            set(shared, |i| i.done = base + have - left);
        }
        set(shared, |i| i.phase = Phase::Downloading);
    }
    let mut out =
        fs::OpenOptions::new().create(true).append(true).open(&part).map_err(|e| io_err("a partial file", e))?;
    out.set_len(have).map_err(|e| io_err("a partial file", e))?;
    out.seek(SeekFrom::Start(have)).map_err(|e| io_err("a partial file", e))?;
    set(shared, |i| i.done = base + have);

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(20))
        .redirects(5)
        .user_agent(concat!("glassine-assistant-service/", env!("CARGO_PKG_VERSION")))
        .build();
    let mut failures = 0u32;
    let mut last = String::from("no answer");
    while have < f.size {
        check_cancel(shared)?;
        if failures > 0 {
            if failures > RETRIES {
                return Err(err("no-connection", format!("the download keeps failing ({last})")));
            }
            // wait, in steps that let a stop through
            let wait = Duration::from_millis(retry_delay_ms() << (failures - 1).min(5));
            let end = std::time::Instant::now() + wait;
            while std::time::Instant::now() < end {
                check_cancel(shared)?;
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let mut req = agent.get(&f.url);
        if have > 0 {
            req = req.set("Range", &format!("bytes={have}-"));
        }
        let resp = match req.call() {
            Ok(r) => r,
            Err(ureq::Error::Status(416, _)) if have > 0 => {
                // the server does not agree with what we have: start again
                have = 0;
                hasher = Sha256::new();
                out.set_len(0).map_err(|e| io_err("a partial file", e))?;
                out.seek(SeekFrom::Start(0)).map_err(|e| io_err("a partial file", e))?;
                failures += 1;
                last = "range refused".into();
                continue;
            }
            Err(ureq::Error::Status(code, _)) if code == 408 || code == 429 || code >= 500 => {
                failures += 1;
                last = format!("status {code}");
                continue;
            }
            Err(ureq::Error::Status(code, _)) => {
                return Err(err("download-failed", format!("the server refused {} (status {code})", f.name)));
            }
            Err(e) => {
                failures += 1;
                last = e.to_string();
                continue;
            }
        };
        match resp.status() {
            206 => {
                let start = resp
                    .header("Content-Range")
                    .and_then(|c| c.strip_prefix("bytes "))
                    .and_then(|c| c.split('-').next())
                    .and_then(|c| c.trim().parse::<u64>().ok());
                if start != Some(have) {
                    return Err(err("download-failed", "the server answered a different part than asked for"));
                }
            }
            200 => {
                // the server sends everything: start again from the first byte
                if have > 0 {
                    have = 0;
                    hasher = Sha256::new();
                    out.set_len(0).map_err(|e| io_err("a partial file", e))?;
                    out.seek(SeekFrom::Start(0)).map_err(|e| io_err("a partial file", e))?;
                    set(shared, |i| i.done = base);
                }
            }
            code => return Err(err("download-failed", format!("the server answered {code}"))),
        }
        let mut body = resp.into_reader();
        let mut buf = vec![0u8; CHUNK];
        loop {
            check_cancel(shared)?;
            let want = (f.size - have).min(buf.len() as u64) as usize;
            if want == 0 {
                break;
            }
            match body.read(&mut buf[..want]) {
                Ok(0) => {
                    failures += 1;
                    last = "the connection ended early".into();
                    break;
                }
                Ok(n) => {
                    out.write_all(&buf[..n]).map_err(|e| io_err("a partial file", e))?;
                    hasher.update(&buf[..n]);
                    have += n as u64;
                    failures = 0;
                    set(shared, |i| i.done = base + have);
                }
                Err(e) => {
                    failures += 1;
                    last = e.to_string();
                    break;
                }
            }
        }
    }
    out.sync_all().map_err(|e| io_err("a partial file", e))?;
    drop(out);
    // FR-032: the checksum decides
    if hex(&hasher.finalize()) != f.sha256 {
        let _ = fs::remove_file(&part);
        return Err(err(
            "checksum-mismatch",
            format!("{} is not the file the catalog promises; it was deleted", f.name),
        ));
    }
    fs::rename(&part, &done_path).map_err(|e| io_err("a fetched file", e))
}

/// How often a failing download is tried again, and the first wait (it doubles).
const RETRIES: u32 = 6;
fn retry_delay_ms() -> u64 {
    if cfg!(any(test, feature = "test-hooks")) {
        20
    } else {
        2000
    }
}

/// From the fetched files to a model that is installed (FR-033): prepare the directory, split,
/// then switch with one rename of the manifest.
fn install(s: &Setup, e: &Entry, work: &Path, shared: &Shared) -> Result<(), InstallError> {
    let out = work.join("out");
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).map_err(|x| io_err("the model directory", x))?;
    let cancel = || cancelled(shared);
    for f in &e.files {
        let from = work.join(&f.name);
        if f.role == Role::Mmproj && e.post.contains(&Post::SplitMmproj) {
            gguf::split_mmproj(&from, &out, &cancel).map_err(|x| {
                if x.kind() == std::io::ErrorKind::Interrupted {
                    err("cancelled", "stopped")
                } else if x.kind() == std::io::ErrorKind::InvalidData {
                    err("install-failed", format!("the projector file could not be split: {x}"))
                } else {
                    io_err("splitting the projector file", x)
                }
            })?;
            fs::remove_file(&from).map_err(|x| io_err("the combined projector file", x))?;
        } else {
            fs::rename(&from, out.join(&f.name)).map_err(|x| io_err("a model file", x))?;
        }
    }
    check_cancel(shared)?;
    // the manifest: the catalog's template, paths below the entry's directory, the machine's own values
    let mut m: Map<String, Value> = e.manifest.clone();
    let prefixed = |v: &Value| -> Option<Value> {
        let p = v.as_str()?;
        Some(json!(if p.starts_with('/') { p.to_string() } else { format!("{}/{p}", e.id) }))
    };
    let mut named: Vec<String> = Vec::new();
    if let Some(t) = m.get("text_model").and_then(prefixed) {
        named.push(t.as_str().unwrap_or("").to_string());
        m.insert("text_model".into(), t);
    }
    if let Some(enc) = m.get_mut("encoders").and_then(|x| x.as_object_mut()) {
        for (_, v) in enc.iter_mut() {
            if let Some(p) = prefixed(v) {
                named.push(p.as_str().unwrap_or("").to_string());
                *v = p;
            }
        }
    }
    for n in &named {
        // every file the manifest names is in the directory about to be installed
        if let Some(rel) = n.strip_prefix(&format!("{}/", e.id)) {
            if !out.join(rel).is_file() {
                return Err(err(
                    "install-failed",
                    format!("the catalog names {rel}, which the installation did not make"),
                ));
            }
        }
    }
    if !m.contains_key("threads") {
        m.insert("threads".into(), json!(machine_threads(s)));
    }
    let disk: u64 =
        fs::read_dir(&out).map(|d| d.flatten().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0);
    let record = json!({
        "format": 1,
        "id": e.id,
        "name": e.name,
        "disk_bytes": disk,
        "installed_at": now_unix(),
        "license": {
            "name": e.license_name,
            "url": e.license_url,
            "accepted": true,
            "accepted_at": now_unix(),
        },
        "source": {"name": e.source_name, "url": e.source_url},
        "files": e.files.iter().map(|f| json!({"name": f.name, "url": f.url, "sha256": f.sha256, "size": f.size})).collect::<Vec<_>>(),
    });
    write_synced(&out.join(RECORD), &serde_json::to_vec_pretty(&record).unwrap_or_default())
        .map_err(|x| io_err("the installation record", x))?;
    // into place: the directory first (nothing refers to it yet), then the manifest, in one rename
    let dest = s.model_dir.join(&e.id);
    if dest.exists() {
        fs::remove_dir_all(&dest).map_err(|x| io_err("an earlier installation", x))?;
    }
    fs::rename(&out, &dest).map_err(|x| io_err("the model directory", x))?;
    let tmp = s.model_dir.join("model.json.tmp");
    write_synced(&tmp, &serde_json::to_vec_pretty(&Value::Object(m)).unwrap_or_default())
        .map_err(|x| io_err("the manifest", x))?;
    fs::rename(&tmp, s.own_manifest()).map_err(|x| io_err("the manifest", x))?;
    if let Ok(d) = fs::File::open(&s.model_dir) {
        let _ = d.sync_all();
    }
    let _ = fs::remove_dir_all(s.model_dir.join(WORK));
    Ok(())
}

fn write_synced(p: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut f = fs::File::create(p)?;
    f.write_all(data)?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::channel;

    /// A local HTTP server: GET /name → the bytes, with Range. The first `cut` requests send
    /// only `cut_at` bytes of the body and hang up.
    struct Server {
        port: u16,
        ranges: Arc<Mutex<Vec<Option<u64>>>>,
        cuts: Arc<AtomicUsize>,
    }

    fn serve(files: Vec<(&'static str, Vec<u8>)>, cuts: usize, cut_at: usize, honor_range: bool) -> Server {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let cuts_left = Arc::new(AtomicUsize::new(cuts));
        let (r2, c2) = (ranges.clone(), cuts_left.clone());
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let files = files.clone();
                let (ranges, cuts) = (r2.clone(), c2.clone());
                std::thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    let path = line.split_whitespace().nth(1).unwrap_or("/").trim_start_matches('/').to_string();
                    let mut range = None;
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                            break;
                        }
                        if let Some(v) = h.to_ascii_lowercase().strip_prefix("range: bytes=") {
                            range = v.trim().trim_end_matches('-').parse::<u64>().ok();
                        }
                    }
                    ranges.lock().unwrap().push(range);
                    let mut w = s;
                    let Some((_, data)) = files.iter().find(|(n, _)| *n == path) else {
                        let _ =
                            w.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    };
                    let start = if honor_range { range.unwrap_or(0) as usize } else { 0 };
                    let body = &data[start.min(data.len())..];
                    let head = if start > 0 {
                        format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len() - 1,
                            data.len(),
                            body.len()
                        )
                    } else {
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
                    };
                    let _ = w.write_all(head.as_bytes());
                    let cut = cuts.load(Ordering::SeqCst) > 0 && cuts.fetch_sub(1, Ordering::SeqCst) > 0;
                    let body = if cut { &body[..cut_at.min(body.len())] } else { body };
                    let _ = w.write_all(body);
                    let _ = w.flush();
                });
            }
        });
        Server { port, ranges, cuts: cuts_left }
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("install-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn sha(d: &[u8]) -> String {
        hex(&Sha256::digest(d))
    }

    fn pattern(n: usize, seed: u8) -> Vec<u8> {
        (0..n).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
    }

    fn shared() -> Shared {
        Shared {
            inner: Mutex::new(Inner {
                phase: Phase::Downloading,
                entry: None,
                entry_name: String::new(),
                file: String::new(),
                done: 0,
                total: 0,
                failed: None,
            }),
            cancel: AtomicBool::new(false),
        }
    }

    fn catfile(name: &str, port: u16, data: &[u8]) -> CatFile {
        CatFile {
            name: name.into(),
            url: format!("http://127.0.0.1:{port}/{name}"),
            sha256: sha(data),
            size: data.len() as u64,
            role: Role::Other,
        }
    }

    #[test]
    fn a_cut_download_continues_from_the_byte_where_it_stopped() {
        let data = pattern(300_000, 1);
        let srv = serve(vec![("f.bin", data.clone())], 2, 100_000, true);
        let d = tmp("resume");
        let f = catfile("f.bin", srv.port, &data);
        fetch(&f, &d, &shared(), 0).unwrap();
        assert_eq!(fs::read(d.join("f.bin")).unwrap(), data);
        assert!(!d.join("f.bin.part").exists());
        let r = srv.ranges.lock().unwrap().clone();
        // first from the start, then from where each cut left off
        assert_eq!(r[0], None);
        assert!(r.len() >= 3 && r[1].is_some_and(|b| b > 0) && r[2] > r[1], "{r:?}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_partial_file_from_an_earlier_run_is_continued_and_checked() {
        let data = pattern(200_000, 2);
        let srv = serve(vec![("f.bin", data.clone())], 0, 0, true);
        let d = tmp("earlier");
        fs::write(d.join("f.bin.part"), &data[..120_000]).unwrap();
        let sh = shared();
        fetch(&catfile("f.bin", srv.port, &data), &d, &sh, 0).unwrap();
        assert_eq!(fs::read(d.join("f.bin")).unwrap(), data);
        assert_eq!(srv.ranges.lock().unwrap().clone(), vec![Some(120_000)]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_server_that_ignores_ranges_gets_a_fresh_start() {
        let data = pattern(150_000, 3);
        let srv = serve(vec![("f.bin", data.clone())], 0, 0, false);
        let d = tmp("norange");
        fs::write(d.join("f.bin.part"), &data[..50_000]).unwrap();
        fetch(&catfile("f.bin", srv.port, &data), &d, &shared(), 0).unwrap();
        assert_eq!(fs::read(d.join("f.bin")).unwrap(), data);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_wrong_checksum_fails_and_leaves_nothing_behind() {
        let data = pattern(100_000, 4);
        let mut bad = data.clone();
        bad[5000] ^= 1;
        let srv = serve(vec![("f.bin", bad)], 0, 0, true);
        let d = tmp("mismatch");
        let e = fetch(&catfile("f.bin", srv.port, &data), &d, &shared(), 0).unwrap_err();
        assert_eq!(e.code, "checksum-mismatch");
        assert!(
            fs::read_dir(&d).unwrap().next().is_none(),
            "files left: {:?}",
            fs::read_dir(&d).unwrap().collect::<Vec<_>>()
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_missing_file_is_a_failure_with_its_reason_not_a_retry_loop() {
        let srv = serve(vec![], 0, 0, true);
        let d = tmp("404");
        let e = fetch(&catfile("nothing.bin", srv.port, b"x"), &d, &shared(), 0).unwrap_err();
        assert_eq!(e.code, "download-failed");
        assert_eq!(srv.ranges.lock().unwrap().len(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_server_that_is_gone_ends_in_no_connection() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let d = tmp("gone");
        let e = fetch(&catfile("f.bin", port, b"x"), &d, &shared(), 0).unwrap_err();
        assert_eq!(e.code, "no-connection");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_stop_ends_the_download() {
        let data = pattern(100_000, 5);
        let srv = serve(vec![("f.bin", data.clone())], 5, 30_000, true);
        let d = tmp("stop");
        let sh = shared();
        sh.cancel.store(true, Ordering::SeqCst);
        let e = fetch(&catfile("f.bin", srv.port, &data), &d, &sh, 0).unwrap_err();
        assert_eq!(e.code, "cancelled");
        let _ = fs::remove_dir_all(&d);
        let _ = srv.cuts.load(Ordering::SeqCst);
    }

    #[test]
    fn the_cores_are_counted_without_the_second_threads() {
        let d = tmp("cpu");
        for (i, sib) in [(0, "0,2"), (1, "1,3"), (2, "0,2"), (3, "1,3")] {
            let c = d.join(format!("cpu{i}/topology"));
            fs::create_dir_all(&c).unwrap();
            fs::write(c.join("thread_siblings_list"), format!("{sib}\n")).unwrap();
        }
        fs::create_dir_all(d.join("cpufreq")).unwrap();
        assert_eq!(physical_cores(&d), Some(2));
        // eight cores with no sibling threads (a phone's processor), one of them offline
        let e = tmp("cpu8");
        for i in 0..8 {
            let c = e.join(format!("cpu{i}/topology"));
            fs::create_dir_all(&c).unwrap();
            fs::write(c.join("thread_siblings_list"), format!("{i}\n")).unwrap();
        }
        assert_eq!(physical_cores(&e), Some(8));
        fs::write(e.join("cpu7/online"), "0\n").unwrap();
        assert_eq!(physical_cores(&e), Some(7));
        assert_eq!(physical_cores(&d.join("nodir")), None);
        let _ = fs::remove_dir_all(&d);
        let _ = fs::remove_dir_all(&e);
    }

    // ---- the whole installation, through the installer's own interface ----

    struct World {
        dir: PathBuf,
        srv: Server,
        cfg: Config,
        rx: std::sync::mpsc::Receiver<Msg>,
        inst: Installer,
        text: Vec<u8>,
    }

    fn world(name: &str, cuts: usize) -> World {
        let dir = tmp(name);
        let text = pattern(400_000, 9);
        let mm = crate::gguf::tests::tiny_projector(&dir);
        let mm_bytes = fs::read(&mm).unwrap();
        fs::remove_file(&mm).unwrap();
        let srv = serve(vec![("t.gguf", text.clone()), ("p.gguf", mm_bytes.clone())], cuts, 150_000, true);
        let u = |f: &str| format!("http://127.0.0.1:{}/{f}", srv.port);
        let catalog = json!({"format": 1, "models": [{
            "id": "test-model", "name": "Test model", "rank": 1, "arch": ["testarch"],
            "source": {"name": "Local", "url": "https://example.org/src"},
            "license": {"name": "Test License", "url": "https://example.org/LICENSE", "summary": "be kind"},
            "files": [
                {"name": "text.gguf", "url": u("t.gguf"), "sha256": sha(&text), "size": text.len(), "role": "text"},
                {"name": "mmproj.gguf", "url": u("p.gguf"), "sha256": sha(&mm_bytes), "size": mm_bytes.len(), "role": "mmproj"}
            ],
            "post": ["split-mmproj"],
            "manifest": {"format": 1, "text_model": "text.gguf", "memory_bytes": 12345,
                "encoders": {"vision": "mm-vision.gguf", "audio_in": "mm-audio_in.gguf", "speech_out": "mm-speech_out.gguf"}}
        }]});
        fs::write(dir.join("models.json"), catalog.to_string()).unwrap();
        let cpu = dir.join("cpu");
        for i in 0..6 {
            let c = cpu.join(format!("cpu{i}/topology"));
            fs::create_dir_all(&c).unwrap();
            fs::write(c.join("thread_siblings_list"), format!("{i}\n")).unwrap();
        }
        let cfg = Config {
            model_manifest: dir.join("models/model.json"),
            manifest_named: true,
            catalog_files: vec![dir.join("models.json")],
            catalog_dirs: vec![],
            catalog_arch: "testarch".into(),
            cpu_sysfs: cpu,
            ..Config::default()
        };
        let (tx, rx) = channel();
        let inst = Installer::new(&cfg, tx);
        World { dir, srv, cfg, rx, inst, text }
    }

    fn wait_idle(w: &World) -> Value {
        let end = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            let s = w.inst.state();
            if !w.inst.active() {
                return s;
            }
            assert!(std::time::Instant::now() < end, "still going: {s}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn nothing_starts_without_the_licence_statement() {
        let w = world("nolic", 0);
        let e = w.inst.start(None, false, None).unwrap_err();
        assert_eq!(e.code, "bad-request");
        let e = w.inst.start(None, true, Some("https://example.org/other")).unwrap_err();
        assert_eq!(e.code, "bad-request");
        let e = w.inst.start(Some("nope"), true, None).unwrap_err();
        assert_eq!(e.code, "unsupported");
        assert_eq!(w.inst.state()["state"], "none");
        assert!(w.srv.ranges.lock().unwrap().is_empty(), "something was fetched");
        let _ = fs::remove_dir_all(&w.dir);
    }

    #[test]
    fn the_state_names_the_offer_before_anything_is_installed() {
        let w = world("offer", 0);
        let s = w.inst.state();
        assert_eq!(s["state"], "none");
        assert_eq!(s["installed"], Value::Null);
        assert_eq!(s["offer"]["id"], "test-model");
        assert_eq!(s["offer"]["license"]["url"], "https://example.org/LICENSE");
        assert!(s["offer"]["download_bytes"].as_u64().unwrap() > 400_000);
        let _ = fs::remove_dir_all(&w.dir);
    }

    #[test]
    fn an_installation_goes_through_even_when_the_download_is_cut() {
        let w = world("full", 2);
        let r = w.inst.start(None, true, Some("https://example.org/LICENSE")).unwrap();
        assert_eq!(r["state"], "downloading");
        let s = wait_idle(&w);
        assert_eq!(s["state"], "installed", "{s}");
        assert_eq!(s["installed"]["id"], "test-model");
        assert_eq!(s["installed"]["by_service"], true);
        let dir = w.dir.join("models");
        let m: Value = serde_json::from_str(&fs::read_to_string(dir.join("model.json")).unwrap()).unwrap();
        assert_eq!(m["text_model"], "test-model/text.gguf");
        assert_eq!(m["encoders"]["speech_out"], "test-model/mm-speech_out.gguf");
        assert_eq!(m["memory_bytes"], 12345);
        assert_eq!(m["threads"], 6, "machine-derived from the six cores of the test");
        assert_eq!(fs::read(dir.join("test-model/text.gguf")).unwrap(), w.text);
        for p in ["mm-vision", "mm-audio_in", "mm-speech_out"] {
            let h = gguf::Header::read(fs::File::open(dir.join(format!("test-model/{p}.gguf"))).unwrap()).unwrap();
            assert!(!h.tensors.is_empty());
        }
        // the licence acceptance is recorded with the model
        let rec: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("test-model/install.json")).unwrap()).unwrap();
        assert_eq!(rec["license"]["accepted"], true);
        assert_eq!(rec["license"]["url"], "https://example.org/LICENSE");
        // no work files, no combined projector left
        assert!(!dir.join(WORK).exists());
        assert!(!dir.join("test-model/mmproj.gguf").exists());
        // the core was told
        assert!(matches!(w.rx.try_recv(), Ok(Msg::ModelChanged)));
        // and a second install is refused until the model is removed
        assert_eq!(w.inst.start(None, true, None).unwrap_err().code, "bad-request");
        let s = w.inst.remove().unwrap();
        assert_eq!(s["state"], "none");
        assert!(!dir.join("model.json").exists() && !dir.join("test-model").exists());
        let _ = fs::remove_dir_all(&w.dir);
        let _ = &w.cfg;
    }

    #[test]
    fn a_file_with_the_wrong_checksum_installs_nothing() {
        let w = world("badsum", 0);
        // the catalog promises another checksum than the file has
        let mut c: Value = serde_json::from_str(&fs::read_to_string(w.dir.join("models.json")).unwrap()).unwrap();
        c["models"][0]["files"][0]["sha256"] = json!("0".repeat(64));
        fs::write(w.dir.join("models.json"), c.to_string()).unwrap();
        w.inst.start(None, true, None).unwrap();
        let s = wait_idle(&w);
        assert_eq!(s["state"], "failed");
        assert_eq!(s["error"]["code"], "checksum-mismatch");
        let dir = w.dir.join("models");
        assert!(!dir.join("model.json").exists() && !dir.join("test-model").exists());
        let work = dir.join(WORK).join("test-model");
        assert!(!work.join("text.gguf").exists() && !work.join("text.gguf.part").exists());
        assert_eq!(w.inst.state()["offer"]["id"], "test-model");
        // and it can be tried again, and a stop clears the failure
        let s = w.inst.cancel();
        assert_eq!(s["state"], "none");
        let _ = fs::remove_dir_all(&w.dir);
    }

    #[test]
    fn a_model_the_person_placed_is_not_removed_nor_replaced() {
        let w = world("own", 0);
        let dir = w.dir.join("models");
        fs::create_dir_all(dir.join("model")).unwrap();
        fs::write(dir.join("model/text.gguf"), b"mine").unwrap();
        fs::write(dir.join("model.json"), json!({"format": 1, "text_model": "model/text.gguf"}).to_string()).unwrap();
        let s = w.inst.state();
        assert_eq!(s["state"], "installed");
        assert_eq!(s["installed"]["by_service"], false);
        assert_eq!(w.inst.start(None, true, None).unwrap_err().code, "bad-request");
        assert_eq!(w.inst.remove().unwrap_err().code, "bad-request");
        assert!(dir.join("model/text.gguf").exists());
        let _ = fs::remove_dir_all(&w.dir);
    }

    #[test]
    fn a_full_disk_is_reported_before_anything_is_fetched() {
        let w = world("space", 0);
        // a catalog that promises a model larger than any disk
        let mut c: Value = serde_json::from_str(&fs::read_to_string(w.dir.join("models.json")).unwrap()).unwrap();
        c["models"][0]["files"][0]["size"] = json!(u64::MAX / 4);
        fs::write(w.dir.join("models.json"), c.to_string()).unwrap();
        w.inst.start(None, true, None).unwrap();
        let s = wait_idle(&w);
        assert_eq!(s["error"]["code"], "no-space", "{s}");
        assert!(w.srv.ranges.lock().unwrap().is_empty(), "something was fetched");
        let _ = fs::remove_dir_all(&w.dir);
    }
}
