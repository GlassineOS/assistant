// SPDX-License-Identifier: GPL-2.0-or-later
//! Who is calling (spec 001 FR-001): the system's answer, never the caller's.
//!
//! A port of GlassineOS/search `glassine_search/identity.py` (decision 0019, app identity):
//!
//! - a Flatpak sandbox: `/proc/<pid>/root/.flatpak-info`, `[Application] name`;
//! - else the app's own control group, the last name of a cgroup path:
//!   `app-<launcher>-<App.Id>-<n>.scope` (also `...@<n>.service`); a `-` inside an id is
//!   written `\x2d` there. The background manager keeps that name wherever it moves the
//!   process (`/glassine-bg/app-...scope`).
//!
//! Only a reverse-DNS id counts. A process in neither has no app id and is refused. The
//! group name is a convention between the launcher and the services, not a boundary: only a
//! sandbox keeps one app from starting as another.
//!
//! Beyond the port: the sandboxed flag (fails closed: only a missing `.flatpak-info` means
//! unsandboxed) and the front/background rule ([`in_front`], FR-003).

use std::fs;
use std::io;
use std::path::Path;

/// The caller as the system knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// Reverse-DNS application id, `None` when the system can't place the caller.
    pub app: Option<String>,
    /// In a sandbox. Fails closed: any doubt counts as sandboxed.
    pub sandboxed: bool,
}

fn id_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// `^[A-Za-z][A-Za-z0-9_-]*(\.[A-Za-z0-9_-]+)+$`
pub fn is_app_id(s: &str) -> bool {
    let mut parts = s.split('.');
    let first = match parts.next() {
        Some(f) => f,
        None => return false,
    };
    let mut chars = first.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    if !chars.all(id_char) {
        return false;
    }
    let mut rest = 0;
    for p in parts {
        if p.is_empty() || !p.chars().all(id_char) {
            return false;
        }
        rest += 1;
    }
    rest >= 1
}

fn unescape(part: &str) -> String {
    // `\xHH` is the character with that code (systemd's unit name escaping)
    let b = part.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        if i + 4 <= b.len()
            && b[i] == b'\\'
            && b[i + 1] == b'x'
            && b[i + 2].is_ascii_hexdigit()
            && b[i + 3].is_ascii_hexdigit()
        {
            let v = u8::from_str_radix(&part[i + 2..i + 4], 16).unwrap_or(0);
            out.push(char::from(v));
            i += 4;
        } else {
            let ch = part[i..].chars().next().unwrap_or('\u{fffd}');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// The app id named by the last group of a cgroup file's paths (`/proc/<pid>/cgroup`).
pub fn app_id_from_cgroup(text: &str) -> Option<String> {
    for line in text.lines() {
        let unit = line.rsplit('/').next().unwrap_or(line);
        if !unit.starts_with("app-") {
            continue;
        }
        let mut stem = unit;
        for suffix in [".scope", ".service"] {
            if let Some(s) = stem.strip_suffix(suffix) {
                stem = s;
                break;
            }
        }
        // `@<instance>` up to the next `-` is not part of the id
        let mut cleaned = String::new();
        let mut skipping = false;
        for c in stem.chars() {
            if skipping {
                if c == '-' {
                    skipping = false;
                    cleaned.push(c);
                }
            } else if c == '@' {
                skipping = true;
            } else {
                cleaned.push(c);
            }
        }
        // the parts first, their escapes after: an id's own "-" (\x2d) is not a separator
        for part in cleaned.split('-').skip(1) {
            let tok = unescape(part);
            if is_app_id(&tok) {
                return Some(tok);
            }
        }
    }
    None
}

/// What `/proc/<pid>/root/.flatpak-info` says.
#[derive(Debug, PartialEq, Eq)]
pub enum Sandbox {
    /// no such file: not in a Flatpak sandbox
    No,
    /// a sandbox; its application id when the record has a valid one
    Yes(Option<String>),
}

/// The `name` of the `[Application]` group of a key file.
pub fn flatpak_app_name(text: &str) -> Option<String> {
    let mut in_app = false;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') && l.ends_with(']') {
            in_app = &l[1..l.len() - 1] == "Application";
        } else if in_app {
            if let Some((k, v)) = l.split_once('=') {
                if k.trim().eq_ignore_ascii_case("name") {
                    let v = v.trim();
                    return if v.is_empty() { None } else { Some(v.to_string()) };
                }
            }
        }
    }
    None
}

pub fn sandbox(proc: &Path, pid: i32) -> Sandbox {
    let p = proc.join(pid.to_string()).join("root").join(".flatpak-info");
    match fs::read_to_string(&p) {
        Ok(t) => Sandbox::Yes(flatpak_app_name(&t).filter(|n| is_app_id(n))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Sandbox::No,
        // a record we can't read: a sandbox, with no name it could pick
        Err(_) => Sandbox::Yes(None),
    }
}

/// Who `pid` is. `proc` is `/proc`, or a directory laid out like it (tests).
pub fn identity(proc: &Path, pid: i32) -> Identity {
    if !proc.join(pid.to_string()).exists() {
        return Identity { app: None, sandboxed: true };
    }
    let sb = sandbox(proc, pid);
    let (flatpak, sandboxed) = match sb {
        Sandbox::No => (None, false),
        Sandbox::Yes(n) => (n, true),
    };
    if flatpak.is_some() {
        return Identity { app: flatpak, sandboxed };
    }
    let app = fs::read_to_string(proc.join(pid.to_string()).join("cgroup")).ok().and_then(|t| app_id_from_cgroup(&t));
    Identity { app, sandboxed }
}

/// FR-003: is the caller's app in front? The background manager (decision 0019) moves the
/// processes of hidden apps into groups below `/glassine-bg/` (and `/glassine-bg/frozen/`);
/// every other group is in front. The rule reads the whole group path of the process, so it
/// is the same whichever group of the path is the app's own. A cgroup file that can't be
/// read is not in front: the stricter answer.
pub fn in_front(cgroup: Option<&str>) -> bool {
    let text = match cgroup {
        Some(t) => t,
        None => return false,
    };
    for line in text.lines() {
        let path = line.splitn(3, ':').nth(2).unwrap_or(line);
        if path.split('/').any(|c| c == BACKGROUND_GROUP) {
            return false;
        }
    }
    true
}

/// The control group the background manager keeps hidden apps in.
pub const BACKGROUND_GROUP: &str = "glassine-bg";

pub fn read_cgroup(proc: &Path, pid: i32) -> Option<String> {
    fs::read_to_string(proc.join(pid.to_string()).join("cgroup")).ok()
}

/// The process id and user id behind a connected unix socket (SO_PEERCRED).
pub fn peer_cred(fd: std::os::unix::io::RawFd) -> io::Result<(i32, u32)> {
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let r = unsafe {
        libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERCRED, &mut cred as *mut _ as *mut libc::c_void, &mut len)
    };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((cred.pid, cred.uid))
}

#[cfg(test)]
mod tests {
    use super::*;

    // the cases of GlassineOS/search tests/test_search_parts.py, one for one
    #[test]
    fn app_identity_from_what_the_session_records() {
        assert_eq!(
            app_id_from_cgroup(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-org.example.Notes-4242.scope\n"
            )
            .as_deref(),
            Some("org.example.Notes")
        );
        assert_eq!(
            app_id_from_cgroup(
                "0::/user.slice/user@1000.service/app.slice/app-glassine-org.glassine.Planner@a1b2.service"
            )
            .as_deref(),
            Some("org.glassine.Planner")
        );
        assert_eq!(
            app_id_from_cgroup("0::/user.slice/app.slice/app-org.example.Plain-77.scope").as_deref(),
            Some("org.example.Plain")
        );
        assert_eq!(app_id_from_cgroup("0::/user.slice/user-1000.slice/session-3.scope"), None); // a shell
        assert_eq!(app_id_from_cgroup("0::/user.slice/user@1000.service/app.slice/app-gnome-my\\x2dapp-1.scope"), None); // no reverse-DNS id
        assert_eq!(
            app_id_from_cgroup("0::/app.slice/app-gnome-org.example.my\\x2dnotes-1.scope").as_deref(),
            Some("org.example.my-notes")
        );
    }

    #[test]
    fn app_identity_from_the_glassine_launchers_groups() {
        // the app's group is the last name of the path, in whichever priority group the app is
        let leaf = "app-glassine-org.glassine.Planner-812.scope";
        for outer in ["", "/glassine-fg", "/glassine-bg", "/glassine-bg/frozen", "/session"] {
            assert_eq!(
                app_id_from_cgroup(&format!("0::{outer}/{leaf}\n")).as_deref(),
                Some("org.glassine.Planner"),
                "{outer}"
            );
        }
        assert_eq!(
            app_id_from_cgroup("0::/glassine-bg/app-glassine-org.example.my\\x2dnotes-7.scope\n").as_deref(),
            Some("org.example.my-notes")
        );
        // an app nobody started as one: only the priority group, or no group at all
        for cg in ["0::/glassine-bg", "0::/glassine-bg/frozen", "0::/glassine-fg", "0::/"] {
            assert_eq!(app_id_from_cgroup(&format!("{cg}\n")), None, "{cg}");
        }
        // a desktop entry without a reverse-DNS name has a group, but no id a service takes
        assert_eq!(app_id_from_cgroup("0::/glassine-fg/app-glassine-glassine\\x2dhome-300.scope\n"), None);
        assert_eq!(app_id_from_cgroup("0::/app-glassine-foot-41.scope\n"), None);
        // only the last name counts: a process started inside an app's group by something else
        assert_eq!(app_id_from_cgroup("0::/app-glassine-org.example.Outer-5.scope/inner\n"), None);
    }

    #[test]
    fn app_ids_are_reverse_dns() {
        for ok in ["org.example.Notes", "a.b", "org.example.my-notes", "org.x_y.Z9"] {
            assert!(is_app_id(ok), "{ok}");
        }
        for bad in ["", "Notes", "org.", ".org.x", "9org.x", "org..x", "org.exa mple.X", "org.example.\u{e9}", "-org.x"]
        {
            assert!(!is_app_id(bad), "{bad}");
        }
    }

    #[test]
    fn flatpak_record() {
        let t = "[Application]\nname=org.example.Notes\nruntime=runtime/x\n\n[Instance]\nname=nope\n";
        assert_eq!(flatpak_app_name(t).as_deref(), Some("org.example.Notes"));
        assert_eq!(flatpak_app_name("[Instance]\nname=org.example.X\n"), None);
        assert_eq!(flatpak_app_name("[Application]\nname=\n"), None);
    }

    // GlassineOS/search test_proc_resolver, plus the sandbox flag (fails closed)
    #[test]
    fn identity_from_a_proc_tree() {
        let proc = std::env::temp_dir().join(format!("gas-ident-{}", std::process::id()));
        let _ = fs::remove_dir_all(&proc);
        let put = |pid: i32, cgroup: &str, flatpak: Option<&str>| {
            let d = proc.join(pid.to_string());
            fs::create_dir_all(d.join("root")).unwrap();
            fs::write(d.join("cgroup"), cgroup).unwrap();
            if let Some(f) = flatpak {
                fs::write(d.join("root/.flatpak-info"), f).unwrap();
            }
        };
        // a sandbox: its record names the app, whatever the group says
        put(10, "0::/user.slice/session-1.scope\n", Some("[Application]\nname=org.example.Boxed\n"));
        put(11, "0::/a/app-org.example.Scoped-9.scope\n", None);
        put(12, "0::/a/session-1.scope\n", None);
        put(13, "0::/a/app-org.example.Liar-9.scope\n", Some("[Application]\nname=org.example.Boxed\n"));
        // a sandbox with no usable name falls back to its group, and stays sandboxed
        put(14, "0::/a/app-org.example.Nameless-9.scope\n", Some("[Application]\nname=not an id\n"));
        // a record that can't be read is a sandbox too
        put(15, "0::/a/app-org.example.Scoped-9.scope\n", None);
        fs::create_dir_all(proc.join("15/root/.flatpak-info")).unwrap(); // a directory: unreadable as text
        let id = |pid| identity(&proc, pid);
        assert_eq!(id(10), Identity { app: Some("org.example.Boxed".into()), sandboxed: true });
        assert_eq!(id(11), Identity { app: Some("org.example.Scoped".into()), sandboxed: false });
        assert_eq!(id(12), Identity { app: None, sandboxed: false });
        assert_eq!(id(13).app.as_deref(), Some("org.example.Boxed"));
        assert_eq!(id(14), Identity { app: Some("org.example.Nameless".into()), sandboxed: true });
        assert_eq!(id(15), Identity { app: Some("org.example.Scoped".into()), sandboxed: true });
        // no such process: no id, and treated as sandboxed
        assert_eq!(id(99), Identity { app: None, sandboxed: true });
        let _ = fs::remove_dir_all(&proc);
    }

    #[test]
    fn front_and_background() {
        assert!(in_front(Some("0::/user.slice/app-glassine-org.x.Y-1.scope\n")));
        assert!(in_front(Some("0::/glassine-fg/app-glassine-org.x.Y-1.scope\n")));
        assert!(in_front(Some("0::/\n")));
        assert!(!in_front(Some("0::/glassine-bg/app-glassine-org.x.Y-1.scope\n")));
        assert!(!in_front(Some("0::/glassine-bg/frozen/app-glassine-org.x.Y-1.scope\n")));
        assert!(!in_front(Some("0::/glassine-bg\n")));
        // a name that only contains the group's name is not the group
        assert!(in_front(Some("0::/glassine-bgx/app-glassine-org.x.Y-1.scope\n")));
        assert!(in_front(Some("0::/not-glassine-bg/app-glassine-org.x.Y-1.scope\n")));
        // v1 hierarchies: any line counts
        assert!(!in_front(Some("12:cpu:/glassine-bg/x\n0::/user.slice\n")));
        // unreadable: the stricter answer
        assert!(!in_front(None));
    }
}
