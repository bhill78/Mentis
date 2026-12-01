//! `resolve` of a response set (`Surface._response_set_view`): every field as it stands, the people's
//! own words, every interpretation of them with its state, and what became of each passage.
//!
//! The computation is `mentis_ops::fill::{state, accounting}` (the same one the writes use), read on
//! one reader scope, so the cursor and the values are one read. The block's declared fields come from
//! a second fill check with no values, as Python's does. Whatever Python would word or raise on
//! ([`fill::Stop::Unowned`], a refusal) forwards.

use mentis_ops::fill::{self, Checker, Stop};
use mentis_ops::pyjson::{Py, dict};
use mentis_ops::python;
use mentis_ops::window::Window;
use mentis_record::ReadScope;

/// Why this door does not answer.
pub enum Said {
    /// Python's to say.
    Python,
    /// The record could not be read, or the lane is too busy: the op's error.
    Op(mentis_ops::OpError),
}

impl From<Stop> for Said {
    fn from(stop: Stop) -> Said {
        match stop {
            Stop::Op(e) => Said::Op(e),
            Stop::Refused(_) | Stop::Unowned(_) => Said::Python,
        }
    }
}

const NOTE: &str = "computed from the answers now; nothing here is a stored status. `version` is the \
post's current version; an answer with earlier_version true was given against an earlier one. To \
answer, call `answer` naming the answer you read in `replaces`. `own_words` are people's own words, \
exactly as written; `proposals` are interpretations of them with their state (pending, confirmed, \
changed, declined, out of date), and `accounting` says, per wording, which passages were interpreted \
and which (`not_cited`) not yet: account for every point. Later, `history set=<this> since=<cursor>` \
says what changed";

fn when(at: &Py) -> Result<Py, Said> {
    match at {
        Py::Float(x) => Ok(Py::str(python::when(*x))),
        _ => Err(Said::Python),
    }
}

fn pick(from: &Py, keys: &[&str]) -> Py {
    Py::Dict(
        keys.iter()
            .map(|k| ((*k).to_owned(), from.get(k).cloned().unwrap_or(Py::None)))
            .collect(),
    )
}

fn list(from: &Py, key: &str) -> Vec<Py> {
    from.get(key)
        .and_then(Py::as_list)
        .map(<[Py]>::to_vec)
        .unwrap_or_default()
}

fn field(from: &Py, key: &str) -> Py {
    from.get(key).cloned().unwrap_or(Py::None)
}

/// The view, as the ordered items `out.update(...)` takes.
pub fn view(
    scope: &mut dyn ReadScope,
    window: &Window,
    sid: &str,
) -> Result<Vec<(String, Py)>, Said> {
    let bundle = window.bundle().map_err(Said::Op)?;
    let path = window.bundle_text();
    let checker = Checker {
        engines: window.engines(),
        bundle: &bundle,
        path: &path,
    };
    let st = fill::state(scope, checker, sid)?;
    let mut declared: Vec<Py> = Vec::new();
    let checked = st.get("checked").is_some_and(Py::truthy);
    if !st.get("source_deleted").is_some_and(Py::truthy) && checked {
        let post = st.get("post").and_then(Py::as_str).ok_or(Said::Python)?;
        let (_, body) = fill::current_version(scope, post)?;
        let part = match st.get("part") {
            Some(p) if p.truthy() => p.clone(),
            _ => Py::int(0),
        };
        let text = fill::part_text(&body, &part)?.unwrap_or_default();
        let block = st.get("block").and_then(Py::as_str).ok_or(Said::Python)?;
        let got = checker.answers(&text, block, dict([]))?;
        declared = list(&got, "fields");
    }
    let names = |key: &str| -> Vec<String> {
        list(&st, key)
            .iter()
            .filter_map(|p| p.as_str().map(str::to_owned))
            .collect()
    };
    let missing = names("missing");
    let not_asked = names("not_asked");
    let mut problems: Vec<(Py, Vec<Py>)> = Vec::new();
    for p in list(&st, "problems") {
        let on = field(&p, "field");
        let msg = field(&p, "msg");
        match problems.iter_mut().find(|(f, _)| *f == on) {
            Some((_, msgs)) => msgs.push(msg),
            None => problems.push((on, vec![msg])),
        }
    }
    let state_fields: Vec<(String, Py)> = match st.get("fields") {
        Some(Py::Dict(items)) => items.clone(),
        _ => Vec::new(),
    };
    let head = |r: &Py| -> Result<Py, Said> {
        let at = field(r, "at");
        Ok(dict([
            ("answer", field(r, "answer")),
            ("value", field(r, "value")),
            ("by", field(r, "by")),
            ("by_alias", field(r, "by_alias")),
            ("at", at.clone()),
            ("when", when(&at)?),
            ("version", field(r, "version")),
            ("earlier_version", field(r, "earlier_version")),
            ("note", field(r, "note")),
        ]))
    };
    let row = |fid: &Py, info: Vec<(&str, Py)>| -> Result<Py, Said> {
        let id = fid.as_str().ok_or(Said::Python)?;
        let h = state_fields.iter().find(|(k, _)| k == id).map(|(_, v)| v);
        let conflict = h.is_some_and(|h| h.get("conflict").is_some_and(Py::truthy));
        let mut out = dict([("field", fid.clone())]);
        for (k, v) in info {
            out.set(k, v);
        }
        out.set("answered", Py::Bool(h.is_some()));
        out.set("conflict", Py::Bool(conflict));
        match h {
            Some(h) if !conflict => {
                let heads = list(h, "heads");
                let first = heads.first().ok_or(Said::Python)?;
                if let Py::Dict(items) = head(first)? {
                    for (k, v) in items {
                        out.set(&k, v);
                    }
                }
            }
            Some(h) => {
                out.set("value", Py::None);
                out.set("answer", Py::None);
                let heads = list(h, "heads")
                    .iter()
                    .map(head)
                    .collect::<Result<Vec<_>, _>>()?;
                out.set("heads", Py::List(heads));
            }
            None => {
                out.set("value", Py::None);
                out.set("answer", Py::None);
            }
        }
        if missing.iter().any(|m| m == id) {
            out.set("missing", Py::Bool(true));
        }
        if not_asked.iter().any(|m| m == id) {
            out.set("not_asked", Py::Bool(true));
        }
        if let Some((_, msgs)) = problems.iter().find(|(f, _)| f == fid) {
            out.set("problems", Py::List(msgs.clone()));
        }
        Ok(out)
    };
    let mut fields = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for f in &declared {
        let id = field(f, "id");
        if let Some(s) = id.as_str() {
            seen.push(s.to_owned());
        }
        fields.push(row(
            &id,
            vec![
                ("label", field(f, "label")),
                ("kind", field(f, "kind")),
                ("required", field(f, "required")),
            ],
        )?);
    }
    let undeclared = !declared.is_empty() || checked;
    for (fid, _) in &state_fields {
        if seen.contains(fid) {
            continue;
        }
        let info = if undeclared {
            vec![("declared", Py::Bool(false))]
        } else {
            Vec::new()
        };
        fields.push(row(&Py::str(fid), info)?);
    }

    let mut words = Vec::new();
    for w in list(&st, "own_words") {
        let at = field(&w, "at");
        let length = w
            .get("text")
            .and_then(Py::as_str)
            .ok_or(Said::Python)?
            .chars()
            .count();
        let mut out = w.clone();
        out.set("when", when(&at)?);
        out.set("length", Py::int(length));
        words.push(out);
    }
    let mut proposals = Vec::new();
    for p in list(&st, "proposals") {
        let at = field(&p, "at");
        let mut out = p.clone();
        out.set("when", when(&at)?);
        proposals.push(out);
    }
    let acc = fill::accounting(scope, checker, sid)?;
    let mut accounted = Vec::new();
    for a in list(&acc, "words") {
        let passages = list(&a, "passages")
            .iter()
            .map(|v| pick(v, &["interpretation", "passage", "excerpt", "state"]))
            .collect();
        let earlier = list(&a, "on_earlier_wording")
            .iter()
            .map(|v| pick(v, &["interpretation", "words", "state"]))
            .collect();
        accounted.push(dict([
            ("words", field(&a, "words")),
            ("by", field(&a, "by")),
            ("passages", Py::List(passages)),
            ("not_cited", field(&a, "not_cited")),
            ("on_earlier_wording", Py::List(earlier)),
        ]));
    }
    let post = st.get("post").and_then(Py::as_str).ok_or(Said::Python)?;
    let conversation = fill::conversation_of(scope, post)?;
    let cursor = fill::all_members(scope, sid)?
        .last()
        .map_or_else(|| sid.to_owned(), |m| m.id.clone());

    let mut out = vec![("what".to_owned(), Py::str("a response set"))];
    for key in [
        "set",
        "post",
        "part",
        "block",
        "type",
        "mode",
        "holder",
        "version",
        "conflicts",
        "answers",
        "ready",
        "changed_since_ready",
        "marked_ready",
        "valid",
        "missing",
        "problems",
        "checked",
        "why_not",
        "source_deleted",
        "pending",
    ] {
        out.push((key.to_owned(), field(&st, key)));
    }
    out.push((
        "conversation".to_owned(),
        Py::opt_str(conversation.as_deref()),
    ));
    out.push(("own_words".to_owned(), Py::List(words)));
    out.push(("proposals".to_owned(), Py::List(proposals)));
    out.push(("accounting".to_owned(), Py::List(accounted)));
    out.push(("fields".to_owned(), Py::List(fields)));
    out.push(("cursor".to_owned(), Py::str(cursor)));
    out.push(("note".to_owned(), Py::str(NOTE)));
    Ok(out)
}
