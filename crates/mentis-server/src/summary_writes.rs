//! Keeping and correcting record summaries (`web.ladder._summary_writes`, `record_summaries.put`
//! and `remove`): `POST /api/ladder/summaries/<id>` (written by hand, or forgotten) and
//! `POST /api/ladder/summaries` (a generated batch, each kept or refused by itself). The owner's
//! alone. Nothing is written to the record: the sentence is presentation metadata kept beside it,
//! in `presentation/record-summaries.json`, replaced whole or not at all. What the record says is
//! read in one writer job; the file is written outside it, one writer at a time.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use mentis_ops::governance;
use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::{WriteError, Writer};
use mentis_record::{Flow, Param};
use sha2::{Digest, Sha256};

use crate::artifacts::{R, Rec, Stop, text_col};
use crate::leases::is_py_space;

/// `record_summaries.MAX_LEN`, `MAX_BATCH`, `KEEP_EARLIER`.
const MAX_LEN: usize = 200;
const MAX_BATCH: usize = 500;
const KEEP_EARLIER: usize = 5;
const PATH: &str = "/api/ladder/summaries";

/// `_owner`: the first Participant whose `about` says so.
const OWNER: &str = "SELECT id FROM entry WHERE def_name = 'participant' AND +family = 'entry' \
     AND link_relation IS NULL AND json_extract(body, '$.about') = ?1 ORDER BY +seq LIMIT 1";

pub const STATEMENTS: &[&str] = &[OWNER];

/// One writer of the file at a time (`record_summaries._lock`; one Brain per process).
static FILE: Mutex<()> = Mutex::new(());
static INCOMING: AtomicU64 = AtomicU64::new(0);

/// What the request asked.
#[derive(Clone, Debug)]
pub struct Asked {
    /// The record the path names; `None` for a batch.
    entry: Option<String>,
    /// `body or {}`: an object.
    body: Py,
}

/// `None` where Python would read the path or the body its own way, or the path is another
/// route's.
pub fn asked(path: &str, body: &Py) -> Option<Asked> {
    let entry = if path == PATH {
        None
    } else {
        let id = path.strip_prefix(PATH)?.strip_prefix('/')?;
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
        {
            return None;
        }
        Some(id.to_owned())
    };
    let body = match body {
        Py::Dict(_) => body.clone(),
        body if !body.truthy() => Py::Dict(Vec::new()),
        _ => return None,
    };
    Some(Asked { entry, body })
}

/// How the route answered. Python answers its own refusals with 200, as it does what it kept.
#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    Answered(Py),
    /// Not this door's: nothing was written.
    Forward(&'static str),
}

/// One summary to keep, of a record the Brain holds.
struct Wanted {
    id: String,
    body: Py,
    summary: Py,
}

/// What the record says, read before the file is touched.
enum Plan {
    Said(Py),
    One {
        id: String,
        body: Py,
        remove: bool,
        summary: Py,
        by: String,
        /// The kept row's author, by name, is read from this.
        alias_of: Vec<(String, String)>,
    },
    Batch {
        by: String,
        model: String,
        /// In the order sent: a record to keep a summary for, or why it can't be.
        items: Vec<Result<Wanted, Py>>,
    },
}

fn error(words: &str) -> Py {
    dict([("error", Py::str(words))])
}

fn owner(rec: &mut Rec<'_, '_>) -> R<Option<String>> {
    let mut owner = None;
    rec.tx
        .query(OWNER, &[Param::Text("the owner")], &mut |row| {
            owner = text_col(row, 0)?;
            Ok(Flow::Stop)
        })?;
    Ok(owner)
}

/// `_attributed`, then the owner, then the records named.
fn plan(rec: &mut Rec<'_, '_>, asked: &Asked, kept: &Py) -> R<Plan> {
    let body = &asked.body;
    let given = body.get("attributed_to").cloned().unwrap_or(Py::None);
    let by = match given.as_str().map(|who| who.trim_matches(is_py_space)) {
        Some(who) if !who.is_empty() => who.to_owned(),
        _ => {
            return Ok(Plan::Said(dict([
                (
                    "error",
                    Py::str(
                        "this writes to the record, so it needs to say who it is by. Name the \
                         Participant in `attributed_to`: there is no honest default for who did \
                         something.",
                    ),
                ),
                ("field", Py::str("attributed_to")),
                ("given", given),
            ])));
        }
    };
    if rec.entry(&by)?.is_none() {
        return Ok(Plan::Said(dict([
            (
                "error",
                Py::str(
                    "the record holds nothing by that id, so it cannot say who this act is by. \
                     An attribution it cannot resolve is traceable to nobody.",
                ),
            ),
            ("field", Py::str("attributed_to")),
            ("given", Py::str(&by)),
        ])));
    }
    if owner(rec)?.as_deref() != Some(by.as_str()) {
        return Ok(Plan::Said(error(
            "only the owner keeps or corrects a record's summary",
        )));
    }
    if let Some(id) = &asked.entry {
        let Some(entry) = rec.entry(id)? else {
            return Ok(Plan::Said(dict([
                ("error", Py::str("the record holds no such entry")),
                ("entry", Py::str(id)),
            ])));
        };
        // `by_alias` of whoever wrote what will be shown: the caller's own row, or the one kept.
        let mut alias_of = Vec::new();
        let held = kept
            .get(id)
            .and_then(|row| row.get("by"))
            .and_then(Py::as_str);
        for who in [Some(by.as_str()), held].into_iter().flatten() {
            if who.starts_with("ent-") {
                let alias = crate::contribute::alias(rec, who)?;
                alias_of.push((who.to_owned(), alias));
            }
        }
        return Ok(Plan::One {
            id: id.clone(),
            body: entry.body.clone(),
            remove: body.get("remove") == Some(&Py::Bool(true)),
            summary: body.get("summary").cloned().unwrap_or(Py::None),
            by,
            alias_of,
        });
    }
    let items = match body.get("items") {
        Some(Py::List(items)) if !items.is_empty() && items.len() <= MAX_BATCH => items,
        _ => {
            return Ok(Plan::Said(error("items is a list of 1..500 summaries")));
        }
    };
    let model = body
        .get("model")
        .and_then(Py::as_str)
        .map(|model| model.trim_matches(is_py_space))
        .filter(|model| !model.is_empty());
    let Some(model) = model else {
        return Ok(Plan::Said(error(
            "a generated batch says what wrote it (`model`)",
        )));
    };
    let mut wanted = Vec::with_capacity(items.len());
    for item in items {
        let named = item.get("id").cloned().unwrap_or(Py::None);
        let entry = match named.as_str() {
            Some(id) => rec
                .entry(id)?
                .map(|entry| (id.to_owned(), entry.body.clone())),
            None => None,
        };
        wanted.push(match entry {
            Some((id, body)) => Ok(Wanted {
                id,
                body,
                summary: item.get("summary").cloned().unwrap_or(Py::None),
            }),
            None => Err(dict([
                ("id", named),
                ("why", Py::str("the record holds no such entry")),
            ])),
        });
    }
    Ok(Plan::Batch {
        by,
        model: model.to_owned(),
        items: wanted,
    })
}

fn file_of(root: &Path) -> PathBuf {
    root.join("presentation").join("record-summaries.json")
}

/// The kept rows, and whether the file holds something this couldn't read.
struct Held {
    rows: Py,
    unreadable: bool,
}

/// `record_summaries.read`: every kept row. No file, or one that can't be read, is none.
fn read(root: &Path) -> Held {
    let held = |rows: Option<Py>, unreadable| Held {
        rows: rows.unwrap_or_else(|| Py::Dict(Vec::new())),
        unreadable,
    };
    let Ok(bytes) = std::fs::read(file_of(root)) else {
        return held(None, false);
    };
    match String::from_utf8(bytes)
        .ok()
        .and_then(|text| pyjson::loads(&text))
    {
        Some(data) => held(
            data.get("summaries").filter(|rows| rows.is_dict()).cloned(),
            false,
        ),
        None => held(None, true),
    }
}

/// Before a file this couldn't read is replaced, it is kept beside the new one: nothing anyone
/// wrote is lost to a reader's limit.
fn set_aside(root: &Path, now: f64) -> std::io::Result<()> {
    let aside = root
        .join("presentation")
        .join(format!("record-summaries.unreadable-{now:.0}.json"));
    std::fs::copy(file_of(root), aside).map(|_| ())
}

/// `json.dumps(value, ensure_ascii=False, indent=1, sort_keys=True)`.
fn indented(value: &Py, depth: usize, newline: &str, out: &mut String) {
    let line = |out: &mut String, depth: usize| {
        out.push_str(newline);
        out.extend(std::iter::repeat_n(' ', depth));
    };
    match value {
        Py::List(items) if !items.is_empty() => {
            out.push('[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                line(out, depth + 1);
                indented(item, depth + 1, newline, out);
            }
            line(out, depth);
            out.push(']');
        }
        Py::Dict(items) if !items.is_empty() => {
            let mut sorted: Vec<&(String, Py)> = items.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            out.push('{');
            for (at, (key, item)) in sorted.into_iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                line(out, depth + 1);
                out.push_str(&pyjson::dump(&Py::str(key)));
                out.push_str(": ");
                indented(item, depth + 1, newline, out);
            }
            line(out, depth);
            out.push('}');
        }
        // Not `dump`'s: it writes an erasure marker its own way.
        Py::Dict(_) => out.push_str("{}"),
        other => out.push_str(&pyjson::dump(other)),
    }
}

/// `record_summaries._write`: a temporary file, then a rename over the old one.
fn write(root: &Path, rows: Py, unreadable: bool, now: f64) -> std::io::Result<()> {
    if unreadable {
        set_aside(root, now)?;
    }
    let target = file_of(root);
    let directory = root.join("presentation");
    std::fs::create_dir_all(&directory)?;
    let incoming = directory.join(format!(
        ".incoming-{}-{}.json",
        std::process::id(),
        INCOMING.fetch_add(1, Ordering::Relaxed)
    ));
    let mut text = String::new();
    // Python writes the file as text, with the platform's line ends.
    let newline = if cfg!(windows) { "\r\n" } else { "\n" };
    indented(
        &dict([("version", Py::int(1)), ("summaries", rows)]),
        0,
        newline,
        &mut text,
    );
    let done = (|| {
        let mut file = std::fs::File::options()
            .write(true)
            .create_new(true)
            .open(&incoming)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&incoming, &target)
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&incoming);
    }
    done
}

/// Python's `str.split()` joined by single spaces, within the length a row shows.
fn check(summary: &Py) -> Result<String, String> {
    let Py::Str(summary) = summary else {
        return Err("a summary is a sentence of text".into());
    };
    let said = summary
        .split(is_py_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if said.is_empty() {
        return Err("a summary needs words".into());
    }
    let length = said.chars().count();
    if length > MAX_LEN {
        return Err(format!(
            "a summary is one sentence of at most {MAX_LEN} characters (this is {length})"
        ));
    }
    Ok(said)
}

/// Why one summary was not kept.
enum Not {
    Refused(String),
    Forward(&'static str),
}

/// `record_summaries.put`, into `rows`: a generated one never replaces a written one, and what is
/// replaced is kept beside it.
#[allow(clippy::too_many_arguments, reason = "the row's own fields")]
fn put(
    rows: &mut Py,
    entry: &str,
    summary: &Py,
    words: &str,
    source: &str,
    by: &str,
    model: Option<&str>,
    at: f64,
) -> Result<(), Not> {
    let said = check(summary).map_err(Not::Refused)?;
    let was = rows.get(entry).filter(|row| row.is_dict()).cloned();
    if source == "generated"
        && was
            .as_ref()
            .and_then(|was| was.get("source"))
            .and_then(Py::as_str)
            == Some("written")
    {
        return Err(Not::Refused(
            "this record has a summary somebody wrote; a generated one does not replace it".into(),
        ));
    }
    let digest: String = Sha256::digest(words.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut row = dict([
        ("summary", Py::Str(said)),
        ("source", Py::str(source)),
        ("by", Py::str(by)),
        ("at", Py::Float(at)),
        ("of", Py::Str(digest)),
    ]);
    if let Some(model) = model {
        row.set(
            "model",
            Py::Str(model.chars().take(120).collect::<String>()),
        );
    }
    if let Some(was) = was.filter(Py::truthy) {
        let replaced = Py::Dict(
            ["summary", "source", "by", "at", "model"]
                .iter()
                .filter_map(|key| was.get(key).map(|value| ((*key).to_owned(), value.clone())))
                .collect(),
        );
        let mut earlier = vec![replaced];
        match was.get("earlier") {
            None => {}
            Some(held) if !held.truthy() => {}
            Some(Py::List(held)) => earlier.extend(held.iter().cloned()),
            Some(_) => return Err(Not::Forward("earlier summaries that aren't a list")),
        }
        earlier.truncate(KEEP_EARLIER);
        row.set("earlier", Py::List(earlier));
    }
    rows.set(entry, row);
    Ok(())
}

/// The file's part, under its lock. `Err` is a file that could not be written.
fn keep(root: &Path, plan: Plan, now: f64) -> Result<Decision, std::io::Error> {
    let _one = FILE.lock().unwrap_or_else(PoisonError::into_inner);
    Ok(match plan {
        Plan::Said(said) => Decision::Answered(said),
        Plan::One {
            id,
            body,
            remove,
            summary,
            by,
            alias_of,
        } => {
            let Held {
                mut rows,
                unreadable,
            } = read(root);
            let words = governance::summary_words(&body);
            if remove {
                if let Py::Dict(items) = &mut rows {
                    let before = items.len();
                    items.retain(|(key, _)| key != &id);
                    if items.len() != before {
                        write(root, rows.clone(), unreadable, now)?;
                    }
                }
            } else {
                match put(&mut rows, &id, &summary, &words, "written", &by, None, now) {
                    Ok(()) => write(root, rows.clone(), unreadable, now)?,
                    Err(Not::Refused(why)) => return Ok(Decision::Answered(error(&why))),
                    Err(Not::Forward(why)) => return Ok(Decision::Forward(why)),
                }
            }
            let Ok(mut shown) = governance::summary_shown(root, &id, &body) else {
                return Ok(Decision::Forward("a summary Python shows its own way"));
            };
            if let Some(who) = shown.get("by").and_then(Py::as_str)
                && who.starts_with("ent-")
            {
                let Some((_, alias)) = alias_of.iter().find(|(held, _)| held == who) else {
                    return Ok(Decision::Forward(
                        "a summary kept by someone else meanwhile",
                    ));
                };
                shown.set("by_alias", Py::str(alias));
            }
            Decision::Answered(dict([("entry", Py::Str(id)), ("summary", shown)]))
        }
        Plan::Batch { by, model, items } => {
            let Held {
                mut rows,
                unreadable,
            } = read(root);
            let (mut kept, mut refused) = (Vec::new(), Vec::new());
            for item in items {
                let wanted = match item {
                    Ok(wanted) => wanted,
                    Err(why) => {
                        refused.push(why);
                        continue;
                    }
                };
                let words = governance::summary_words(&wanted.body);
                match put(
                    &mut rows,
                    &wanted.id,
                    &wanted.summary,
                    &words,
                    "generated",
                    &by,
                    Some(&model),
                    now,
                ) {
                    Ok(()) => kept.push(Py::Str(wanted.id)),
                    Err(Not::Refused(why)) => {
                        refused.push(dict([("id", Py::Str(wanted.id)), ("why", Py::Str(why))]))
                    }
                    Err(Not::Forward(why)) => return Ok(Decision::Forward(why)),
                }
            }
            if !kept.is_empty() {
                write(root, rows, unreadable, now)?;
            }
            Decision::Answered(dict([
                ("kept", Py::List(kept)),
                ("refused", Py::List(refused)),
            ]))
        }
    })
}

/// One request: the record's part in one writer job, which writes nothing, then the file's.
pub fn run(writer: &Writer, asked: Asked, root: PathBuf, now: f64) -> Result<Decision, WriteError> {
    // The kept rows' authors, to be named in the same job that reads the record.
    let kept = read(&root).rows;
    let at = root.clone();
    let planned = writer.run(move |tx| {
        let mut rec = Rec::new(tx, &at);
        match plan(&mut rec, &asked, &kept) {
            Ok(plan) => Ok(Ok(plan)),
            Err(Stop::Forward(why)) => Ok(Err(why)),
            Err(Stop::Write(error)) => Err(error),
        }
    })?;
    let planned = match planned {
        Ok(planned) => planned,
        Err(why) => return Ok(Decision::Forward(why)),
    };
    keep(&root, planned, now).map_err(|error| WriteError::Refused {
        detail: format!("the summary could not be kept: {error}"),
    })
}
