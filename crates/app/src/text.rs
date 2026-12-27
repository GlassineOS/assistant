// SPDX-License-Identifier: GPL-2.0-or-later
//! The words of the interface in the device's language (spec 002 FR-009). The source text is
//! English and is the key; the catalogues are gettext's (.mo), made from po/ by tools/i18n, which
//! finds the texts by the macros' names:
//!
//!   tr!("Not connected")                      -> &'static str
//!   tr!("Forget {name}?", name = d.name)      -> String; only {name}, a format goes into the value
//!
//! What a person or another program named is never passed to these.
use std::collections::HashMap;
use std::sync::RwLock;

type Words = HashMap<&'static str, &'static str>;
static WORDS: RwLock<Option<&'static Words>> = RwLock::new(None);
static LANG: RwLock<String> = RwLock::new(String::new());

macro_rules! tr {
    ($s:literal) => { $crate::text::tr($s) };
    ($s:literal, $($k:ident = $v:expr),+ $(,)?) => { $crate::text::fill($crate::text::tr($s), &[$((stringify!($k), &$v as &dyn std::fmt::Display)),+]) };
}

fn look(key: &str) -> Option<&'static str> {
    WORDS.read().ok()?.and_then(|w| w.get(key).copied())
}

/// the text in the device's language, or itself
pub fn tr(s: &'static str) -> &'static str {
    look(s).unwrap_or(s)
}

/// puts the values in, once: a value with braces in it stays as it is
pub fn fill(s: &str, vals: &[(&str, &dyn std::fmt::Display)]) -> String {
    let (mut out, mut rest) = (String::with_capacity(s.len() + 16), s);
    while let Some(i) = rest.find('{') {
        out += &rest[..i];
        rest = &rest[i..];
        let end = rest.find('}').unwrap_or(rest.len() - 1);
        match vals.iter().find(|v| v.0 == &rest[1..end.max(1)]) {
            Some(v) => out += &v.1.to_string(),
            None => out += &rest[..=end],
        }
        rest = &rest[end + 1..];
    }
    out + rest
}

/// the language in use: "de"; "en" also where there is no catalogue
pub fn language() -> String {
    LANG.read().map(|l| l.clone()).ok().filter(|l| !l.is_empty()).unwrap_or("en".into())
}
pub fn german() -> bool {
    language() == "de"
}

/// a number as the language writes it
pub fn number(v: f64, digits: usize) -> String {
    let s = format!("{v:.digits$}");
    if german() {
        s.replace('.', ",")
    } else {
        s
    }
}

/// a gettext catalogue's texts; None: not one, or damaged
fn parse(b: &'static [u8]) -> Option<Words> {
    let at = |o: usize| Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?) as usize);
    let text = |table: usize, i: usize| {
        let (l, o) = (at(table + i * 8)?, at(table + i * 8 + 4)?);
        std::str::from_utf8(b.get(o..o.checked_add(l)?)?).ok()
    };
    if at(0)? != 0x950412de {
        return None;
    }
    let (n, from, to) = (at(8)?, at(12)?, at(16)?);
    let mut w = Words::new();
    for i in 0..n.min(b.len() / 8) {
        let (k, v) = (text(from, i)?, text(to, i)?);
        if !k.is_empty() && !v.is_empty() {
            w.insert(k, v);
        }
    }
    Some(w)
}

fn dir() -> String {
    std::env::var("GLASSINE_LOCALEDIR").unwrap_or("/usr/share/locale".into())
}

fn file(lang: &str) -> String {
    format!("{}/{lang}/LC_MESSAGES/glassine-assistant.mo", dir())
}
/// "de" of "de_DE.UTF-8" and "de-AT"
fn short(lang: &str) -> &str {
    lang.split(['_', '-', '.', '@']).next().unwrap_or("")
}

/// from now on the texts are in this language, as far as there is a catalogue
pub fn set(lang: &str) {
    let l = short(lang);
    let ok = !l.is_empty() && l.bytes().all(|b| b.is_ascii_lowercase());
    // (kept for the program's life: the texts are handed out as 'static, and a change is rare)
    let words = if ok && l != "en" { std::fs::read(file(l)).ok().and_then(|b| parse(b.leak())) } else { None };
    if let (Ok(mut w), Ok(mut n)) = (WORDS.write(), LANG.write()) {
        *n = if words.is_some() { l.into() } else { "en".into() };
        *w = words.map(|w| &*Box::leak(Box::new(w)));
    }
}

/// the language of the session's environment
pub fn init() {
    let v = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().filter_map(|k| std::env::var(k).ok()).find(|v| !v.is_empty());
    set(&v.unwrap_or_default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_go_in_once() {
        assert_eq!(fill("{a} of {b}", &[("a", &"{b}"), ("b", &2)]), "{b} of 2");
        assert_eq!((fill("{x} {", &[]), fill("ü{a}", &[("a", &1)])), ("{x} {".into(), "ü1".into()));
        assert_eq!((tr!("Hi {who}", who = "you"), tr!("Off")), ("Hi you".into(), "Off"));
    }

    fn mo(l: &[(&str, &str)]) -> Vec<u8> {
        let (mut head, mut a, mut z, mut data) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let base = 28 + l.len() * 16;
        for (t, i) in [(&mut a, 0), (&mut z, 1)] {
            for p in l {
                let s = if i == 0 { p.0 } else { p.1 };
                t.extend([s.len() as u32, (base + data.len()) as u32]);
                data.extend([s.as_bytes(), b"\0"].concat());
            }
        }
        head.extend([0x950412deu32, 0, l.len() as u32, 28, 28 + l.len() as u32 * 8, 0, 0]);
        [head, a, z].concat().iter().flat_map(|v| v.to_le_bytes()).chain(data).collect()
    }

    #[test]
    fn a_catalogue_is_read_and_a_damaged_one_is_none() {
        let good = mo(&[("", "head"), ("Off", "Aus"), ("On", "Ein"), ("Empty", "")]);
        let w = parse(good.clone().leak()).unwrap();
        assert_eq!((w["Off"], w["On"], w.len()), ("Aus", "Ein", 2));
        for cut in 0..good.len() {
            parse(good[..cut].to_vec().leak());
        }
        assert!(parse(b"not a catalogue at all, but long enough").is_none());
    }
}
