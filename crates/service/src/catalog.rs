// SPDX-License-Identifier: GPL-2.0-or-later
//! The model catalog (docs/model-install.md): the models the service can install, read from the
//! JSON files shipped with the system and from the directories where more can be added. An
//! entry names a model's licence, its files with their sizes and checksums, the architectures it
//! suits and what is done to the files after they are fetched. The service picks the entry for
//! the architecture it runs on.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub const FORMAT: u64 = 1;

/// What is done to the files after they are fetched and checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Post {
    /// the file with the role `mmproj` is split into the three encoder files (`gguf::PARTS`)
    SplitMmproj,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// the language model: becomes `text_model`
    Text,
    /// the combined multimodal projector, split by `Post::SplitMmproj`
    Mmproj,
    /// any other file the manifest template names itself
    Other,
}

#[derive(Clone, Debug)]
pub struct File {
    /// the name it is stored under in the model's directory
    pub name: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub role: Role,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub name: String,
    /// among the entries of one architecture the highest rank is the one on offer
    pub rank: i64,
    pub arch: Vec<String>,
    pub source_name: String,
    pub source_url: String,
    pub license_name: String,
    pub license_url: String,
    pub license_summary: String,
    pub files: Vec<File>,
    pub post: Vec<Post>,
    /// the manifest the engine reads (docs/engine.md), with the paths of the files relative to
    /// the entry's directory; the installer adds what is machine-specific
    pub manifest: Map<String, Value>,
    /// where the entry came from (a file of the catalog), for messages
    pub origin: PathBuf,
}

impl Entry {
    pub fn download_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// What the installed model takes: the downloads, the combined projector replaced by its
    /// parts (the same bytes, give or take their headers).
    pub fn disk_bytes(&self) -> u64 {
        self.download_bytes()
    }

    /// The most the installation takes at one moment: the downloads, and while the projector is
    /// being split its parts beside it.
    pub fn peak_bytes(&self) -> u64 {
        let extra = if self.post.contains(&Post::SplitMmproj) {
            self.files.iter().filter(|f| f.role == Role::Mmproj).map(|f| f.size).sum()
        } else {
            0
        };
        self.download_bytes() + extra
    }

    pub fn suits(&self, arch: &str) -> bool {
        self.arch.iter().any(|a| a == "*" || a == arch)
    }

    /// What an app and the person see before agreeing (FR-028).
    pub fn offer(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "download_bytes": self.download_bytes(),
            "disk_bytes": self.disk_bytes(),
            "source": {"name": self.source_name, "url": self.source_url},
            "license": {"name": self.license_name, "url": self.license_url, "summary": self.license_summary},
        })
    }
}

/// Whether an address may be fetched: HTTPS, and in test builds plain HTTP to this machine.
pub fn url_allowed(u: &str) -> bool {
    if u.starts_with("https://") && u.len() > 8 && !u.contains(char::is_whitespace) {
        return true;
    }
    cfg!(any(test, feature = "test-hooks")) && u.starts_with("http://127.0.0.1:")
}

fn safe_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 100
        && !n.starts_with('.')
        && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn str_of<'a>(o: &'a Value, k: &str) -> Result<&'a str, String> {
    o.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).ok_or_else(|| format!("{k}: a text is needed"))
}

fn parse_entry(v: &Value, origin: &Path) -> Result<Entry, String> {
    let id = str_of(v, "id")?;
    if !safe_name(id) {
        return Err(format!("id {id}: letters, digits, . _ - only"));
    }
    let ctx = |e: String| format!("{id}: {e}");
    let arch: Vec<String> = v
        .get("arch")
        .and_then(|a| a.as_array())
        .filter(|a| !a.is_empty())
        .and_then(|a| a.iter().map(|x| x.as_str().map(str::to_string)).collect())
        .ok_or_else(|| ctx("arch: a list of architectures (x86_64, aarch64, *)".into()))?;
    let src = v.get("source").ok_or_else(|| ctx("source is needed".into()))?;
    let lic = v.get("license").ok_or_else(|| ctx("license is needed".into()))?;
    let license_url = str_of(lic, "url").map_err(ctx)?.to_string();
    if !url_allowed(&license_url) {
        return Err(ctx("license.url must be an https address".into()));
    }
    let source_url = str_of(src, "url").map_err(ctx)?.to_string();
    if !url_allowed(&source_url) {
        return Err(ctx("source.url must be an https address".into()));
    }
    let mut files = Vec::new();
    for f in v
        .get("files")
        .and_then(|f| f.as_array())
        .filter(|f| !f.is_empty())
        .ok_or_else(|| ctx("files: a list".into()))?
    {
        let name = str_of(f, "name").map_err(ctx)?.to_string();
        if !safe_name(&name) {
            return Err(ctx(format!("file name {name}: letters, digits, . _ - only")));
        }
        if files.iter().any(|g: &File| g.name == name) {
            return Err(ctx(format!("file {name} twice")));
        }
        let url = str_of(f, "url").map_err(ctx)?.to_string();
        if !url_allowed(&url) {
            return Err(ctx(format!("{name}: url must be an https address")));
        }
        let sha256 = str_of(f, "sha256").map_err(ctx)?.to_string();
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(ctx(format!("{name}: sha256 is 64 lower case hex digits")));
        }
        let size =
            f.get("size").and_then(|s| s.as_u64()).filter(|s| *s > 0).ok_or_else(|| ctx(format!("{name}: size")))?;
        let role = match f.get("role").and_then(|r| r.as_str()) {
            Some("text") => Role::Text,
            Some("mmproj") => Role::Mmproj,
            None | Some("other") => Role::Other,
            Some(r) => return Err(ctx(format!("{name}: unknown role {r}"))),
        };
        files.push(File { name, url, sha256, size, role });
    }
    let mut post = Vec::new();
    if let Some(p) = v.get("post") {
        for s in p.as_array().ok_or_else(|| ctx("post: a list".into()))? {
            match s.as_str() {
                Some("split-mmproj") => post.push(Post::SplitMmproj),
                other => return Err(ctx(format!("post: unknown step {other:?}"))),
            }
        }
    }
    let n_role = |r: Role| files.iter().filter(|f| f.role == r).count();
    if post.contains(&Post::SplitMmproj) && n_role(Role::Mmproj) != 1 {
        return Err(ctx("split-mmproj needs exactly one file with the role mmproj".into()));
    }
    let manifest =
        v.get("manifest").and_then(|m| m.as_object()).ok_or_else(|| ctx("manifest: an object".into()))?.clone();
    // the template names its files itself, relative; text_model is needed (docs/engine.md)
    if manifest.get("text_model").and_then(|t| t.as_str()).is_none() {
        return Err(ctx("manifest.text_model is needed".into()));
    }
    Ok(Entry {
        id: id.to_string(),
        name: str_of(v, "name").map_err(ctx)?.to_string(),
        rank: v.get("rank").and_then(|r| r.as_i64()).unwrap_or(0),
        arch,
        source_name: str_of(src, "name").map_err(ctx)?.to_string(),
        source_url,
        license_name: str_of(lic, "name").map_err(ctx)?.to_string(),
        license_url,
        license_summary: crate::tools::worded(lic, "summary", &crate::tools::language()).unwrap_or_default(),
        files,
        post,
        manifest,
        origin: origin.to_path_buf(),
    })
}

/// The entries of one catalog file's text. A file with one bad entry is refused whole, with
/// the entry's id in the message: a catalog is data a person may edit, and half a catalog is
/// worse than none.
pub fn parse(text: &str, origin: &Path) -> Result<Vec<Entry>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if v.get("format").and_then(|f| f.as_u64()) != Some(FORMAT) {
        return Err(format!("format: {FORMAT} is the only one known"));
    }
    let models = v.get("models").and_then(|m| m.as_array()).ok_or("models: a list")?;
    let mut out: Vec<Entry> = Vec::new();
    for m in models {
        let e = parse_entry(m, origin)?;
        if out.iter().any(|o| o.id == e.id) {
            return Err(format!("{}: twice in one file", e.id));
        }
        out.push(e);
    }
    Ok(out)
}

/// A catalog: the entries of every source, a later source replacing an entry of the same id.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    /// files that could not be read, with why (the service writes them to its log)
    pub problems: Vec<String>,
}

impl Catalog {
    /// `files` first, then the `*.json` files of each of `dirs`, each directory in name order.
    pub fn load(files: &[PathBuf], dirs: &[PathBuf]) -> Catalog {
        let mut all: Vec<PathBuf> = files.to_vec();
        for d in dirs {
            let Ok(rd) = std::fs::read_dir(d) else { continue };
            let mut v: Vec<PathBuf> =
                rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
            v.sort();
            all.extend(v);
        }
        let mut c = Catalog::default();
        for f in all {
            let text = match std::fs::read_to_string(&f) {
                Ok(t) => t,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    c.problems.push(format!("{}: {e}", f.display()));
                    continue;
                }
            };
            match parse(&text, &f) {
                Ok(es) => {
                    for e in es {
                        match c.entries.iter_mut().find(|o| o.id == e.id) {
                            Some(o) => *o = e,
                            None => c.entries.push(e),
                        }
                    }
                }
                Err(e) => c.problems.push(format!("{}: {e}", f.display())),
            }
        }
        c
    }

    /// The entries that suit `arch`, the one on offer first (highest rank; among equals the
    /// one that came later in the sources).
    pub fn for_arch(&self, arch: &str) -> Vec<&Entry> {
        let mut v: Vec<(usize, &Entry)> = self.entries.iter().enumerate().filter(|(_, e)| e.suits(arch)).collect();
        v.sort_by(|a, b| b.1.rank.cmp(&a.1.rank).then(b.0.cmp(&a.0)));
        v.into_iter().map(|(_, e)| e).collect()
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(c: char) -> String {
        std::iter::repeat_n(c, 64).collect()
    }

    fn entry(id: &str, arch: &str, rank: i64) -> Value {
        json!({
            "id": id, "name": format!("Model {id}"), "rank": rank, "arch": [arch],
            "source": {"name": "Somewhere", "url": "https://example.org/m"},
            "license": {"name": "Some License", "url": "https://example.org/LICENSE", "summary": "be nice"},
            "files": [
                {"name": "text.gguf", "url": "https://example.org/t.gguf", "sha256": sha('a'), "size": 1000, "role": "text"},
                {"name": "mmproj.gguf", "url": "https://example.org/p.gguf", "sha256": sha('b'), "size": 300, "role": "mmproj"}
            ],
            "post": ["split-mmproj"],
            "manifest": {"format": 1, "text_model": "text.gguf", "memory_bytes": 5}
        })
    }

    fn doc(entries: Vec<Value>) -> String {
        json!({"format": 1, "models": entries}).to_string()
    }

    #[test]
    fn an_entry_is_read_with_its_sizes() {
        let es = parse(&doc(vec![entry("a", "x86_64", 1)]), Path::new("t")).unwrap();
        let e = &es[0];
        assert_eq!(e.download_bytes(), 1300);
        assert_eq!(e.peak_bytes(), 1600);
        assert_eq!(e.post, vec![Post::SplitMmproj]);
        let o = e.offer();
        assert_eq!(o["license"]["url"], "https://example.org/LICENSE");
        assert_eq!(o["download_bytes"], 1300);
    }

    #[test]
    fn bad_entries_are_refused_with_the_reason() {
        let mut e = entry("a", "x86_64", 1);
        e["files"][0]["sha256"] = json!("xyz");
        assert!(parse(&doc(vec![e]), Path::new("t")).unwrap_err().contains("sha256"));
        let mut e = entry("a", "x86_64", 1);
        e["files"][0]["url"] = json!("http://example.org/plain");
        assert!(parse(&doc(vec![e]), Path::new("t")).unwrap_err().contains("https"));
        let mut e = entry("a", "x86_64", 1);
        e["files"][0]["name"] = json!("../evil");
        assert!(parse(&doc(vec![e]), Path::new("t")).is_err());
        let mut e = entry("a", "x86_64", 1);
        e["post"] = json!(["rm-rf"]);
        assert!(parse(&doc(vec![e]), Path::new("t")).unwrap_err().contains("unknown step"));
        let mut e = entry("a", "x86_64", 1);
        e["files"][1]["role"] = json!("other");
        assert!(parse(&doc(vec![e]), Path::new("t")).unwrap_err().contains("mmproj"));
        assert!(parse(&doc(vec![entry("a", "x86_64", 1), entry("a", "x86_64", 1)]), Path::new("t")).is_err());
        assert!(parse("{\"format\": 2, \"models\": []}", Path::new("t")).is_err());
        assert!(parse("not json", Path::new("t")).is_err());
    }

    #[test]
    fn the_entry_for_the_architecture_is_the_highest_rank() {
        let t = std::env::temp_dir().join(format!("catalog-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("extra")).unwrap();
        std::fs::write(
            t.join("models.json"),
            doc(vec![entry("x1", "x86_64", 10), entry("x2", "x86_64", 5), entry("arm", "aarch64", 10)]),
        )
        .unwrap();
        // the person's own catalog: a better model for aarch64, and a replacement for x2
        std::fs::write(t.join("extra/own.json"), doc(vec![entry("own", "aarch64", 20), entry("x2", "x86_64", 50)]))
            .unwrap();
        std::fs::write(t.join("extra/broken.json"), "{").unwrap();
        let c = Catalog::load(&[t.join("models.json"), t.join("missing.json")], &[t.join("extra"), t.join("nodir")]);
        assert_eq!(c.problems.len(), 1, "{:?}", c.problems);
        let ids = |a: &str| c.for_arch(a).iter().map(|e| e.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids("x86_64"), ["x2", "x1"]);
        assert_eq!(ids("aarch64"), ["own", "arm"]);
        assert!(ids("riscv64").is_empty());
        assert_eq!(c.get("x2").unwrap().rank, 50);
        let _ = std::fs::remove_dir_all(&t);
    }

    /// The catalog the system ships parses, and has an entry for each architecture we ship for.
    #[test]
    fn the_shipped_catalog_is_valid() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/models.json");
        let c = Catalog::load(&[p], &[]);
        assert!(c.problems.is_empty(), "{:?}", c.problems);
        for arch in ["x86_64", "aarch64"] {
            let e = c.for_arch(arch);
            assert!(!e.is_empty(), "no entry for {arch}");
            // everything a person must see before agreeing is there
            assert!(e[0].license_url.starts_with("https://") && !e[0].license_summary.is_empty());
            assert!(e[0].license_url.contains("/resolve/"), "pinned to a revision");
            for f in &e[0].files {
                assert!(f.url.contains("/resolve/"), "{} is pinned to a revision", f.name);
            }
        }
    }
}
