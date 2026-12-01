//! A REPOSITORY'S OBJECTS, READ FROM ITS FILES: loose objects (`objects/xx/...`, zlib) and packs
//! (`objects/pack/*.idx` version 2 beside its `.pack`, with offset and reference deltas). Only
//! what stage derivation asks: an object's type and body, and a commit's parents.
//!
//! What this reader does not hold an answer for is said as [`Miss::Unsure`], never guessed: an
//! object store with alternates, a shallow or grafted history, replace refs, a SHA-256
//! repository, an object it cannot find or cannot read. The caller then leaves the question to
//! the process that asks git.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) static OBJECTS: AtomicU64 = AtomicU64::new(0);
pub(super) static INDEXES: AtomicU64 = AtomicU64::new(0);

pub type Oid = [u8; 20];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Commit,
    Tree,
    Blob,
    Tag,
}

/// Why an object was not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Miss {
    /// The store does not hold it (every pack and the loose objects were looked in).
    Absent,
    /// Something this reader does not read; ask git.
    Unsure(String),
}

pub fn hex(oid: &Oid) -> String {
    let mut s = String::with_capacity(40);
    for b in oid {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// A full lowercase sha as `stage._SHA` matches it.
pub fn parse_hex(text: &str) -> Option<Oid> {
    let b = text.as_bytes();
    if b.len() != 40 || !b.iter().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c)) {
        return None;
    }
    let mut out = [0u8; 20];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

struct Pack {
    pack: PathBuf,
    /// The idx's names, in order.
    names: Vec<Oid>,
    offsets: Vec<u64>,
    /// Every object's offset, sorted, then the end of the data: where each object's bytes stop.
    ends: Vec<u64>,
}

impl Pack {
    fn open(idx: &Path) -> Result<Pack, String> {
        INDEXES.fetch_add(1, Ordering::Relaxed);
        let data = std::fs::read(idx).map_err(|e| format!("{}: {e}", idx.display()))?;
        if data.len() < 8 + 1024 || data[..4] != [0xff, b't', b'O', b'c'] {
            return Err(format!("{}: not a version 2 pack index", idx.display()));
        }
        if u32::from_be_bytes(data[4..8].try_into().unwrap()) != 2 {
            return Err(format!("{}: not a version 2 pack index", idx.display()));
        }
        let n = u32::from_be_bytes(data[8 + 255 * 4..8 + 256 * 4].try_into().unwrap()) as usize;
        let names_at = 8 + 1024;
        let crc_at = names_at + 20 * n;
        let off_at = crc_at + 4 * n;
        let large_at = off_at + 4 * n;
        if data.len() < large_at + 40 {
            return Err(format!("{}: a short pack index", idx.display()));
        }
        let mut names = Vec::with_capacity(n);
        for i in 0..n {
            let mut o = [0u8; 20];
            o.copy_from_slice(&data[names_at + 20 * i..names_at + 20 * i + 20]);
            names.push(o);
        }
        let mut offsets = Vec::with_capacity(n);
        for i in 0..n {
            let v = u32::from_be_bytes(data[off_at + 4 * i..off_at + 4 * i + 4].try_into().unwrap());
            if v & 0x8000_0000 != 0 {
                let j = large_at + 8 * (v & 0x7fff_ffff) as usize;
                let big = data
                    .get(j..j + 8)
                    .ok_or_else(|| format!("{}: a large offset out of range", idx.display()))?;
                offsets.push(u64::from_be_bytes(big.try_into().unwrap()));
            } else {
                offsets.push(v as u64);
            }
        }
        let pack = idx.with_extension("pack");
        let len = std::fs::metadata(&pack)
            .map_err(|e| format!("{}: {e}", pack.display()))?
            .len();
        let mut ends = offsets.clone();
        ends.sort_unstable();
        ends.push(len.saturating_sub(20));
        Ok(Pack { pack, names, offsets, ends })
    }

    fn find(&self, oid: &Oid) -> Option<u64> {
        self.names.binary_search(oid).ok().map(|i| self.offsets[i])
    }

    fn end_of(&self, offset: u64) -> u64 {
        match self.ends.binary_search(&offset) {
            Ok(i) => self.ends[i + 1],
            Err(i) => self.ends[i.min(self.ends.len() - 1)],
        }
    }
}

/// One repository's object store, as far as it has been read. What a commit or a tag names
/// never changes, so parents, peeled tags and what a history holds are kept.
pub struct Store {
    dir: PathBuf,
    packs: Vec<Pack>,
    scanned: Vec<PathBuf>,
    parents: HashMap<Oid, Vec<Oid>>,
    peeled: HashMap<Oid, Oid>,
    /// `(from, want)`: whether `want` is in `from`'s history, as a walk found it.
    reached: HashMap<(Oid, Oid), bool>,
    /// Whole histories lately walked to their end, the latest last.
    whole: Vec<(Oid, HashSet<Oid>)>,
}

const DEPTH_MAX: usize = 64;

/// How many answers a store keeps before it starts again.
const REACHED_HELD: usize = 65_536;

/// How many whole histories a store keeps: what a deployed commit and a target's tip hold is
/// asked of many commits.
const WHOLE_HELD: usize = 8;

impl Store {
    /// The store under `objects` (the common git dir's).
    pub fn open(objects: &Path) -> Result<Store, Miss> {
        if objects.join("info").join("alternates").exists() {
            return Err(Miss::Unsure("an object store with alternates".into()));
        }
        let mut s = Store {
            dir: objects.to_path_buf(),
            packs: Vec::new(),
            scanned: Vec::new(),
            parents: HashMap::new(),
            peeled: HashMap::new(),
            reached: HashMap::new(),
            whole: Vec::new(),
        };
        s.rescan()?;
        Ok(s)
    }

    /// Open the packs not yet open (a repack or fetch adds them); a pack gone is dropped.
    fn rescan(&mut self) -> Result<bool, Miss> {
        let dir = self.dir.join("pack");
        let mut idx: Vec<PathBuf> = match std::fs::read_dir(&dir) {
            Ok(rd) => rd
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "idx"))
                .collect(),
            Err(_) => Vec::new(),
        };
        idx.sort();
        if idx == self.scanned {
            return Ok(false);
        }
        let mut held: HashMap<PathBuf, Pack> = std::mem::take(&mut self.packs)
            .into_iter()
            .zip(std::mem::take(&mut self.scanned))
            .map(|(pack, at)| (at, pack))
            .collect();
        let mut packs = Vec::new();
        for p in &idx {
            match held.remove(p) {
                Some(pack) => packs.push(pack),
                None => packs.push(Pack::open(p).map_err(Miss::Unsure)?),
            }
        }
        self.packs = packs;
        self.scanned = idx;
        Ok(true)
    }

    /// An object's kind and body.
    pub fn read(&mut self, oid: &Oid) -> Result<(Kind, Vec<u8>), Miss> {
        match self.read_once(oid, 0) {
            Err(Miss::Absent) if self.rescan()? => self.read_once(oid, 0),
            other => other,
        }
    }

    fn read_once(&self, oid: &Oid, depth: usize) -> Result<(Kind, Vec<u8>), Miss> {
        if depth > DEPTH_MAX {
            return Err(Miss::Unsure("a delta chain deeper than this reader follows".into()));
        }
        for p in &self.packs {
            if let Some(at) = p.find(oid) {
                return self.packed(p, at, depth);
            }
        }
        let h = hex(oid);
        let path = self.dir.join(&h[..2]).join(&h[2..]);
        let raw = match std::fs::read(&path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Miss::Absent),
            Err(e) => return Err(Miss::Unsure(format!("{}: {e}", path.display()))),
        };
        OBJECTS.fetch_add(1, Ordering::Relaxed);
        let body = miniz_oxide::inflate::decompress_to_vec_zlib(&raw)
            .map_err(|e| Miss::Unsure(format!("{}: {e:?}", path.display())))?;
        let nul = body
            .iter()
            .position(|b| *b == 0)
            .ok_or_else(|| Miss::Unsure(format!("{}: no header", path.display())))?;
        let head = std::str::from_utf8(&body[..nul]).unwrap_or("");
        let kind = match head.split(' ').next() {
            Some("commit") => Kind::Commit,
            Some("tree") => Kind::Tree,
            Some("blob") => Kind::Blob,
            Some("tag") => Kind::Tag,
            _ => return Err(Miss::Unsure(format!("{}: an unknown object type", path.display()))),
        };
        Ok((kind, body[nul + 1..].to_vec()))
    }

    fn packed(&self, p: &Pack, at: u64, depth: usize) -> Result<(Kind, Vec<u8>), Miss> {
        OBJECTS.fetch_add(1, Ordering::Relaxed);
        let bad = |why: &str| Miss::Unsure(format!("{} at {at}: {why}", p.pack.display()));
        let end = p.end_of(at);
        if end <= at {
            return Err(bad("no data"));
        }
        let mut f = File::open(&p.pack).map_err(|e| bad(&e.to_string()))?;
        f.seek(SeekFrom::Start(at)).map_err(|e| bad(&e.to_string()))?;
        let mut buf = vec![0u8; (end - at) as usize];
        f.read_exact(&mut buf).map_err(|e| bad(&e.to_string()))?;
        let mut i = 0usize;
        let mut c = *buf.first().ok_or_else(|| bad("empty"))?;
        let ty = (c >> 4) & 7;
        let mut size = (c & 15) as u64;
        let mut shift = 4;
        while c & 0x80 != 0 {
            i += 1;
            c = *buf.get(i).ok_or_else(|| bad("a short header"))?;
            size |= ((c & 0x7f) as u64) << shift;
            shift += 7;
        }
        i += 1;
        let inflate = |from: usize| -> Result<Vec<u8>, Miss> {
            let out = miniz_oxide::inflate::decompress_to_vec_zlib(&buf[from..])
                .map_err(|e| bad(&format!("{e:?}")))?;
            Ok(out)
        };
        let kind = match ty {
            1 => Kind::Commit,
            2 => Kind::Tree,
            3 => Kind::Blob,
            4 => Kind::Tag,
            6 => {
                let mut c = *buf.get(i).ok_or_else(|| bad("a short offset"))?;
                let mut ofs = (c & 0x7f) as u64;
                while c & 0x80 != 0 {
                    i += 1;
                    c = *buf.get(i).ok_or_else(|| bad("a short offset"))?;
                    ofs = ((ofs + 1) << 7) | (c & 0x7f) as u64;
                }
                i += 1;
                let base_at = at.checked_sub(ofs).ok_or_else(|| bad("a base before the pack"))?;
                let (kind, base) = self.packed(p, base_at, depth + 1)?;
                let delta = inflate(i)?;
                return Ok((kind, apply(&base, &delta).ok_or_else(|| bad("a bad delta"))?));
            }
            7 => {
                let mut base = [0u8; 20];
                base.copy_from_slice(buf.get(i..i + 20).ok_or_else(|| bad("a short base"))?);
                i += 20;
                let (kind, base) = match self.read_once(&base, depth + 1) {
                    Err(Miss::Absent) => return Err(bad("a delta whose base is absent")),
                    other => other?,
                };
                let delta = inflate(i)?;
                return Ok((kind, apply(&base, &delta).ok_or_else(|| bad("a bad delta"))?));
            }
            _ => return Err(bad("an unknown object type")),
        };
        let body = inflate(i)?;
        if body.len() as u64 != size {
            return Err(bad("a size that does not match"));
        }
        Ok((kind, body))
    }

    /// The commit `oid` was last read to name.
    pub fn peeled(&self, oid: &Oid) -> Option<Oid> {
        self.peeled.get(oid).copied()
    }

    pub fn keep_peeled(&mut self, oid: Oid, commit: Oid) {
        self.peeled.insert(oid, commit);
    }

    /// Whether `want` is `from` or one of its ancestors; else the commit the walk could not
    /// read, and why. Only an answer is kept, never a miss.
    pub fn reaches(&mut self, from: Oid, want: Oid) -> Result<bool, (Oid, Miss)> {
        if from == want {
            return Ok(true);
        }
        if let Some(held) = self.reached.get(&(from, want)) {
            return Ok(*held);
        }
        if let Some(at) = self.whole.iter().position(|(tip, _)| *tip == from) {
            let kept = self.whole.remove(at);
            let held = kept.1.contains(&want);
            self.whole.push(kept);
            return Ok(held);
        }
        let mut seen: HashSet<Oid> = HashSet::new();
        let mut todo = vec![from];
        let mut held = false;
        while let Some(c) = todo.pop() {
            if c == want {
                held = true;
                break;
            }
            if !seen.insert(c) {
                continue;
            }
            match self.parents(&c) {
                Ok(ps) => todo.extend(ps.into_iter().filter(|p| !seen.contains(p))),
                Err(why) => return Err((c, why)),
            }
        }
        if self.reached.len() >= REACHED_HELD {
            self.reached.clear();
        }
        self.reached.insert((from, want), held);
        if !held {
            // walked to the end: this is all `from` holds
            self.whole.push((from, seen));
            if self.whole.len() > WHOLE_HELD {
                self.whole.remove(0);
            }
        }
        Ok(held)
    }

    /// A commit's parents; `Absent` when the store does not hold it, `Unsure` when it is no
    /// commit or cannot be read.
    pub fn parents(&mut self, oid: &Oid) -> Result<Vec<Oid>, Miss> {
        if let Some(p) = self.parents.get(oid) {
            return Ok(p.clone());
        }
        let (kind, body) = self.read(oid)?;
        if kind != Kind::Commit {
            return Err(Miss::Unsure(format!("{} is no commit", hex(oid))));
        }
        let got = commit_parents(&body).ok_or_else(|| Miss::Unsure(format!("{}: an unreadable commit", hex(oid))))?;
        self.parents.insert(*oid, got.clone());
        Ok(got)
    }
}

/// The `parent` lines of a commit's header.
pub fn commit_parents(body: &[u8]) -> Option<Vec<Oid>> {
    let mut out = Vec::new();
    for line in body.split(|b| *b == b'\n') {
        if line.is_empty() {
            break;
        }
        if let Some(rest) = line.strip_prefix(b"parent ") {
            out.push(parse_hex(std::str::from_utf8(rest).ok()?)?);
        }
    }
    Some(out)
}

/// A tag's `object` and `type`.
pub fn tag_target(body: &[u8]) -> Option<(Oid, Vec<u8>)> {
    let mut obj = None;
    let mut ty = None;
    for line in body.split(|b| *b == b'\n') {
        if line.is_empty() {
            break;
        }
        if let Some(rest) = line.strip_prefix(b"object ") {
            obj = parse_hex(std::str::from_utf8(rest).ok()?);
        } else if let Some(rest) = line.strip_prefix(b"type ") {
            ty = Some(rest.to_vec());
        }
    }
    Some((obj?, ty?))
}

fn varint(d: &[u8], i: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    let mut shift = 0;
    loop {
        let c = *d.get(*i)?;
        *i += 1;
        v |= ((c & 0x7f) as u64) << shift;
        shift += 7;
        if c & 0x80 == 0 {
            return Some(v);
        }
    }
}

/// Git's delta: copy runs of the base and inserts.
pub fn apply(base: &[u8], delta: &[u8]) -> Option<Vec<u8>> {
    let mut i = 0;
    if varint(delta, &mut i)? as usize != base.len() {
        return None;
    }
    let size = varint(delta, &mut i)? as usize;
    let mut out = Vec::with_capacity(size);
    while i < delta.len() {
        let op = delta[i];
        i += 1;
        if op & 0x80 != 0 {
            let mut off = 0usize;
            let mut len = 0usize;
            for b in 0..4 {
                if op & (1 << b) != 0 {
                    off |= (*delta.get(i)? as usize) << (8 * b);
                    i += 1;
                }
            }
            for b in 0..3 {
                if op & (0x10 << b) != 0 {
                    len |= (*delta.get(i)? as usize) << (8 * b);
                    i += 1;
                }
            }
            if len == 0 {
                len = 0x10000;
            }
            out.extend_from_slice(base.get(off..off.checked_add(len)?)?);
        } else if op != 0 {
            out.extend_from_slice(delta.get(i..i + op as usize)?);
            i += op as usize;
        } else {
            return None;
        }
    }
    (out.len() == size).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delta_copies_and_inserts() {
        let base = b"hello world";
        // base 11, result 10: copy 0..5, insert "!!", copy 6..9
        let delta = [11u8, 10, 0x90, 5, 2, b'!', b'!', 0x91, 6, 3];
        assert_eq!(apply(base, &delta).unwrap(), b"hello!!wor");
        assert!(apply(b"short", &delta).is_none());
    }

    #[test]
    fn a_sha_is_forty_lowercase_hex() {
        let s = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(hex(&parse_hex(s).unwrap()), s);
        assert!(parse_hex(&s.to_uppercase()).is_none());
        assert!(parse_hex(&s[..39]).is_none());
    }
}
