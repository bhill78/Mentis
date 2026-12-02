//! A REPOSITORY'S OBJECTS, READ FROM ITS FILES: loose objects (`objects/xx/...`, zlib) and packs
//! (`objects/pack/*.idx` version 1 or 2 beside its `.pack`, with offset and reference deltas),
//! plus alternate object directories (`objects/info/alternates`), shallow roots (`shallow`),
//! grafts (`info/grafts`), and replace refs (`refs/replace/`). Only what stage derivation asks:
//! an object's type and body, prefix lookup, and a commit's parents and ancestry.

use std::collections::{HashMap, HashSet, VecDeque};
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

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Commit => "commit",
            Kind::Tree => "tree",
            Kind::Blob => "blob",
            Kind::Tag => "tag",
        }
    }
}

/// Why an object was not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Miss {
    /// The store does not hold it (every pack and the loose objects were looked in).
    Absent,
    /// Corrupt, unreadable, or unsupported object/pack data.
    Bad(String),
}

/// Repository-level history modifications read from git files: shallow roots, grafts, replace
/// refs, and alternate object directories. Kept on [`Store`] so caches invalidate automatically
/// whenever any of these change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryMods {
    /// Commit -> overridden parent list (`shallow` maps to an empty `Vec`).
    pub grafts: HashMap<Oid, Vec<Oid>>,
    /// Original OID -> replacement OID (`refs/replace/<orig>`).
    pub replace: HashMap<Oid, Oid>,
    /// Resolved alternate object directories (`objects/info/alternates`), in lookup order.
    pub alternates: Vec<PathBuf>,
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

/// A full 40-char hex sha, case-insensitive (as `git rev-parse` / `git rev-list` accept).
pub fn parse_hex_any(text: &str) -> Option<Oid> {
    let b = text.as_bytes();
    if b.len() != 40 || !b.iter().all(|c| c.is_ascii_hexdigit()) {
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
    /// The idx's names, in sorted order.
    names: Vec<Oid>,
    offsets: Vec<u64>,
    /// Every object's offset, sorted, then the end of the data: where each object's bytes stop.
    ends: Vec<u64>,
}

impl Pack {
    fn open(idx: &Path) -> Result<Pack, String> {
        INDEXES.fetch_add(1, Ordering::Relaxed);
        let data = std::fs::read(idx).map_err(|e| format!("{}: {e}", idx.display()))?;
        let (names, offsets) = if data.len() >= 8 + 1024 && data[..4] == [0xff, b't', b'O', b'c'] {
            if u32::from_be_bytes(data[4..8].try_into().unwrap()) != 2 {
                return Err(format!("{}: unsupported pack index version", idx.display()));
            }
            let n =
                u32::from_be_bytes(data[8 + 255 * 4..8 + 256 * 4].try_into().unwrap()) as usize;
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
                let v = u32::from_be_bytes(
                    data[off_at + 4 * i..off_at + 4 * i + 4].try_into().unwrap(),
                );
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
            (names, offsets)
        } else if data.len() >= 1024 + 40 {
            // Version 1 pack index: 256-entry fanout at 0, then n * (4-byte offset + 20-byte oid)
            let n = u32::from_be_bytes(data[255 * 4..256 * 4].try_into().unwrap()) as usize;
            let entries_at = 1024;
            if data.len() < entries_at + 24 * n + 40 {
                return Err(format!("{}: a short v1 pack index", idx.display()));
            }
            let mut names = Vec::with_capacity(n);
            let mut offsets = Vec::with_capacity(n);
            for i in 0..n {
                let base = entries_at + 24 * i;
                offsets.push(u32::from_be_bytes(data[base..base + 4].try_into().unwrap()) as u64);
                let mut o = [0u8; 20];
                o.copy_from_slice(&data[base + 4..base + 24]);
                names.push(o);
            }
            (names, offsets)
        } else {
            return Err(format!("{}: not a valid pack index", idx.display()));
        };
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

    /// Collect every OID in this pack whose lowercase hex starts with `prefix_lower`.
    fn find_prefix(&self, prefix_lower: &str, out: &mut HashSet<Oid>) {
        let Some((lo, hi)) = prefix_bounds(prefix_lower) else {
            return;
        };
        let start = self.names.partition_point(|o| *o < lo);
        for o in &self.names[start..] {
            if *o > hi {
                break;
            }
            out.insert(*o);
        }
    }

    fn end_of(&self, offset: u64) -> u64 {
        match self.ends.binary_search(&offset) {
            Ok(i) => self.ends[i + 1],
            Err(i) => self.ends[i.min(self.ends.len() - 1)],
        }
    }
}

/// Inclusive `[lo, hi]` OID range for all 20-byte OIDs whose lowercase hex starts with `prefix`.
fn prefix_bounds(prefix_lower: &str) -> Option<(Oid, Oid)> {
    let b = prefix_lower.as_bytes();
    if b.is_empty() || b.len() > 40 {
        return None;
    }
    let mut lo = [0u8; 20];
    let mut hi = [0xffu8; 20];
    for (idx, &ch) in b.iter().enumerate() {
        let nibble = match ch {
            b'0'..=b'9' => ch - b'0',
            b'a'..=b'f' => ch - b'a' + 10,
            _ => return None,
        };
        let byte_i = idx / 2;
        if idx % 2 == 0 {
            lo[byte_i] = nibble << 4;
            hi[byte_i] = (nibble << 4) | 0x0f;
        } else {
            lo[byte_i] |= nibble;
            hi[byte_i] = (hi[byte_i] & 0xf0) | nibble;
        }
    }
    Some((lo, hi))
}

struct ObjectDir {
    dir: PathBuf,
    packs: Vec<Pack>,
    scanned: Vec<PathBuf>,
}

impl ObjectDir {
    fn new(dir: PathBuf) -> ObjectDir {
        ObjectDir {
            dir,
            packs: Vec::new(),
            scanned: Vec::new(),
        }
    }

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
                None => packs.push(Pack::open(p).map_err(Miss::Bad)?),
            }
        }
        self.packs = packs;
        self.scanned = idx;
        Ok(true)
    }

    fn find_loose_prefix(&self, prefix_lower: &str, out: &mut HashSet<Oid>) {
        if prefix_lower.len() < 2 {
            return;
        }
        let fanout = &prefix_lower[..2];
        let rest = &prefix_lower[2..];
        let Ok(rd) = std::fs::read_dir(self.dir.join(fanout)) else {
            return;
        };
        for entry in rd.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.len() == 38 && name.starts_with(rest) {
                let full = format!("{fanout}{name}");
                if let Some(oid) = parse_hex(&full) {
                    out.insert(oid);
                }
            }
        }
    }
}

/// One repository's object store, as far as it has been read. What a commit or a tag names
/// never changes unless shallow/grafts/replace/alternates change, so parents, peeled tags and
/// what a history holds are kept and invalidated when [`HistoryMods`] moves.
pub struct Store {
    primary: PathBuf,
    dirs: Vec<ObjectDir>,
    mods: HistoryMods,
    parents: HashMap<Oid, Vec<Oid>>,
    peeled: HashMap<Oid, Oid>,
    /// `(from, want)`: whether `want` is in `from`'s history, as a full walk found it.
    reached: HashMap<(Oid, Oid), bool>,
    /// Whole histories lately walked to their end, the latest last.
    whole: Vec<(Oid, HashSet<Oid>)>,
}

const REPLACE_DEPTH_MAX: usize = 5;

/// How many answers a store keeps before it starts again.
const REACHED_HELD: usize = 65_536;

/// How many whole histories a store keeps: what a deployed commit and a target's tip hold is
/// asked of many commits.
const WHOLE_HELD: usize = 8;

impl Store {
    /// The store under `objects` (the common git dir's), with any initial [`HistoryMods`].
    pub fn open(objects: &Path, mods: HistoryMods) -> Result<Store, Miss> {
        let mut dirs = vec![ObjectDir::new(objects.to_path_buf())];
        for alt in &mods.alternates {
            dirs.push(ObjectDir::new(alt.clone()));
        }
        let mut s = Store {
            primary: objects.to_path_buf(),
            dirs,
            mods,
            parents: HashMap::new(),
            peeled: HashMap::new(),
            reached: HashMap::new(),
            whole: Vec::new(),
        };
        s.rescan()?;
        Ok(s)
    }

    /// Keep history overrides and alternate object directories in step with disk; invalidate
    /// cached ancestry/parents/peels whenever any of them changed.
    pub fn sync_mods(&mut self, mods: &HistoryMods) -> Result<(), Miss> {
        if self.mods == *mods {
            return Ok(());
        }
        let alts_changed = self.mods.alternates != mods.alternates;
        self.mods = mods.clone();
        self.parents.clear();
        self.peeled.clear();
        self.reached.clear();
        self.whole.clear();
        if alts_changed {
            let mut dirs = vec![ObjectDir::new(self.primary.clone())];
            for alt in &self.mods.alternates {
                dirs.push(ObjectDir::new(alt.clone()));
            }
            self.dirs = dirs;
            self.rescan()?;
        }
        Ok(())
    }

    /// Open the packs not yet open (a repack or fetch adds them); a pack gone is dropped.
    fn rescan(&mut self) -> Result<bool, Miss> {
        let mut changed = false;
        for d in &mut self.dirs {
            changed |= d.rescan()?;
        }
        Ok(changed)
    }

    fn resolve_replace(&self, oid: &Oid) -> Oid {
        let mut cur = *oid;
        for _ in 0..REPLACE_DEPTH_MAX {
            match self.mods.replace.get(&cur) {
                Some(&next) if next != cur => cur = next,
                _ => break,
            }
        }
        cur
    }

    /// An object's kind and body (honoring `refs/replace`).
    pub fn read(&mut self, oid: &Oid) -> Result<(Kind, Vec<u8>), Miss> {
        let actual = self.resolve_replace(oid);
        match self.read_once(&actual) {
            Err(Miss::Absent) if self.rescan()? => self.read_once(&actual),
            other => other,
        }
    }

    /// All object IDs in the store whose lowercase hex begins with `prefix_lower` (4..=40 chars).
    pub fn resolve_prefix(&mut self, prefix_lower: &str) -> Result<Vec<Oid>, Miss> {
        let mut matches = self.find_prefix_once(prefix_lower);
        if matches.is_empty() && self.rescan()? {
            matches = self.find_prefix_once(prefix_lower);
        }
        let mut out: Vec<Oid> = matches.into_iter().collect();
        out.sort();
        Ok(out)
    }

    fn find_prefix_once(&self, prefix_lower: &str) -> HashSet<Oid> {
        let mut found = HashSet::new();
        for d in &self.dirs {
            for p in &d.packs {
                p.find_prefix(prefix_lower, &mut found);
            }
            d.find_loose_prefix(prefix_lower, &mut found);
        }
        if let Some((lo, hi)) = prefix_bounds(prefix_lower) {
            for &orig in self.mods.replace.keys() {
                if orig >= lo && orig <= hi {
                    found.insert(orig);
                }
            }
        }
        found
    }

    fn read_once(&self, oid: &Oid) -> Result<(Kind, Vec<u8>), Miss> {
        enum Step<'a> {
            Oid(Oid),
            PackAt(&'a Pack, u64),
        }

        let mut step = Step::Oid(*oid);
        let mut visited_oids: HashSet<Oid> = HashSet::new();
        let mut visited_packs: HashSet<(*const Pack, u64)> = HashSet::new();
        // Pending deltas (outermost first) plus the pack/offset context for error messages.
        let mut deltas: Vec<(Vec<u8>, String)> = Vec::new();
        let mut ref_delta_from: Option<String> = None;

        let (kind, mut body) = loop {
            match step {
                Step::Oid(cur) => {
                    if !visited_oids.insert(cur) {
                        return Err(Miss::Bad("a circular delta chain".into()));
                    }
                    let mut in_pack = None;
                    'packs: for d in &self.dirs {
                        for p in &d.packs {
                            if let Some(at) = p.find(&cur) {
                                in_pack = Some((p, at));
                                break 'packs;
                            }
                        }
                    }
                    if let Some((p, at)) = in_pack {
                        step = Step::PackAt(p, at);
                        continue;
                    }
                    if let Some(got) = self.read_loose(&cur)? {
                        break got;
                    }
                    if let Some(ctx) = ref_delta_from {
                        return Err(Miss::Bad(format!("{ctx}: a delta whose base is absent")));
                    }
                    return Err(Miss::Absent);
                }
                Step::PackAt(p, at) => {
                    if !visited_packs.insert((p as *const Pack, at)) {
                        return Err(Miss::Bad("a circular delta chain".into()));
                    }
                    OBJECTS.fetch_add(1, Ordering::Relaxed);
                    let ctx = format!("{} at {at}", p.pack.display());
                    let bad = |why: &str| Miss::Bad(format!("{ctx}: {why}"));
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
                        miniz_oxide::inflate::decompress_to_vec_zlib(&buf[from..]).map_err(|_| {
                            Miss::Bad(
                                "error: inflate: data stream error (incorrect header check)".into(),
                            )
                        })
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
                            let base_at = at
                                .checked_sub(ofs)
                                .ok_or_else(|| bad("a base before the pack"))?;
                            let delta = inflate(i)?;
                            deltas.push((delta, ctx));
                            ref_delta_from = None;
                            step = Step::PackAt(p, base_at);
                            continue;
                        }
                        7 => {
                            let mut base = [0u8; 20];
                            base.copy_from_slice(
                                buf.get(i..i + 20).ok_or_else(|| bad("a short base"))?,
                            );
                            i += 20;
                            let delta = inflate(i)?;
                            deltas.push((delta, ctx.clone()));
                            ref_delta_from = Some(ctx);
                            step = Step::Oid(base);
                            continue;
                        }
                        _ => return Err(bad("an unknown object type")),
                    };
                    let body = inflate(i)?;
                    if body.len() as u64 != size {
                        return Err(bad("a size that does not match"));
                    }
                    break (kind, body);
                }
            }
        };

        for (delta, ctx) in deltas.into_iter().rev() {
            body = apply(&body, &delta).ok_or_else(|| Miss::Bad(format!("{ctx}: a bad delta")))?;
        }
        Ok((kind, body))
    }

    fn read_loose(&self, oid: &Oid) -> Result<Option<(Kind, Vec<u8>)>, Miss> {
        let h = hex(oid);
        for d in &self.dirs {
            let path = d.dir.join(&h[..2]).join(&h[2..]);
            let raw = match std::fs::read(&path) {
                Ok(raw) => raw,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(Miss::Bad(format!("{}: {e}", path.display()))),
            };
            OBJECTS.fetch_add(1, Ordering::Relaxed);
            let body = miniz_oxide::inflate::decompress_to_vec_zlib(&raw).map_err(|_| {
                Miss::Bad("error: inflate: data stream error (incorrect header check)".into())
            })?;
            let nul = body
                .iter()
                .position(|b| *b == 0)
                .ok_or_else(|| Miss::Bad(format!("{}: no header", path.display())))?;
            let head = std::str::from_utf8(&body[..nul]).unwrap_or("");
            let kind = match head.split(' ').next() {
                Some("commit") => Kind::Commit,
                Some("tree") => Kind::Tree,
                Some("blob") => Kind::Blob,
                Some("tag") => Kind::Tag,
                _ => return Err(Miss::Bad(format!("{}: an unknown object type", path.display()))),
            };
            return Ok(Some((kind, body[nul + 1..].to_vec())));
        }
        Ok(None)
    }

    /// The commit `oid` was last read to name.
    pub fn peeled(&self, oid: &Oid) -> Option<Oid> {
        self.peeled.get(oid).copied()
    }

    pub fn keep_peeled(&mut self, oid: Oid, commit: Oid) {
        self.peeled.insert(oid, commit);
    }

    /// Whether `want` is `from` or one of its ancestors, walking the full reachable history of
    /// `from` (matching `git rev-list <from>`, which fails if any reachable ancestor is missing or
    /// corrupt). Only verified complete answers are cached, never a miss.
    pub fn reaches(&mut self, from: Oid, want: Option<Oid>) -> Result<bool, (Oid, Miss)> {
        if let Some(w) = want
            && let Some(&held) = self.reached.get(&(from, w))
        {
            return Ok(held);
        }
        if let Some(at) = self.whole.iter().position(|(tip, _)| *tip == from) {
            let kept = self.whole.remove(at);
            let held = want.is_some_and(|w| kept.1.contains(&w));
            self.whole.push(kept);
            if let Some(w) = want {
                if self.reached.len() >= REACHED_HELD {
                    self.reached.clear();
                }
                self.reached.insert((from, w), held);
            }
            return Ok(held);
        }
        let mut seen: HashSet<Oid> = HashSet::new();
        let mut todo = VecDeque::from([from]);
        while let Some(c) = todo.pop_front() {
            if !seen.insert(c) {
                continue;
            }
            // If `c` already has a verified complete ancestry set in `self.whole`, absorb it
            // directly without re-walking its ancestors.
            if let Some((_, sub)) = self.whole.iter().find(|(tip, _)| *tip == c) {
                seen.extend(sub.iter().copied());
                continue;
            }
            match self.parents(&c) {
                Ok(ps) => {
                    for p in ps {
                        if !seen.contains(&p) {
                            todo.push_back(p);
                        }
                    }
                }
                Err(why) => return Err((c, why)),
            }
        }
        let held = want.is_some_and(|w| seen.contains(&w));
        if let Some(w) = want {
            if self.reached.len() >= REACHED_HELD {
                self.reached.clear();
            }
            self.reached.insert((from, w), held);
        }
        self.whole.push((from, seen));
        if self.whole.len() > WHOLE_HELD {
            self.whole.remove(0);
        }
        Ok(held)
    }

    /// A commit's parents (honoring `shallow`, `info/grafts`, and `refs/replace`); `Absent` when
    /// the store does not hold it, `Bad` when it is no commit or cannot be read.
    pub fn parents(&mut self, oid: &Oid) -> Result<Vec<Oid>, Miss> {
        if let Some(p) = self.parents.get(oid) {
            return Ok(p.clone());
        }
        let (kind, body) = self.read(oid)?;
        if kind != Kind::Commit {
            return Err(Miss::Bad(format!("{} is no commit", hex(oid))));
        }
        let got = if let Some(grafted) = self.mods.grafts.get(oid) {
            grafted.clone()
        } else {
            commit_parents(&body)
                .ok_or_else(|| Miss::Bad(format!("{}: an unreadable commit", hex(oid))))?
        };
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

/// The `tree` line of a commit's header.
pub fn commit_tree(body: &[u8]) -> Option<Oid> {
    for line in body.split(|b| *b == b'\n') {
        if line.is_empty() {
            break;
        }
        if let Some(rest) = line.strip_prefix(b"tree ") {
            return parse_hex(std::str::from_utf8(rest).ok()?);
        }
    }
    None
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
        assert_eq!(hex(&parse_hex_any(&s.to_uppercase()).unwrap()), s);
        assert!(parse_hex(&s[..39]).is_none());
    }

    #[test]
    fn prefix_bounds_cover_even_and_odd_nibbles() {
        let (lo, hi) = prefix_bounds("458a").unwrap();
        assert_eq!(lo[0], 0x45);
        assert_eq!(lo[1], 0x8a);
        assert_eq!(lo[2], 0x00);
        assert_eq!(hi[0], 0x45);
        assert_eq!(hi[1], 0x8a);
        assert_eq!(hi[2], 0xff);

        let (lo, hi) = prefix_bounds("458").unwrap();
        assert_eq!(lo[0], 0x45);
        assert_eq!(lo[1], 0x80);
        assert_eq!(hi[0], 0x45);
        assert_eq!(hi[1], 0x8f);
    }
}
