//! EACH ID TO WHAT A PERSON READS, BY THAT ID ALONE (`fluid/inspect._Resolver`): a post's first line,
//! where it is and its opening words; a request or finding by the post it was asked on; a run, an
//! activity, a link, a Conversation, a Participant; a Brain record with its Kind and where it is on
//! the ladder; a file and, held as text, its opening words -- or the plain reason it can't be
//! read. Asked once per answer.
//!
//! Python lists a reference it fails to read as `unreadable`; here whatever this can't read the way
//! Python does is Python's to say (`Stop::Forward`).

use std::collections::HashMap;

use mentis_record::pyjson::{self, Py};
use mentis_record::pyunicode::isspace;
use mentis_record::{Flow, Param};

use crate::artifacts::{Act, R, Rec, fwd, text_col};

const LABEL: usize = 160;
const EXCERPT: usize = 600;
const EXCERPT_BYTES: usize = 4096;
const DECISION_FORM: &str = "decision-form";
const DECISION_FORM_ATTACHED: &str = "decision-form-attached";
/// An entry's link, if it is one: its relation.
const LINK_OF: &str = "SELECT link_from, link_relation FROM entry WHERE id = ?1";
/// A read this resolver makes through the shared readers: what they refuse is Python's.
fn shared<T, E>(got: Result<T, E>) -> R<T> {
    got.map_err(|_| crate::artifacts::Stop::Forward("a reference the shared readers leave to Python"))
}

/// `WHY`.
pub(crate) fn why(state: &str) -> Option<&'static str> {
    Some(match state {
        "missing" => "This Brain holds nothing with this id.",
        "deleted" => "This post was deleted.",
        "erased" => "This was permanently deleted with its conversation.",
        "unreadable" => "This could not be read.",
        "purged" => "Mentis no longer holds this file.",
        "not-held" => "Mentis does not hold this file's contents.",
        "held-but-missing" => "This file's contents are missing from this Brain.",
        "held-but-corrupt" => "This file's contents are damaged in this Brain.",
        _ => return None,
    })
}

fn strip(s: &str) -> &str {
    s.trim_matches(isspace)
}

/// `excerpt(text)`: at most `EXCERPT` characters, cut at a line or word where it can be.
pub(crate) fn excerpt(text: Option<&str>) -> Option<String> {
    let t = strip(text.unwrap_or(""));
    if t.is_empty() {
        return None;
    }
    let chars: Vec<char> = t.chars().collect();
    if chars.len() <= EXCERPT {
        return Some(t.to_owned());
    }
    let cut: Vec<char> = chars[..EXCERPT].to_vec();
    let at = cut.iter().rposition(|c| *c == '\n' || *c == ' ');
    let kept: String = match at {
        Some(at) if at > EXCERPT / 2 => cut[..at].iter().collect(),
        _ => cut.iter().collect(),
    };
    Some(format!("{}\u{2026}", kept.trim_end_matches(isspace)))
}

/// `_line(text)`: the first line that says anything, marks off, at most `LABEL` characters.
pub(crate) fn line(text: Option<&str>) -> Option<String> {
    for x in mentis_ops::current_work::text::splitlines(text.unwrap_or("")) {
        // re.sub(r"^[#>*\-\s]+", "", x)
        let rest = x.trim_start_matches(|c: char| matches!(c, '#' | '>' | '*' | '-') || isspace(c));
        let s = strip(&rest.replace("**", "")).to_owned();
        if s.is_empty() {
            continue;
        }
        let n = s.chars().count();
        if n > LABEL {
            let head: String = s.chars().take(LABEL - 1).collect();
            return Some(format!("{}\u{2026}", head.trim_end_matches(isspace)));
        }
        return Some(s);
    }
    None
}

/// `erased_by(value)` is truthy.
fn erased(value: &Py) -> bool {
    matches!(value.get("erased"), Some(Py::Str(s)) if !s.is_empty())
}

fn gone(r: &str, state: &str, ty: &str, more: Vec<(&str, Py)>) -> Py {
    let mut out = pyjson::dict([
        ("id", Py::str(r)),
        ("type", Py::str(ty)),
        ("label", Py::None),
        ("available", Py::Bool(false)),
        ("state", Py::str(state)),
        ("why", Py::opt_str(why(state))),
        ("opens", Py::None),
    ]);
    for (k, v) in more {
        out.set(k, v);
    }
    out
}

fn is_post(family: Option<&str>, def: Option<&str>, link: bool) -> bool {
    family == Some("entry") && !link && def == Some("contribution")
}

/// The resolver for one answer. Whether a request is discovered work is the kept model's
/// (`work-discovered` acts; the record has no index on `about`).
pub(crate) struct Resolver<'a> {
    got: HashMap<String, Py>,
    found: &'a dyn Fn(&str) -> bool,
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(found: &'a dyn Fn(&str) -> bool) -> Self {
        Resolver {
            got: HashMap::new(),
            found,
        }
    }

    /// `of(ref)`.
    pub(crate) fn of(&mut self, rec: &mut Rec<'_, '_>, r: &str) -> R<Py> {
        if let Some(got) = self.got.get(r) {
            return Ok(got.clone());
        }
        let got = read(rec, r, self.found)?;
        self.got.insert(r.to_owned(), got.clone());
        Ok(got)
    }
}

fn link_of(rec: &mut Rec<'_, '_>, id: &str) -> R<Option<Option<String>>> {
    let mut got = None;
    rec.tx.query(LINK_OF, &[Param::Text(id)], &mut |row| {
        got = Some((text_col(row, 0)?, text_col(row, 1)?));
        Ok(Flow::Stop)
    })?;
    Ok(match got {
        Some((Some(_), relation)) => Some(relation),
        _ => None,
    })
}

/// `_where(turn)`.
fn place(rec: &mut Rec<'_, '_>, turn: &str) -> R<Vec<(&'static str, Py)>> {
    let mut scope = rec.scope();
    let homes = shared(mentis_ops::window::reads::homes_of(&mut scope, &[turn]))?;
    let home = homes.get(turn).cloned();
    let (number, name) = match &home {
        Some(h) => {
            let numbers = shared(mentis_ops::window::reads::numbers_of(
                &mut scope,
                &HashMap::from([(turn.to_owned(), h.clone())]),
            ))?;
            let names = mentis_ops::window::reads::names_of(&mut scope, &[h.as_str()])
                .map_err(|_| crate::artifacts::Stop::Forward("a name this can't read"))?;
            (numbers.get(turn).copied(), names.get(h).cloned())
        }
        None => (None, None),
    };
    Ok(vec![
        ("post", Py::str(turn)),
        ("conversation", Py::opt_str(home.as_deref())),
        ("conversation_name", Py::opt_str(name.as_deref())),
        ("number", number.map_or(Py::None, Py::int)),
    ])
}

/// `_post(entry, type_, label)`.
fn post(rec: &mut Rec<'_, '_>, id: &str, body: &Py, author: Option<&str>, ty: &str, label: Option<String>) -> R<Py> {
    let at = place(rec, id)?;
    if erased(body) {
        return Ok(gone(id, "erased", ty, at));
    }
    let Some(now) = rec.presented(id)? else {
        return fwd("a post that isn't there to present");
    };
    if now.deleted {
        return Ok(gone(id, "deleted", ty, at));
    }
    let words = match mentis_ops::post_search::flow_text(&now.body) {
        Ok(w) => w,
        Err(_) => return fwd("a post body this can't read"),
    };
    let said = line(Some(&words));
    let home = at.iter().any(|(k, v)| *k == "conversation" && v.truthy());
    let mut out = pyjson::dict([
        ("id", Py::str(id)),
        ("type", Py::str(ty)),
        ("label", Py::opt_str(label.or(said).as_deref())),
        ("excerpt", Py::opt_str(excerpt(Some(&words)).as_deref())),
        ("by_name", Py::opt_str(crate::resumption::status::alias_text(rec, author)?.as_deref())),
        ("available", Py::Bool(home)),
        ("state", Py::str("ok")),
        (
            "why",
            if home {
                Py::None
            } else {
                Py::str("This post is in no conversation, so it cannot be opened.")
            },
        ),
        ("opens", if home { Py::str("post") } else { Py::None }),
    ]);
    for (k, v) in at {
        out.set(k, v);
    }
    Ok(out)
}

/// `ladder._said(entry)`.
fn said(body: &Py) -> String {
    if let Some(Py::Str(t)) = body.get("text")
        && !strip(t).is_empty()
    {
        return t.clone();
    }
    if let Py::Dict(fields) = body {
        for (_, v) in fields {
            if let Py::Str(s) = v
                && !strip(s).is_empty()
            {
                return strip(s).to_owned();
            }
        }
    }
    String::new()
}

/// `ladder._name(entry)`.
fn named(body: &Py) -> Option<String> {
    match body.get("name") {
        Some(Py::Str(n)) if !strip(n).is_empty() => Some(n.clone()),
        _ => None,
    }
}

fn ok(id: &str, ty: &str, more: Vec<(&str, Py)>, label: Py, opens: Py) -> Py {
    let mut out = pyjson::dict([("id", Py::str(id)), ("type", Py::str(ty))]);
    for (k, v) in more {
        out.set(k, v);
    }
    out.set("label", label);
    out.set("available", Py::Bool(true));
    out.set("state", Py::str("ok"));
    out.set("why", Py::None);
    out.set("opens", opens);
    out
}

/// `_read(ref)`.
fn read(rec: &mut Rec<'_, '_>, r: &str, found: &dyn Fn(&str) -> bool) -> R<Py> {
    if r.starts_with("opr-") {
        return act(rec, r, found);
    }
    let Some(e) = rec.entry(r)? else {
        return Ok(gone(r, "missing", "unknown", vec![]));
    };
    if e.family.as_deref() == Some("admission") {
        return file(rec, r);
    }
    let link = link_of(rec, r)?;
    if is_post(e.family.as_deref(), e.def_name.as_deref(), link.is_some()) {
        return post(rec, r, &e.body, e.attributed_to.as_deref(), "post", None);
    }
    if erased(&e.body) {
        return Ok(gone(r, "erased", "unknown", vec![]));
    }
    let kind = Py::opt_str(e.def_name.as_deref());
    if let Some(relation) = link {
        let relation = match relation {
            Some(rel) => rel,
            None => "None".into(),
        };
        return Ok(ok(r, "link", vec![("kind", kind)], Py::Str(format!("a link ({relation})")), Py::None));
    }
    let plain = e.family.as_deref() == Some("entry");
    if plain && e.def_name.as_deref() == Some("conversation") {
        let mut scope = rec.scope();
        let names = mentis_ops::window::reads::names_of(&mut scope, &[r])
            .map_err(|_| crate::artifacts::Stop::Forward("a name this can't read"))?;
        let mut out = ok(r, "conversation", vec![], Py::opt_str(names.get(r).map(String::as_str)), Py::str("conversation"));
        // `conversation` sits after `label` in Python's dict
        if let Py::Dict(fields) = &mut out {
            let at = fields.iter().position(|(k, _)| k == "label").map_or(fields.len(), |i| i + 1);
            fields.insert(at, ("conversation".into(), Py::str(r)));
        }
        return Ok(out);
    }
    if plain && e.def_name.as_deref() == Some("participant") {
        let alias = crate::resumption::status::alias_text(rec, Some(r))?;
        return Ok(ok(r, "participant", vec![], Py::opt_str(alias.as_deref()), Py::None));
    }
    let label = named(&e.body).or_else(|| line(Some(&said(&e.body))));
    let knowing = match e.def_name.as_deref() {
        Some(k) => {
            let mut scope = rec.scope();
            shared(mentis_ops::resolve::knowing_of(&mut scope, k))?
        }
        None => None,
    };
    if knowing.is_some() {
        let status = {
            let mut scope = rec.scope();
            shared(mentis_ops::governance::adoption_status_of(&mut scope, r))?
        };
        let mut out = ok(r, "record", vec![("kind", kind)], Py::opt_str(label.as_deref()), Py::str("record"));
        if let Py::Dict(fields) = &mut out {
            let at = fields.iter().position(|(k, _)| k == "label").map_or(fields.len(), |i| i + 1);
            fields.insert(at, ("status".into(), Py::str(status)));
        }
        return Ok(out);
    }
    let label = match label {
        Some(l) => Py::Str(l),
        None => e.body.get("name").cloned().unwrap_or(Py::None),
    };
    Ok(ok(r, "entry", vec![("kind", kind)], label, Py::None))
}

/// `_file(ref)`: `describe(verify=False)`, and a held text file's opening words.
fn file(rec: &mut Rec<'_, '_>, r: &str) -> R<Py> {
    let e = rec.entry(r)?.ok_or(crate::artifacts::Stop::Forward("a file that vanished"))?;
    let body = &e.body;
    let content_held = body.get("content").and_then(Py::as_str) == Some("held");
    let env = match body.get("envelope") {
        Some(v @ Py::Dict(_)) => v.clone(),
        Some(v) if v.truthy() => return fwd("an envelope that isn't an object"),
        _ => Py::Dict(Vec::new()),
    };
    let name = env.get("claimed_name").cloned().unwrap_or(Py::None);
    let (state, digest) = if !content_held {
        ("not-held", None)
    } else if !rec.links_to(r, "purged")?.is_empty() {
        ("purged", None)
    } else {
        let digest = match body.get("locator").and_then(Py::as_str).and_then(|l| l.strip_prefix("sha256:")) {
            Some(d) if crate::artifacts::is_digest(d) => d.to_owned(),
            _ => return fwd("a held file whose digest this doesn't read"),
        };
        let path = rec.blob_path(&digest);
        (if path.is_file() { "held" } else { "held-but-missing" }, Some((digest, path)))
    };
    let held = state == "held";
    let text = match (held, &digest) {
        (true, Some((_, path))) => excerpt_of(path),
        _ => None,
    };
    Ok(pyjson::dict([
        ("id", Py::str(r)),
        ("type", Py::str("file")),
        ("label", if content_held { name.clone() } else { Py::None }),
        ("excerpt", if held { Py::opt_str(text.as_deref()) } else { Py::None }),
        ("available", Py::Bool(held)),
        ("state", Py::str(if held { "ok" } else { state })),
        ("why", if held { Py::None } else { Py::opt_str(why(state).or(why("unreadable"))) }),
        ("opens", if held { Py::str("file") } else { Py::None }),
        (
            "file",
            if held {
                pyjson::dict([
                    ("state", Py::str(state)),
                    ("name", name),
                    ("size", env.get("size").cloned().unwrap_or(Py::None)),
                    ("claimed_media_type", body.get("payload_type").cloned().unwrap_or(Py::None)),
                ])
            } else {
                Py::None
            },
        ),
    ]))
}

/// `_text_of(a)`: the opening of a held file whose bytes are text.
fn excerpt_of(path: &std::path::Path) -> Option<String> {
    use std::io::Read;
    let mut data = vec![0u8; EXCERPT_BYTES];
    let mut f = std::fs::File::open(path).ok()?;
    let mut n = 0;
    while n < data.len() {
        match f.read(&mut data[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(_) => return None,
        }
    }
    data.truncate(n);
    if data.contains(&0) {
        return None;
    }
    let words = match std::str::from_utf8(&data) {
        Ok(w) => w.to_owned(),
        Err(e) => {
            if e.valid_up_to() < data.len().saturating_sub(3) {
                return None;
            }
            std::str::from_utf8(&data[..e.valid_up_to()]).ok()?.to_owned()
        }
    };
    excerpt(Some(&words))
}

/// `_form_post(form)`.
fn form_post(rec: &mut Rec<'_, '_>, form: &str) -> R<Option<String>> {
    let Some(a) = rec.act(Some(form))? else {
        return Ok(None);
    };
    if let Some(t) = a.turn.filter(|t| !t.is_empty()) {
        return Ok(Some(t));
    }
    let attached: Option<Act> = rec
        .children(form)?
        .into_iter()
        .find(|c| c.is(DECISION_FORM_ATTACHED) && c.turn.as_deref().is_some_and(|t| !t.is_empty()));
    Ok(attached.and_then(|a| a.turn))
}

/// `_act(ref)`.
fn act(rec: &mut Rec<'_, '_>, r: &str, found: &dyn Fn(&str) -> bool) -> R<Py> {
    let Some(a) = rec.act(Some(r))? else {
        return Ok(gone(r, "missing", "unknown", vec![]));
    };
    if erased(&a.detail) {
        return Ok(gone(r, "erased", "unknown", vec![]));
    }
    let turn = if a.is("expectation-recorded") {
        match a.detail_get("form")? {
            Some(Py::Str(f)) if !f.is_empty() => form_post(rec, f)?,
            Some(v) if v.truthy() => return fwd("a form that isn't an id"),
            _ => a.turn.clone(),
        }
    } else if a.is(DECISION_FORM) {
        form_post(rec, r)?
    } else {
        a.turn.clone()
    };
    let (ty, words) = if a.is("expectation-recorded") {
        let found = found(r);
        let words = match a.detail_get("question")? {
            Some(Py::Str(q)) => Some(q.clone()),
            Some(v) if v.truthy() => return fwd("a question that isn't text"),
            _ => None,
        };
        (if found { "finding" } else { "request" }, words)
    } else if a.is("execution-started") {
        let alias = crate::resumption::status::alias_text(rec, a.actor.as_deref())?;
        return Ok(pyjson::dict([
            ("id", Py::str(r)),
            ("type", Py::str("run")),
            ("label", Py::Str(format!("{}'s run", alias.as_deref().unwrap_or("None")))),
            ("available", Py::Bool(true)),
            ("state", Py::str("ok")),
            ("opens", Py::None),
            ("why", Py::str("Its activity is under Working.")),
        ]));
    } else if a.is(DECISION_FORM) {
        ("request", None)
    } else {
        return Ok(pyjson::dict([
            ("id", Py::str(r)),
            ("type", Py::str("activity")),
            ("label", Py::Str(format!("a record of activity ({})", a.act.replace('-', " ")))),
            ("available", Py::Bool(true)),
            ("state", Py::str("ok")),
            ("opens", Py::None),
            ("why", Py::str("It has no page of its own to open.")),
        ]));
    };
    if let Some(t) = turn.as_deref().filter(|t| !t.is_empty())
        && let Some(e) = rec.entry(t)?
        && is_post(e.family.as_deref(), e.def_name.as_deref(), link_of(rec, t)?.is_some())
    {
        let label = if ty != "finding" { line(words.as_deref()) } else { None };
        let mut out = post(rec, t, &e.body, e.attributed_to.as_deref(), ty, label)?;
        out.set("id", Py::str(r));
        return Ok(out);
    }
    let label = line(words.as_deref()).or_else(|| line(a.because.as_deref()));
    Ok(pyjson::dict([
        ("id", Py::str(r)),
        ("type", Py::str(ty)),
        ("label", Py::opt_str(label.as_deref())),
        ("available", Py::Bool(false)),
        ("state", Py::str("ok")),
        ("why", Py::str("It is on no post, so there is nothing to open.")),
        ("opens", Py::None),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_excerpts_are_cut_as_python_cuts_them() {
        assert_eq!(line(Some("\n## **Title** here\nmore")), Some("Title here".into()));
        assert_eq!(line(Some("   \n- \n")), None);
        let long = "word ".repeat(200);
        let e = excerpt(Some(&long)).unwrap();
        assert!(e.ends_with('\u{2026}') && e.chars().count() <= EXCERPT + 1);
        assert_eq!(excerpt(Some("  short  ")), Some("short".into()));
    }
}
