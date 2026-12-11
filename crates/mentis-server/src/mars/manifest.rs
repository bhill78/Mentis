//! WHERE EACH BYTE OF A PROMPT CAME FROM (delivery observability, design O1.2): a list of spans
//! with fixed labels, built beside the prompt while it is assembled and carried through every
//! later change to it (execution/lease/owed notes, fit wrapping, the continuation choice, the
//! tooling block), then checked against the exact string handed to MARS.
//!
//! The spans are computed IN PARALLEL with the existing string code, never instead of it: the
//! prompt's bytes come from the same functions as before, so recording them cannot change them.
//! [`Manifest::tiles`] is the check that the parallel computation followed every change: the spans
//! must cover the sent string exactly, in order, and each span's digest (taken when the span was
//! made) must equal the digest of the sent bytes at its offsets. Offsets are UTF-8 byte offsets.
//! Nothing of the text is kept: labels are fixed words, the rest is offsets and digests.

use mentis_record::pyjson::{self, Py};
use sha2::{Digest, Sha256};

/// One labelled stretch of a prompt: `[start, end)` in UTF-8 bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub label: &'static str,
    pub start: usize,
    pub end: usize,
    pub sha256: String,
}

/// A prompt's spans, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    pub spans: Vec<Span>,
}

pub fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A string assembled piece by piece, each piece labelled.
#[derive(Clone, Debug, Default)]
pub struct Traced {
    pub text: String,
    pub manifest: Manifest,
}

impl Traced {
    pub fn new() -> Traced {
        Traced::default()
    }

    /// Append `piece` under `label` (nothing for an empty piece).
    pub fn push(&mut self, label: &'static str, piece: &str) {
        if piece.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(piece);
        self.manifest.spans.push(Span {
            label,
            start,
            end: self.text.len(),
            sha256: sha256_hex(piece),
        });
    }

    /// Append another traced string, its spans moved to where it lands.
    pub fn append(&mut self, other: &Traced) {
        let offset = self.text.len();
        self.text.push_str(&other.text);
        self.manifest
            .spans
            .extend(other.manifest.spans.iter().map(|span| Span {
                start: span.start + offset,
                end: span.end + offset,
                ..span.clone()
            }));
    }

    /// `parts` joined by `separator` (labelled `label`), as `[...].join(separator)` joins them.
    pub fn joined(parts: &[Traced], separator: &str, label: &'static str) -> Traced {
        let mut out = Traced::new();
        for (n, part) in parts.iter().enumerate() {
            if n > 0 {
                out.push(label, separator);
            }
            out.append(part);
        }
        out
    }

    /// The bytes `[lo, hi)` of this string, with the spans that fall in it cut to it. A span
    /// cut short has its digest taken again from what remains of it.
    pub fn window(&self, lo: usize, hi: usize) -> Traced {
        let text = self.text[lo..hi].to_owned();
        let mut spans = Vec::new();
        for span in &self.manifest.spans {
            let start = span.start.max(lo);
            let end = span.end.min(hi);
            if start >= end {
                continue;
            }
            let sha256 = if start == span.start && end == span.end {
                span.sha256.clone()
            } else {
                sha256_hex(&self.text[start..end])
            };
            spans.push(Span {
                label: span.label,
                start: start - lo,
                end: end - lo,
                sha256,
            });
        }
        Traced {
            text,
            manifest: Manifest { spans },
        }
    }
}

impl Manifest {
    /// `text` (the string AFTER the change) had `pieces` inserted at byte `at` of the string
    /// before it: later spans move by what was inserted; a span the insertion falls inside is cut
    /// in two around it (both parts keep its label).
    pub fn inserted(&mut self, text: &str, at: usize, pieces: &[(&'static str, usize)]) {
        let added: usize = pieces.iter().map(|(_, len)| len).sum();
        let mut spans = Vec::with_capacity(self.spans.len() + pieces.len() + 1);
        let mut placed = false;
        let new_spans = || {
            let mut out = Vec::new();
            let mut start = at;
            for (label, len) in pieces {
                if *len == 0 {
                    continue;
                }
                out.push(Span {
                    label: *label,
                    start,
                    end: start + len,
                    sha256: sha256_hex(text.get(start..start + len).unwrap_or_default()),
                });
                start += len;
            }
            out
        };
        for span in std::mem::take(&mut self.spans) {
            if span.end <= at {
                spans.push(span);
            } else if span.start >= at {
                if !placed {
                    spans.extend(new_spans());
                    placed = true;
                }
                spans.push(Span {
                    start: span.start + added,
                    end: span.end + added,
                    ..span
                });
            } else {
                // The insertion falls inside this span: it is cut around it.
                let head_end = at;
                let tail_start = at + added;
                let tail_end = span.end + added;
                spans.push(Span {
                    label: span.label,
                    start: span.start,
                    end: head_end,
                    sha256: sha256_hex(text.get(span.start..head_end).unwrap_or_default()),
                });
                spans.extend(new_spans());
                placed = true;
                spans.push(Span {
                    label: span.label,
                    start: tail_start,
                    end: tail_end,
                    sha256: sha256_hex(text.get(tail_start..tail_end).unwrap_or_default()),
                });
            }
        }
        if !placed {
            spans.extend(new_spans());
        }
        self.spans = spans;
    }

    /// Whether these spans tile `sent` exactly: in order, from its first byte to its last, each
    /// on character boundaries, and each span's digest that of the sent bytes there.
    pub fn tiles(&self, sent: &str) -> bool {
        let mut at = 0;
        for span in &self.spans {
            if span.start != at || span.end <= span.start {
                return false;
            }
            let Some(bytes) = sent.get(span.start..span.end) else {
                return false;
            };
            if sha256_hex(bytes) != span.sha256 {
                return false;
            }
            at = span.end;
        }
        at == sent.len()
    }

    /// As recorded: `[{label, start, end, sha256}]` (bytes).
    pub fn to_py(&self) -> Py {
        Py::List(
            self.spans
                .iter()
                .map(|span| {
                    pyjson::dict([
                        ("label", Py::str(span.label)),
                        ("start", Py::int(span.start)),
                        ("end", Py::int(span.end)),
                        ("sha256", Py::str(&span.sha256)),
                    ])
                })
                .collect(),
        )
    }

    /// The labels in order, each once (a summary for read routes).
    pub fn labels(&self) -> Vec<&'static str> {
        let mut seen = Vec::new();
        for span in &self.spans {
            if !seen.contains(&span.label) {
                seen.push(span.label);
            }
        }
        seen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn traced(parts: &[(&'static str, &str)]) -> Traced {
        let mut t = Traced::new();
        for (label, piece) in parts {
            t.push(label, piece);
        }
        t
    }

    #[test]
    fn pieces_tile_what_they_build() {
        let t = traced(&[
            ("task", "# Your task\n\nü😀"),
            ("split", "\n\n---\n\n"),
            ("closing", "end"),
        ]);
        assert!(t.manifest.tiles(&t.text));
        assert!(!t.manifest.tiles(&format!("{}x", t.text)));
        assert!(!t.manifest.tiles(&t.text.replace('ü', "u")));
    }

    #[test]
    fn an_insertion_moves_later_spans_and_cuts_one_it_falls_inside() {
        let mut t = traced(&[("a", "aaaa"), ("b", "bbbb")]);
        // At a boundary.
        let mut text = t.text.clone();
        text.insert_str(4, "XY");
        t.manifest.inserted(&text, 4, &[("x", 1), ("y", 1)]);
        assert!(t.manifest.tiles(&text));
        assert_eq!(t.manifest.labels(), ["a", "x", "y", "b"]);
        // Inside a span.
        let mut inside = text.clone();
        inside.insert_str(2, "--");
        t.manifest.inserted(&inside, 2, &[("n", 2)]);
        assert!(t.manifest.tiles(&inside));
        assert_eq!(
            t.manifest.spans.iter().map(|s| s.label).collect::<Vec<_>>(),
            ["a", "n", "a", "x", "y", "b"]
        );
        // At the end.
        let mut end = inside.clone();
        end.push_str("zz");
        let at = inside.len();
        t.manifest.inserted(&end, at, &[("z", 2)]);
        assert!(t.manifest.tiles(&end));
    }

    #[test]
    fn a_window_keeps_what_falls_in_it() {
        let t = traced(&[("rule", "\n\n---\n"), ("note", "body\n\n")]);
        let w = t.window(6, 10);
        assert_eq!(w.text, "body");
        assert!(w.manifest.tiles("body"));
        assert_eq!(w.manifest.labels(), ["note"]);
    }

    #[test]
    fn a_separator_inside_task_text_does_not_confuse_the_spans() {
        let task = "# Your task\n\nDo a\n\n---\n\nthing\r\n";
        let t = Traced::joined(
            &[
                traced(&[("task", task)]),
                traced(&[("closing", "# Before you return")]),
            ],
            "\n\n---\n\n",
            "split",
        );
        assert!(t.manifest.tiles(&t.text));
        assert_eq!(t.manifest.spans[0].end, task.len());
    }
}
