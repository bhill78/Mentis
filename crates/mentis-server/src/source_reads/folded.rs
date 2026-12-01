//! `search.Folded`: one file's text, case-folded and NFC-normalised, with the way back to its
//! bytes; and `filesystem.embeds_in`, the embeds authored inside a range of those bytes.
//!
//! Python indexes the folded text by code point; here the same pieces are kept by byte of the
//! folded UTF-8, which cuts and finds at the same places.

use unicode_normalization::char::canonical_combining_class;
use unicode_normalization::{IsNormalized, UnicodeNormalization, is_nfc_quick};

use mentis_record::pyunicode;

/// An excerpt is never more than this many bytes.
pub(super) const EXCERPT_BYTES: usize = 4 * 1024;
const CONTEXT_LINES: usize = 3;
const SNIPPET_CHARS: usize = 240;
const RUN_CHARS: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Ascii,
    /// One character to one character.
    One,
    /// One segment, mapped only whole.
    Whole,
}

/// A character this build's normalisation tables may know and Python's (Unicode 15.0) don't, in a
/// way that would change a segment or its folded form.
pub(super) fn foreign(c: char) -> bool {
    !c.is_ascii()
        && !pyunicode::isprintable(c)
        && (canonical_combining_class(c) != 0
            || is_nfc_quick(std::iter::once(c)) != IsNormalized::Yes
            || !std::iter::once(c).nfd().eq(std::iter::once(c)))
}

/// A character NFC may join to the one before it (`_composes_after`): `NFC_Quick_Check=Maybe`.
pub(super) fn joins(c: char) -> bool {
    is_nfc_quick(std::iter::once(c)) == IsNormalized::Maybe
}

/// The form both sides are compared in: `NFC(casefold(NFC(s)))`.
pub(super) fn fold(text: &str) -> String {
    let composed: String = text.nfc().collect();
    pyunicode::casefold(&composed).nfc().collect()
}

struct Piece {
    /// Where the piece starts in the folded text, and in the file.
    folded: usize,
    byte: usize,
    kind: Kind,
}

pub(super) struct Folded {
    pub(super) data: Vec<u8>,
    text: String,
    pieces: Vec<Piece>,
    whole: bool,
}

struct Builder {
    text: String,
    pieces: Vec<Piece>,
    byte: usize,
    run: usize,
}

impl Builder {
    fn put(&mut self, source: usize, out: &str, kind: Kind) {
        let chars = out.chars().count();
        let joined = match self.pieces.last_mut() {
            Some(last)
                if kind != Kind::Whole
                    && last.kind != Kind::Whole
                    && ((last.kind == Kind::Ascii && kind == Kind::Ascii)
                        || self.run + chars <= RUN_CHARS) =>
            {
                last.kind = last.kind.max(kind);
                self.run += chars;
                true
            }
            _ => false,
        };
        if !joined {
            self.pieces.push(Piece {
                folded: self.text.len(),
                byte: self.byte,
                kind,
            });
            self.run = chars;
        }
        self.text.push_str(out);
        self.byte += source;
    }

    fn ascii(&mut self, text: &str) {
        self.put(text.len(), &text.to_ascii_lowercase(), Kind::Ascii);
    }

    fn segment(&mut self, text: &str) {
        let out = fold(text);
        let kind = if text.chars().count() == 1 && out.chars().count() == 1 {
            Kind::One
        } else {
            Kind::Whole
        };
        self.put(text.len(), &out, kind);
    }
}

impl Folded {
    /// `None` where the text holds a character whose folding this build can't vouch for.
    pub(super) fn new(data: Vec<u8>, text: &str) -> Option<Folded> {
        if text.chars().any(foreign) {
            return None;
        }
        let mut built = Builder {
            text: String::with_capacity(text.len()),
            pieces: Vec::new(),
            byte: 0,
            run: 0,
        };
        let bound = |c: char| canonical_combining_class(c) != 0 || joins(c);
        let mut done = 0;
        while let Some(found) = text[done..].find(|c: char| !c.is_ascii()) {
            let mut start = done + found;
            let end = text[start..]
                .find(|c: char| c.is_ascii())
                .map_or(text.len(), |n| start + n);
            // A mark or a joining character belongs with the character before it.
            if start > done && text[start..].chars().next().is_some_and(bound) {
                start -= 1;
            }
            if start > done {
                built.ascii(&text[done..start]);
            }
            let mut at = start;
            for (i, c) in text[start..end].char_indices().skip(1) {
                if !bound(c) {
                    built.segment(&text[at..start + i]);
                    at = start + i;
                }
            }
            built.segment(&text[at..end]);
            done = end;
        }
        if done < text.len() {
            built.ascii(&text[done..]);
        }
        let whole = built.pieces.iter().any(|piece| piece.kind == Kind::Whole);
        built.pieces.push(Piece {
            folded: built.text.len(),
            byte: built.byte,
            kind: Kind::Whole,
        });
        Some(Folded {
            data,
            text: built.text,
            pieces: built.pieces,
            whole,
        })
    }

    /// The piece holding byte `at` of the folded text.
    fn piece(&self, at: usize) -> usize {
        let body = &self.pieces[..self.pieces.len() - 1];
        body.partition_point(|piece| piece.folded <= at)
            .saturating_sub(1)
    }

    /// The byte of the file that folded position `at`, inside one-to-one piece `i`, came from.
    fn byte(&self, i: usize, at: usize) -> usize {
        let piece = &self.pieces[i];
        if piece.kind == Kind::Ascii {
            return piece.byte + (at - piece.folded);
        }
        let chars = self.text.as_bytes()[piece.folded..at]
            .iter()
            .filter(|b| **b & 0xC0 != 0x80)
            .count();
        let source = &self.data[piece.byte..self.pieces[i + 1].byte];
        let offset = source
            .iter()
            .enumerate()
            .filter(|(_, b)| **b & 0xC0 != 0x80)
            .nth(chars)
            .map_or(source.len(), |(offset, _)| offset);
        piece.byte + offset
    }

    /// The byte range in the file that folded to `text[start..end]`, widened to whole segments.
    fn span(&self, start: usize, end: usize) -> (usize, usize) {
        let i = self.piece(start);
        let from = if self.pieces[i].kind == Kind::Whole {
            self.pieces[i].byte
        } else {
            self.byte(i, start)
        };
        let j = self.piece(end - 1);
        let to = if self.pieces[j].kind == Kind::Whole {
            self.pieces[j + 1].byte
        } else {
            self.byte(j, end)
        };
        (from, to)
    }

    /// Every match as a distinct span of bytes, in order, handed to `each` until it says stop.
    fn spans(&self, needle: &str, each: &mut dyn FnMut(usize, usize) -> bool) {
        if needle.is_empty() {
            return;
        }
        let mut held: Option<(usize, usize)> = None;
        for (at, _) in self.text.match_indices(needle) {
            let (start, end) = self.span(at, at + needle.len());
            match held {
                Some((from, to)) if start < to => held = Some((from, to.max(end))),
                _ => {
                    if let Some((from, to)) = held.replace((start, end))
                        && !each(from, to)
                    {
                        return;
                    }
                }
            }
        }
        if let Some((from, to)) = held {
            each(from, to);
        }
    }

    /// (matches an excerpt can hold, matches too long for one).
    pub(super) fn count(&self, needle: &str) -> (usize, usize) {
        if !self.whole && needle.chars().count() * 4 <= EXCERPT_BYTES {
            return (self.text.matches(needle).count(), 0);
        }
        let (mut ok, mut over) = (0, 0);
        self.spans(needle, &mut |from, to| {
            if to - from > EXCERPT_BYTES {
                over += 1;
            } else {
                ok += 1;
            }
            true
        });
        (ok, over)
    }

    /// The first `most` matches an excerpt can hold.
    pub(super) fn first(&self, needle: &str, most: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        self.spans(needle, &mut |from, to| {
            if to - from <= EXCERPT_BYTES {
                out.push((from, to));
            }
            out.len() < most
        });
        out
    }

    pub(super) fn line_of(&self, offset: usize) -> usize {
        self.data[..offset].iter().filter(|b| **b == b'\n').count() + 1
    }

    /// `_excerpt`: a few lines either side of the match, capped, on character boundaries.
    pub(super) fn excerpt(&self, start: usize, end: usize) -> (usize, usize) {
        let data = &self.data;
        let line_start = |before: usize| {
            data[..before]
                .iter()
                .rposition(|b| *b == b'\n')
                .map_or(0, |at| at + 1)
        };
        let mut lo = line_start(start);
        for _ in 0..CONTEXT_LINES {
            if lo == 0 {
                break;
            }
            lo = line_start(lo - 1);
        }
        let mut hi = end;
        for _ in 0..=CONTEXT_LINES {
            match data[hi..].iter().position(|b| *b == b'\n') {
                Some(at) => hi += at + 1,
                None => {
                    hi = data.len();
                    break;
                }
            }
        }
        if hi - lo > EXCERPT_BYTES {
            if end - start >= EXCERPT_BYTES {
                (lo, hi) = (start, start + EXCERPT_BYTES);
            } else {
                let room = EXCERPT_BYTES - (end - start);
                let before = (start - lo).min(room / 2);
                let after = (hi - end).min(room - before);
                let before = (start - lo).min(room - after);
                (lo, hi) = (start - before, end + after);
            }
        }
        // Inward to whole characters: never inside a UTF-8 sequence.
        while lo < start && data[lo] & 0xC0 == 0x80 {
            lo += 1;
        }
        while hi < data.len() && hi > lo + 1 && data[hi] & 0xC0 == 0x80 {
            hi -= 1;
        }
        (lo, hi)
    }

    /// `_snippet`: at most so many characters around the match, on one line.
    pub(super) fn snippet(&self, start: usize, end: usize) -> String {
        let data = &self.data;
        let matched = String::from_utf8_lossy(&data[start..end]);
        let length = matched.chars().count();
        let out = if length + 2 >= SNIPPET_CHARS {
            let mut cut: String = matched.chars().take(SNIPPET_CHARS - 1).collect();
            cut.push('\u{2026}');
            cut
        } else {
            let room = SNIPPET_CHARS - 2 - length;
            // `decode("utf-8", "ignore")` of a slice of valid text drops only the cut ends.
            let mut from = start.saturating_sub(4 * room);
            while from < start && data[from] & 0xC0 == 0x80 {
                from += 1;
            }
            let mut to = data.len().min(end + 4 * room);
            while to > end && to < data.len() && data[to] & 0xC0 == 0x80 {
                to -= 1;
            }
            let before = String::from_utf8_lossy(&data[from..start]);
            let after = String::from_utf8_lossy(&data[end..to]);
            let all = before.chars().count();
            let kept = all.min(room / 2);
            let b: String = before.chars().skip(all - kept).collect();
            let a: String = after.chars().take(room - kept).collect();
            let mut out = String::new();
            if kept < all {
                out.push('\u{2026}');
            }
            out.push_str(&b);
            out.push_str(&matched);
            out.push_str(&a);
            if a.chars().count() < after.chars().count() {
                out.push('\u{2026}');
            }
            out
        };
        mentis_ops::python::words(&out)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The parity test's view of [`fold`] and [`joins`] over ranges of characters.
pub(super) fn table(ranges: &[(u32, u32)]) -> (String, Vec<u32>) {
    use sha2::{Digest, Sha256};

    let (mut folded, mut joined) = (Sha256::new(), Vec::new());
    for c in ranges
        .iter()
        .flat_map(|(first, last)| (*first..=*last).filter_map(char::from_u32))
    {
        for text in [c.to_string(), format!("a{c}")] {
            folded.update(fold(&text).as_bytes());
            folded.update([0]);
        }
        if joins(c) {
            joined.push(u32::from(c));
        }
    }
    let digest = folded
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    (digest, joined)
}

// -- embeds ---------------------------------------------------------------------------------------

/// One embed as authored, with its byte range in the file.
pub(super) struct Embed {
    pub(super) syntax: &'static str,
    pub(super) authored: String,
    pub(super) start: usize,
    pub(super) end: usize,
}

/// `\s` of a pattern over bytes.
fn space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

fn past_space(data: &[u8], mut at: usize) -> usize {
    while data.get(at).copied().is_some_and(space) {
        at += 1;
    }
    at
}

/// `^(```|~~~).*?^\1[^\n]*$`: the fenced blocks.
fn fences(data: &[u8]) -> Vec<(usize, usize)> {
    let next_line = |at: usize| {
        data[at..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|n| at + n + 1)
    };
    let mut out = Vec::new();
    let mut line = Some(0);
    while let Some(start) = line {
        if let Some(marker) = [b"```", b"~~~"]
            .into_iter()
            .find(|marker| data[start..].starts_with(*marker))
        {
            let mut close = next_line(start);
            while let Some(at) = close {
                if data[at..].starts_with(marker) {
                    break;
                }
                close = next_line(at);
            }
            if let Some(at) = close {
                let end = data[at..]
                    .iter()
                    .position(|b| *b == b'\n')
                    .map_or(data.len(), |n| at + n);
                out.push((start, end));
                line = next_line(end);
                continue;
            }
        }
        line = next_line(start);
    }
    out
}

/// The tail of `_DEST` after its destination: an optional title, then `)`.
fn closes(data: &[u8], at: usize) -> Option<usize> {
    let spaced = past_space(data, at);
    if spaced > at {
        let close = match data.get(spaced) {
            Some(b'"') => Some(b'"'),
            Some(b'\'') => Some(b'\''),
            Some(b'(') => Some(b')'),
            _ => None,
        };
        if let Some(close) = close
            && let Some(n) = data[spaced + 1..].iter().position(|b| *b == close)
        {
            let after = past_space(data, spaced + 1 + n + 1);
            if data.get(after) == Some(&b')') {
                return Some(after + 1);
            }
        }
    }
    (data.get(spaced) == Some(&b')')).then_some(spaced + 1)
}

/// `_IMAGE` matched at `start`: (destination range, end of the match).
fn image_at(data: &[u8], start: usize) -> Option<((usize, usize), usize)> {
    if !data[start..].starts_with(b"![") {
        return None;
    }
    let mut at = start + 2;
    loop {
        match *data.get(at)? {
            b']' => break,
            b'\n' => return None,
            b'\\' => {
                if *data.get(at + 1)? == b'\n' {
                    return None;
                }
                at += 2;
            }
            _ => at += 1,
        }
    }
    if data.get(at + 1) != Some(&b'(') {
        return None;
    }
    let from = past_space(data, at + 2);
    // `<[^>\n]*>` first, then `[^)\s]+` from the same place.
    if data.get(from) == Some(&b'<')
        && let Some(n) = data[from + 1..]
            .iter()
            .position(|b| matches!(b, b'>' | b'\n'))
        && data[from + 1 + n] == b'>'
        && let Some(end) = closes(data, from + n + 2)
    {
        return Some(((from, from + n + 2), end));
    }
    let mut to = from;
    while data.get(to).is_some_and(|b| *b != b')' && !space(*b)) {
        to += 1;
    }
    if to == from {
        return None;
    }
    closes(data, to).map(|end| ((from, to), end))
}

/// `(!?)\[\[([^\]\n]+?)\]\]` matched at `start`: (is an embed, target range, end).
fn wiki_at(data: &[u8], start: usize) -> Option<(bool, (usize, usize), usize)> {
    let bang = data.get(start) == Some(&b'!');
    let open = start + usize::from(bang);
    if !data.get(open..)?.starts_with(b"[[") {
        return None;
    }
    let from = open + 2;
    let n = data[from..]
        .iter()
        .position(|b| matches!(b, b']' | b'\n'))?;
    if n == 0 || !data[from + n..].starts_with(b"]]") {
        return None;
    }
    Some((bang, (from, from + n), from + n + 2))
}

/// `embeds_in(data, start, end)`: every embed authored wholly inside the range and outside fences.
pub(super) fn embeds_in(data: &[u8], start: usize, end: usize) -> Vec<Embed> {
    let fenced = fences(data);
    let inside = |at: usize| fenced.iter().any(|(a, b)| *a <= at && at < *b);
    let window = &data[..end];
    let mut out = Vec::new();
    let mut at = start;
    while at < end {
        match image_at(window, at) {
            Some(((from, to), next)) => {
                if !inside(at) {
                    out.push(Embed {
                        syntax: "inline",
                        authored: String::from_utf8_lossy(&data[from..to]).into_owned(),
                        start: at,
                        end: next,
                    });
                }
                at = next;
            }
            None => at += 1,
        }
    }
    let mut at = start;
    while at < end {
        match wiki_at(window, at) {
            Some((embed, (from, to), next)) => {
                if embed && !inside(at) {
                    let raw = String::from_utf8_lossy(&data[from..to]);
                    let raw = raw.split('|').next().unwrap_or("");
                    let raw = raw.split('#').next().unwrap_or("");
                    out.push(Embed {
                        syntax: "wiki",
                        authored: raw.to_owned(),
                        start: at,
                        end: next,
                    });
                }
                at = next;
            }
            None => at += 1,
        }
    }
    out.sort_by_key(|embed| embed.start);
    out
}
