// SPDX-License-Identifier: GPL-2.0-or-later
//! The kept conversations (spec 002 FR-007, FR-008): one file per conversation in the person's
//! own data (`$XDG_DATA_HOME/glassine/assistant/conversations`), readable by the person only.
//! Deleting one removes its file: nothing else of it is written anywhere.

use crate::chat::{Chat, Turn};
use crate::media::{Thumb, THUMB_PX};
use crate::tools::Call;
use glassine_assistant_client::b64;
use serde_json::{json, Value};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The longest title made from a question, in characters.
const TITLE_CHARS: usize = 60;

/// What the list shows of a conversation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Head {
    pub id: String,
    pub title: String,
    /// unix seconds of the last answer
    pub updated: i64,
    /// the tool providers that are on in it
    pub tools: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Store {
    dir: PathBuf,
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// A title for a conversation: the start of its first question.
pub fn title_of(chat: &Chat) -> String {
    let q = chat.turns.iter().map(|t| t.question.trim()).find(|q| !q.is_empty()).unwrap_or(tr!("Image"));
    short(q)
}

/// One line, cut at a word.
pub fn short(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= TITLE_CHARS {
        return s;
    }
    let cut: String = s.chars().take(TITLE_CHARS).collect();
    let at = cut.rfind(' ').filter(|i| *i > cut.len() / 2).unwrap_or(cut.len());
    format!("{}…", cut[..at].trim_end())
}

/// Only what this app named itself is a conversation (and no id can leave the folder).
fn valid(id: &str) -> bool {
    !id.is_empty() && id.len() <= 24 && id.bytes().all(|b| b.is_ascii_digit())
}

/// The strings of a JSON list.
pub fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect()
}

fn turn_json(t: &Turn) -> Value {
    json!({
        "question": t.question,
        "answer": t.answer,
        "note": t.note,
        "spoken": t.spoken,
        "tools": t.calls.iter().map(Call::json).collect::<Vec<_>>(),
        "images": t.images.iter().map(|i| json!({"w": i.w, "h": i.h, "grey": b64::encode(&i.grey)})).collect::<Vec<_>>(),
    })
}

fn thumb_of(v: &Value) -> Option<Thumb> {
    let (w, h) = (v["w"].as_u64()?, v["h"].as_u64()?);
    let grey = b64::decode(v["grey"].as_str()?)?;
    let max = THUMB_PX as u64;
    (w > 0 && h > 0 && w <= max && h <= max && grey.len() as u64 == w * h).then(|| Thumb::new(w as u32, h as u32, grey))
}

fn turn_of(v: &Value) -> Turn {
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let answer = s("answer");
    Turn {
        question: s("question"),
        images: v["images"].as_array().map(|a| a.iter().filter_map(thumb_of).collect()).unwrap_or_default(),
        spoken: v["spoken"].as_bool().unwrap_or(false),
        calls: v["tools"].as_array().map(|a| a.iter().filter_map(Call::of_json).collect()).unwrap_or_default(),
        shown: answer.len(),
        answer,
        finished: true,
        note: v["note"].as_str().map(str::to_string),
        error: None,
    }
}

impl Store {
    pub fn at(dir: &Path) -> Store {
        Store { dir: dir.to_path_buf() }
    }

    /// The person's store; `None` without a home.
    pub fn open() -> Option<Store> {
        let data = std::env::var_os("XDG_DATA_HOME")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
        Some(Store::at(&data.join("glassine/assistant/conversations")))
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    /// A name no conversation has yet.
    pub fn new_id(&self) -> String {
        let mut n = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
        while self.path(&n.to_string()).exists() {
            n += 1;
        }
        n.to_string()
    }

    fn read(&self, id: &str) -> Option<(Head, Value)> {
        if !valid(id) {
            return None;
        }
        let v: Value = serde_json::from_str(&std::fs::read_to_string(self.path(id)).ok()?).ok()?;
        let title = v["title"].as_str()?.to_string();
        v["turns"].as_array()?;
        let tools = strings(&v["tools"]);
        Some((Head { id: id.to_string(), title, updated: v["updated"].as_i64().unwrap_or(0), tools }, v))
    }

    /// Every conversation, the latest first. A file that can't be read is left out.
    pub fn list(&self) -> Vec<Head> {
        let mut l: Vec<Head> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                self.read(name.strip_suffix(".json")?).map(|(h, _)| h)
            })
            .collect();
        l.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| b.id.cmp(&a.id)));
        l
    }

    pub fn load(&self, id: &str) -> Option<(Head, Chat)> {
        let (head, v) = self.read(id)?;
        let turns = v["turns"].as_array()?.iter().map(turn_of).collect();
        Some((head, Chat { turns, ..Chat::default() }))
    }

    /// Keeps the conversation: its finished turns, without the questions that failed. The file is
    /// replaced as a whole, so a power loss leaves the old or the new one.
    pub fn save(&self, head: &Head, chat: &Chat) -> std::io::Result<()> {
        let turns: Vec<Value> = kept(chat).map(turn_json).collect();
        let v =
            json!({"version": 1, "title": head.title, "updated": head.updated, "tools": head.tools, "turns": turns});
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.dir)?;
        let tmp = self.dir.join(format!("{}.tmp", head.id));
        let write = || {
            let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
            f.write_all(v.to_string().as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, self.path(&head.id))
        };
        write().inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }

    pub fn delete(&self, id: &str) -> std::io::Result<()> {
        if !valid(id) {
            return Ok(());
        }
        let _ = std::fs::remove_file(self.dir.join(format!("{id}.tmp")));
        match std::fs::remove_file(self.path(id)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    }

    /// Deletes every conversation, also those that can't be read, and nothing else that may be in
    /// the folder.
    pub fn delete_all(&self) -> std::io::Result<()> {
        let mut r = Ok(());
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix(".json").or_else(|| name.strip_suffix(".tmp"));
            if id.is_some_and(valid) {
                if let Err(e) = std::fs::remove_file(e.path()) {
                    r = Err(e);
                }
            }
        }
        r
    }
}

/// The turns of a conversation that are kept.
pub fn kept(chat: &Chat) -> impl Iterator<Item = &Turn> {
    chat.turns.iter().filter(|t| t.finished && t.error.is_none())
}

/// What was said, for the service to go on with (docs/service.md, Conversations).
pub fn history(chat: &Chat) -> Vec<(String, String)> {
    kept(chat)
        .filter(|t| !t.answer.trim().is_empty())
        .map(|t| (t.question.clone(), t.answer.trim().to_string()))
        .collect()
}

/// When a conversation last went on, short: the time today, else the day.
pub fn when(t: i64, now: i64) -> String {
    let tm = |t: i64| {
        let t = t as _;
        // SAFETY: both pointers are valid for the call; a failure leaves the zeroed value
        unsafe {
            let mut out: libc::tm = std::mem::zeroed();
            libc::localtime_r(&t, &mut out);
            out
        }
    };
    let m = [
        tr!("Jan"),
        tr!("Feb"),
        tr!("Mar"),
        tr!("Apr"),
        tr!("May"),
        tr!("Jun"),
        tr!("Jul"),
        tr!("Aug"),
        tr!("Sep"),
        tr!("Oct"),
        tr!("Nov"),
        tr!("Dec"),
    ];
    let (a, b) = (tm(t), tm(now));
    let day = tr!("{day} {month}", day = a.tm_mday, month = m[a.tm_mon.clamp(0, 11) as usize]);
    if a.tm_year != b.tm_year {
        format!("{day} {}", 1900 + a.tm_year)
    } else if a.tm_yday != b.tm_yday {
        day
    } else {
        format!("{:02}:{:02}", a.tm_hour, a.tm_min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn store(name: &str) -> (Store, PathBuf) {
        let d = std::env::temp_dir().join(format!("gaa-store-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        (Store::at(&d.join("conversations")), d)
    }

    fn chat(q: &str, a: &str) -> Chat {
        let mut c = Chat::default();
        c.ask_with(q, vec![Thumb::new(2, 1, vec![7, 9])]);
        c.push_text(a);
        c.finish("finished");
        c
    }

    fn head(id: &str, title: &str, updated: i64) -> Head {
        Head { id: id.into(), title: title.into(), updated, tools: vec!["org.example.T".into()] }
    }

    #[test]
    fn a_kept_conversation_comes_back_as_it_was() {
        let (s, d) = store("back");
        assert!(s.list().is_empty() && !d.exists(), "looking writes nothing");
        let mut c = chat("Grüße?", "Hallo du. ");
        c.ask("and now this fails");
        c.fail("no");
        s.save(&head("12", "Grüße?", 5), &c).unwrap();
        let (h, b) = s.load("12").unwrap();
        assert_eq!((h.title.as_str(), h.updated), ("Grüße?", 5));
        assert_eq!(b.turns.len(), 1, "a failed question is not kept");
        let t = &b.turns[0];
        assert_eq!((t.question.as_str(), t.answer.as_str(), t.shown), ("Grüße?", "Hallo du. ", "Hallo du. ".len()));
        assert!(t.finished && !b.busy() && b.readable(0).is_some());
        assert_eq!((t.images[0].w, t.images[0].grey.as_slice()), (2, &[7u8, 9][..]));
        assert_eq!(history(&b), [("Grüße?".to_string(), "Hallo du.".to_string())]);
        // for the person only
        let mode = |p: PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(s.path("12")), mode(s.dir.clone())), (0o600, 0o700));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn deleted_leaves_nothing() {
        let (s, d) = store("gone");
        for (i, t) in [("1", 10), ("2", 30), ("3", 20)] {
            s.save(&head(i, i, t), &chat("secret words", "more")).unwrap();
        }
        assert_eq!(s.list().iter().map(|h| h.id.as_str()).collect::<Vec<_>>(), ["2", "3", "1"], "the latest first");
        s.delete("2").unwrap();
        s.delete("2").unwrap();
        assert!(s.load("2").is_none() && s.list().len() == 2);
        // a half-written and a broken one go too, a file of someone else stays
        std::fs::write(s.dir.join("4.tmp"), "secret").unwrap();
        std::fs::write(s.dir.join("5.json"), "{broken").unwrap();
        std::fs::write(s.dir.join("notes.txt"), "mine").unwrap();
        assert_eq!(s.list().len(), 2, "the broken one is not listed");
        s.delete_all().unwrap();
        let left: Vec<_> = std::fs::read_dir(&s.dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["notes.txt"]);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn an_id_can_not_leave_the_folder() {
        let (s, d) = store("ids");
        std::fs::create_dir_all(&s.dir).unwrap();
        std::fs::write(d.join("x.json"), r#"{"title":"t","turns":[]}"#).unwrap();
        assert!(s.load("../x").is_none());
        s.delete("../x").unwrap();
        assert!(d.join("x.json").exists());
        let a = s.new_id();
        s.save(&head(&a, "t", 1), &Chat::default()).unwrap();
        assert_ne!(s.new_id(), a);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn titles_are_short_lines() {
        assert_eq!(title_of(&chat("  What is\nthis? ", "x")), "What is this?");
        assert_eq!(title_of(&Chat::default()), "Image");
        let t = short(&"word ".repeat(40));
        assert!(t.chars().count() <= TITLE_CHARS + 1 && t.ends_with("word…"), "{t}");
        assert!(short(&"ß".repeat(200)).chars().count() == TITLE_CHARS + 1);
    }

    #[test]
    fn the_time_is_short() {
        let now = 1_780_000_000;
        assert_eq!(when(now, now).len(), 5);
        assert!(when(now - 5 * 86400, now).split(' ').count() == 2);
        assert!(when(now - 500 * 86400, now).ends_with("2025"));
    }
}
