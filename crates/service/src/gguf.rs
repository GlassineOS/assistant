// SPDX-License-Identifier: GPL-2.0-or-later
//! A small GGUF reader and writer, for one job: splitting a multimodal projector file into the
//! three encoder files the engine takes (docs/model-install.md, "The split").
//!
//! Nothing here understands tensor data. A file is read as its header (the key/value pairs, kept
//! as the bytes they were written in, and the tensor table) and the data region; a split copies
//! the key/value set with a few boolean values changed and a subset of the tensors, each at the
//! next aligned offset. What is copied is the stored bytes, so a split never changes a weight.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

const MAGIC: &[u8; 4] = b"GGUF";
const DEFAULT_ALIGNMENT: u64 = 32;
/// Limits against files that are not what they say (the reader allocates from these counts).
const MAX_KV: u64 = 1 << 16;
const MAX_TENSORS: u64 = 1 << 20;
const MAX_STRING: u64 = 1 << 24;
const MAX_DIMS: u32 = 8;

const T_UINT8: u32 = 0;
const T_INT8: u32 = 1;
const T_UINT16: u32 = 2;
const T_INT16: u32 = 3;
const T_UINT32: u32 = 4;
const T_INT32: u32 = 5;
const T_FLOAT32: u32 = 6;
pub const T_BOOL: u32 = 7;
const T_STRING: u32 = 8;
const T_ARRAY: u32 = 9;
const T_UINT64: u32 = 10;
const T_INT64: u32 = 11;
const T_FLOAT64: u32 = 12;

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// One key/value pair; `value` is the bytes of the value as stored (without the type).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kv {
    pub key: String,
    pub ty: u32,
    pub value: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tensor {
    pub name: String,
    /// the dimension count, dimensions, ggml type and offset, as stored
    pub dims: Vec<u64>,
    pub ggml_type: u32,
    /// offset in the data region
    pub offset: u64,
}

/// A file's header: everything but the tensor data.
#[derive(Clone, Debug)]
pub struct Header {
    pub version: u32,
    pub kvs: Vec<Kv>,
    pub tensors: Vec<Tensor>,
    pub alignment: u64,
    /// where the data region starts in the file
    pub data_start: u64,
}

struct Counting<R> {
    r: R,
    pos: u64,
}

impl<R: Read> Counting<R> {
    fn bytes(&mut self, n: u64) -> io::Result<Vec<u8>> {
        if n > MAX_STRING {
            return Err(bad("a value is too long"));
        }
        let mut v = vec![0u8; n as usize];
        self.r.read_exact(&mut v)?;
        self.pos += n;
        Ok(v)
    }
    fn u32(&mut self) -> io::Result<u32> {
        let mut b = [0u8; 4];
        self.r.read_exact(&mut b)?;
        self.pos += 4;
        Ok(u32::from_le_bytes(b))
    }
    fn u64(&mut self) -> io::Result<u64> {
        let mut b = [0u8; 8];
        self.r.read_exact(&mut b)?;
        self.pos += 8;
        Ok(u64::from_le_bytes(b))
    }
    fn string(&mut self) -> io::Result<String> {
        let n = self.u64()?;
        String::from_utf8(self.bytes(n)?).map_err(|_| bad("a name is not text"))
    }
    /// A value of type `ty`, as the bytes it was stored in.
    fn value(&mut self, ty: u32, out: &mut Vec<u8>, depth: u32) -> io::Result<()> {
        let fixed = |ty: u32| -> Option<u64> {
            Some(match ty {
                T_UINT8 | T_INT8 | T_BOOL => 1,
                T_UINT16 | T_INT16 => 2,
                T_UINT32 | T_INT32 | T_FLOAT32 => 4,
                T_UINT64 | T_INT64 | T_FLOAT64 => 8,
                _ => return None,
            })
        };
        if let Some(n) = fixed(ty) {
            out.extend(self.bytes(n)?);
            return Ok(());
        }
        match ty {
            T_STRING => {
                let n = self.u64()?;
                out.extend(n.to_le_bytes());
                out.extend(self.bytes(n)?);
            }
            T_ARRAY => {
                if depth > 2 {
                    return Err(bad("arrays nest too deep"));
                }
                let et = self.u32()?;
                let n = self.u64()?;
                if n > MAX_STRING {
                    return Err(bad("an array is too long"));
                }
                out.extend(et.to_le_bytes());
                out.extend(n.to_le_bytes());
                if let Some(sz) = fixed(et) {
                    out.extend(self.bytes(sz * n)?);
                } else {
                    for _ in 0..n {
                        self.value(et, out, depth + 1)?;
                    }
                }
            }
            _ => return Err(bad(format!("unknown value type {ty}"))),
        }
        Ok(())
    }
}

impl Header {
    pub fn read<R: Read>(r: R) -> io::Result<Header> {
        let mut c = Counting { r, pos: 0 };
        if c.bytes(4)? != MAGIC {
            return Err(bad("not a GGUF file"));
        }
        let version = c.u32()?;
        if !(2..=3).contains(&version) {
            return Err(bad(format!("GGUF version {version} is not supported")));
        }
        let n_tensors = c.u64()?;
        let n_kv = c.u64()?;
        if n_tensors > MAX_TENSORS || n_kv > MAX_KV {
            return Err(bad("the header counts are not plausible"));
        }
        let mut kvs = Vec::new();
        for _ in 0..n_kv {
            let key = c.string()?;
            let ty = c.u32()?;
            let mut value = Vec::new();
            c.value(ty, &mut value, 0)?;
            kvs.push(Kv { key, ty, value });
        }
        let mut tensors = Vec::new();
        for _ in 0..n_tensors {
            let name = c.string()?;
            let nd = c.u32()?;
            if nd > MAX_DIMS {
                return Err(bad("a tensor has too many dimensions"));
            }
            let mut dims = Vec::new();
            for _ in 0..nd {
                dims.push(c.u64()?);
            }
            let ggml_type = c.u32()?;
            let offset = c.u64()?;
            tensors.push(Tensor { name, dims, ggml_type, offset });
        }
        let alignment = kvs
            .iter()
            .find(|k| k.key == "general.alignment" && k.ty == T_UINT32 && k.value.len() == 4)
            .map(|k| u32::from_le_bytes([k.value[0], k.value[1], k.value[2], k.value[3]]) as u64)
            .unwrap_or(DEFAULT_ALIGNMENT);
        if alignment == 0 || !alignment.is_power_of_two() {
            return Err(bad("the alignment is not a power of two"));
        }
        let data_start = c.pos.div_ceil(alignment) * alignment;
        Ok(Header { version, kvs, tensors, alignment, data_start })
    }

    pub fn kv(&self, key: &str) -> Option<&Kv> {
        self.kvs.iter().find(|k| k.key == key)
    }

    /// The bytes of the header as a file starts with them, padded to the alignment.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut o = Vec::new();
        o.extend(MAGIC);
        o.extend(self.version.to_le_bytes());
        o.extend((self.tensors.len() as u64).to_le_bytes());
        o.extend((self.kvs.len() as u64).to_le_bytes());
        let string = |o: &mut Vec<u8>, s: &str| {
            o.extend((s.len() as u64).to_le_bytes());
            o.extend(s.as_bytes());
        };
        for k in &self.kvs {
            string(&mut o, &k.key);
            o.extend(k.ty.to_le_bytes());
            o.extend(&k.value);
        }
        for t in &self.tensors {
            string(&mut o, &t.name);
            o.extend((t.dims.len() as u32).to_le_bytes());
            for d in &t.dims {
                o.extend(d.to_le_bytes());
            }
            o.extend(t.ggml_type.to_le_bytes());
            o.extend(t.offset.to_le_bytes());
        }
        let padded = (o.len() as u64).div_ceil(self.alignment) * self.alignment;
        o.resize(padded as usize, 0);
        o
    }
}

/// What a part of a split is: which tensors it takes, and which of the file's `clip.has_*`
/// flags are true in it.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    pub name: &'static str,
    /// the flag that is true in this part (the other flags of `FLAGS` become false)
    pub flag: &'static str,
    take: fn(&str) -> bool,
}

/// The flags a part sets: one true, the rest false.
pub const FLAGS: [&str; 3] = ["clip.has_vision_encoder", "clip.has_audio_encoder", "clip.has_gen_audio_encoder"];

/// The three encoders of the LFM3 projector file, by tensor name (`v.*` and the vision
/// projector `mm.*`; `a.*` and the audio projector `mm.a.*`; the speech decoder `a.gen.*`).
pub const PARTS: [Part; 3] = [
    Part {
        name: "vision",
        flag: FLAGS[0],
        take: |n| n.starts_with("v.") || (n.starts_with("mm.") && !n.starts_with("mm.a.")),
    },
    Part {
        name: "audio_in",
        flag: FLAGS[1],
        take: |n| (n.starts_with("a.") && !n.starts_with("a.gen.")) || n.starts_with("mm.a."),
    },
    Part { name: "speech_out", flag: FLAGS[2], take: |n| n.starts_with("a.gen.") },
];

impl Part {
    pub fn takes(&self, tensor: &str) -> bool {
        (self.take)(tensor)
    }
}

/// Checks that every tensor of `h` belongs to exactly one part and every part has tensors:
/// a file that does not split by this rule is refused rather than split wrongly.
pub fn check_splittable(h: &Header) -> io::Result<()> {
    for t in &h.tensors {
        let n = PARTS.iter().filter(|p| p.takes(&t.name)).count();
        if n != 1 {
            return Err(bad(format!("tensor {} belongs to {n} parts", t.name)));
        }
    }
    for p in PARTS {
        if !h.tensors.iter().any(|t| p.takes(&t.name)) {
            return Err(bad(format!("the file has no tensors for {}", p.name)));
        }
    }
    for f in FLAGS {
        match h.kv(f) {
            Some(k) if k.ty == T_BOOL && k.value.len() == 1 => {}
            _ => return Err(bad(format!("the file has no flag {f}"))),
        }
    }
    Ok(())
}

/// Writes the part `part` of the file `src` (already read as `h`) to `dst`. Returns the bytes
/// written. `cancel` is polled between chunks.
pub fn write_part(src: &Path, h: &Header, part: &Part, dst: &Path, cancel: &dyn Fn() -> bool) -> io::Result<u64> {
    let file_len = std::fs::metadata(src)?.len();
    // each tensor's stored span: up to the next tensor's offset (the padding included)
    let mut order: Vec<usize> = (0..h.tensors.len()).collect();
    order.sort_by_key(|i| h.tensors[*i].offset);
    let data_len = file_len.checked_sub(h.data_start).ok_or_else(|| bad("the file ends inside its header"))?;
    let mut span = vec![0u64; h.tensors.len()];
    for (k, i) in order.iter().enumerate() {
        let end = order.get(k + 1).map_or(data_len, |j| h.tensors[*j].offset);
        span[*i] = end.checked_sub(h.tensors[*i].offset).ok_or_else(|| bad("tensors overlap"))?;
        if h.tensors[*i].offset + span[*i] > data_len {
            return Err(bad("a tensor reaches past the end of the file"));
        }
    }
    let mut out =
        Header { version: h.version, kvs: h.kvs.clone(), tensors: Vec::new(), alignment: h.alignment, data_start: 0 };
    for kv in &mut out.kvs {
        if FLAGS.contains(&kv.key.as_str()) && kv.ty == T_BOOL && kv.value.len() == 1 {
            kv.value[0] = (kv.key == part.flag) as u8;
        }
    }
    let mut taken = Vec::new();
    let mut next = 0u64;
    for i in &order {
        let t = &h.tensors[*i];
        if part.takes(&t.name) {
            taken.push((*i, next));
            next += span[*i].div_ceil(h.alignment) * h.alignment;
        }
    }
    // the table keeps the source's order of tensors
    let mut by_src = taken.clone();
    by_src.sort_by_key(|(i, _)| *i);
    for (i, off) in &by_src {
        let t = &h.tensors[*i];
        out.tensors.push(Tensor { name: t.name.clone(), dims: t.dims.clone(), ggml_type: t.ggml_type, offset: *off });
    }
    let mut r = BufReader::with_capacity(1 << 20, File::open(src)?);
    let mut w = BufWriter::with_capacity(1 << 20, File::create(dst)?);
    let head = out.to_bytes();
    w.write_all(&head)?;
    let mut written = head.len() as u64;
    let mut buf = vec![0u8; 1 << 20];
    for (i, off) in &taken {
        debug_assert_eq!(written, head.len() as u64 + off);
        r.seek(SeekFrom::Start(h.data_start + h.tensors[*i].offset))?;
        let mut left = span[*i];
        while left > 0 {
            if cancel() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            let n = left.min(buf.len() as u64) as usize;
            r.read_exact(&mut buf[..n])?;
            w.write_all(&buf[..n])?;
            left -= n as u64;
            written += n as u64;
        }
        let pad = span[*i].div_ceil(h.alignment) * h.alignment - span[*i];
        if pad > 0 {
            w.write_all(&vec![0u8; pad as usize])?;
            written += pad;
        }
    }
    w.flush()?;
    w.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    Ok(written)
}

/// Splits `src` into the three parts, named `<dir>/mm-<part>.gguf`. Returns the paths.
pub fn split_mmproj(
    src: &Path,
    dir: &Path,
    cancel: &dyn Fn() -> bool,
) -> io::Result<Vec<(String, std::path::PathBuf)>> {
    let h = Header::read(BufReader::new(File::open(src)?))?;
    check_splittable(&h)?;
    let mut out = Vec::new();
    for p in PARTS {
        let path = dir.join(format!("mm-{}.gguf", p.name));
        write_part(src, &h, &p, &path, cancel)?;
        out.push((p.name.to_string(), path));
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    fn kv_u32(key: &str, v: u32) -> Kv {
        Kv { key: key.into(), ty: T_UINT32, value: v.to_le_bytes().to_vec() }
    }
    fn kv_bool(key: &str, v: bool) -> Kv {
        Kv { key: key.into(), ty: T_BOOL, value: vec![v as u8] }
    }

    /// A tiny projector-like file: tensors named for every part, data = the tensor's index.
    fn tiny(dir: &Path, names: &[&str]) -> PathBuf {
        let mut h = Header { version: 3, kvs: vec![], tensors: vec![], alignment: 32, data_start: 0 };
        h.kvs.push(Kv {
            key: "general.architecture".into(),
            ty: T_STRING,
            value: [4u64.to_le_bytes().to_vec(), b"clip".to_vec()].concat(),
        });
        h.kvs.push(kv_bool(FLAGS[0], true));
        h.kvs.push(kv_bool(FLAGS[1], true));
        h.kvs.push(kv_bool(FLAGS[2], true));
        h.kvs.push(kv_u32("clip.x", 7));
        let mut off = 0;
        let mut data = Vec::new();
        for (i, n) in names.iter().enumerate() {
            let len = 40 + i as u64 * 8; // not a multiple of 32: padded
            h.tensors.push(Tensor { name: n.to_string(), dims: vec![len / 4], ggml_type: 0, offset: off });
            data.extend(vec![i as u8 + 1; len as usize]);
            let pad = len.div_ceil(32) * 32 - len;
            data.extend(vec![0u8; pad as usize]);
            off += len.div_ceil(32) * 32;
        }
        let mut bytes = h.to_bytes();
        bytes.extend(data);
        let p = dir.join("in.gguf");
        std::fs::write(&p, bytes).unwrap();
        p
    }

    /// A projector-like file with tensors for every part, in a directory of its own making.
    pub(crate) fn tiny_projector(dir: &Path) -> PathBuf {
        tiny(dir, &["v.a", "mm.0.weight", "a.blk.0", "mm.a.mlp.0.weight", "a.gen.x", "v.b", "a.gen.y"])
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gguf-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_split_keeps_every_tensor_once_and_sets_the_flags() {
        let d = tmp("split");
        let names = ["v.a", "mm.0.weight", "a.blk.0", "mm.a.mlp.0.weight", "a.gen.x", "v.b", "a.gen.y"];
        let src = tiny(&d, &names);
        let parts = split_mmproj(&src, &d, &|| false).unwrap();
        assert_eq!(parts.len(), 3);
        let mut seen: Vec<String> = Vec::new();
        for (name, path) in &parts {
            let h = Header::read(File::open(path).unwrap()).unwrap();
            let flag = PARTS.iter().find(|p| p.name == name).unwrap().flag;
            for f in FLAGS {
                assert_eq!(h.kv(f).unwrap().value[0] == 1, f == flag, "{name} {f}");
            }
            assert_eq!(h.kv("clip.x").unwrap().value, 7u32.to_le_bytes());
            // the data of each tensor is what it was
            let all = std::fs::read(path).unwrap();
            for t in &h.tensors {
                let i = names.iter().position(|n| *n == t.name).unwrap();
                let at = (h.data_start + t.offset) as usize;
                assert!(all[at..at + 40].iter().all(|b| *b == i as u8 + 1), "{} data", t.name);
                seen.push(t.name.clone());
            }
            assert_eq!(all.len() as u64 % 32, 0);
        }
        seen.sort();
        let mut want: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        want.sort();
        assert_eq!(seen, want);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_file_that_does_not_split_by_the_rule_is_refused() {
        let d = tmp("refuse");
        let src = tiny(&d, &["v.a", "a.blk.0", "zzz.unknown", "a.gen.x"]);
        let e = split_mmproj(&src, &d, &|| false).unwrap_err();
        assert!(e.to_string().contains("zzz.unknown"), "{e}");
        let src = tiny(&d, &["v.a", "a.blk.0"]);
        assert!(split_mmproj(&src, &d, &|| false).is_err()); // no speech tensors
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        assert!(Header::read(&b"nope"[..]).is_err());
        assert!(Header::read(&b"GGUF\x03\0\0\0"[..]).is_err());
        let mut huge = b"GGUF\x03\0\0\0".to_vec();
        huge.extend(u64::MAX.to_le_bytes());
        huge.extend(0u64.to_le_bytes());
        assert!(Header::read(&huge[..]).is_err());
    }

    #[test]
    fn the_header_round_trips_byte_for_byte() {
        let d = tmp("rt");
        let src = tiny(&d, &["v.a", "a.blk.0", "a.gen.x"]);
        let all = std::fs::read(&src).unwrap();
        let h = Header::read(&all[..]).unwrap();
        assert_eq!(&all[..h.data_start as usize], &h.to_bytes()[..]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The reference split made by hand from the catalog's projector (not in the repository:
    /// GLASSINE_TEST_MMPROJ names the combined file, GLASSINE_TEST_MM_DIR the directory with
    /// the three reference parts `mm-vision.gguf`, `mm-audio_in.gguf`, `mm-speech_out.gguf`).
    /// Skipped when they are not there (CI has no weights).
    #[test]
    fn the_split_reproduces_the_reference_files_byte_for_byte() {
        let (Some(src), Some(refs)) =
            (std::env::var_os("GLASSINE_TEST_MMPROJ"), std::env::var_os("GLASSINE_TEST_MM_DIR"))
        else {
            eprintln!("skipped: GLASSINE_TEST_MMPROJ / GLASSINE_TEST_MM_DIR not set");
            return;
        };
        let d = tmp("ref");
        let parts = split_mmproj(Path::new(&src), &d, &|| false).unwrap();
        for (name, path) in parts {
            let reference = Path::new(&refs).join(format!("mm-{name}.gguf"));
            assert!(files_equal(&path, &reference), "{name} differs from the reference");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    fn files_equal(a: &Path, b: &Path) -> bool {
        let (mut fa, mut fb) = (BufReader::new(File::open(a).unwrap()), BufReader::new(File::open(b).unwrap()));
        let (mut ba, mut bb) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
        if std::fs::metadata(a).unwrap().len() != std::fs::metadata(b).unwrap().len() {
            return false;
        }
        loop {
            let n = fa.read(&mut ba).unwrap();
            if n == 0 {
                return true;
            }
            fb.read_exact(&mut bb[..n]).unwrap();
            if ba[..n] != bb[..n] {
                return false;
            }
        }
    }
}
