//! What people fill in, read: `mentis.conversation.responses` as far as it reads -- a response set's
//! members, the block's rules as the UI's own fill check holds them (`render_check.answers`, from the
//! bundle, in QuickJS), the set's state, own words and interpretations.
//!
//! **One implementation for both sides.** Every function reads through a [`ReadScope`], so a read
//! route runs them on a reader and a write runs them inside the writer's transaction
//! (`mentis-server`'s `InTxn`). Nothing here writes.
//!
//! **A refusal is Python's own dictionary** ([`Stop::Refused`], `Refused.refusal`, keys in Python's
//! order), so a route answers it whole and a worker op says its `error`. What only Python could
//! word -- a body of a shape it raises on, a fill check the engine could not run -- is
//! [`Stop::Unowned`], and the caller forwards with nothing written.

use std::collections::{HashMap, HashSet};

use mentis_extract::{Bundle, Engines};
use mentis_record::{Flow, Id, Param, ReadScope};
use mentis_rules::Reading;

use crate::OpError;
use crate::pyjson::{self, Py, dict};
use crate::window::reads;

pub const RESPONSE_SET: &str = "response-set";
pub const ANSWER: &str = "answer";
pub const MARKED_READY: &str = "marked-ready";
pub const OWN_WORDS: &str = "own-words";
pub const INTERPRETATION: &str = "interpretation";
pub const INTERPRETATION_REPLY: &str = "interpretation-reply";
pub const TIMER_MARK: &str = "timer-mark";
pub const CONTRIBUTION: &str = "contribution";
pub const CONVERSATION: &str = "conversation";
pub const RESPONDS_TO: &str = "responds-to";
pub const IN_RESPONSE_SET: &str = "in-response-set";
pub const SHOWN_IN: &str = "shown-in";
const IN_CONVERSATION: &str = "in-conversation";
const SUPERSEDES: &str = "supersedes";
const DELETION: &str = "deletion";
/// `NOT_CHECKED_HERE`.
pub const NOT_CHECKED_HERE: &str = "not checked here";
/// The most successors `line_deletion` walks before the line is Python's.
const LINE_BOUND: usize = 512;

const ENTRY: &str = "SELECT family,def_name,link_relation,body,attributed_to,recorded_at \
     FROM entry WHERE id=?1";
const LINKS_TO: &str =
    "SELECT id,link_from FROM entry WHERE link_to=?1 AND link_relation=?2 ORDER BY seq";
const LINKS_FROM: &str =
    "SELECT id,link_to FROM entry WHERE link_from=?1 AND link_relation=?2 ORDER BY seq";
/// `_members`: by time, ties by each entry's last link, each entry once.
const MEMBERS: &str = "SELECT e.id,e.def_name,e.body,e.attributed_to,e.recorded_at \
 FROM entry e JOIN (SELECT link_from,MAX(seq) s FROM entry WHERE link_relation='in-response-set' AND link_to=?1 \
 GROUP BY link_from) l ON l.link_from=e.id ORDER BY e.recorded_at,l.s";

/// Every statement this module runs itself (`now_reads` and the aliases are `mentis-rules`').
pub const STATEMENTS: [&str; 4] = [ENTRY, LINKS_TO, LINKS_FROM, MEMBERS];

/// Why a reading or a write goes no further.
#[derive(Clone, Debug)]
pub enum Stop {
    /// `Refused(refusal)`: Python's dictionary.
    Refused(Py),
    /// A case whose answer is Python's to give.
    Unowned(&'static str),
    /// A read that failed.
    Op(OpError),
}

impl From<OpError> for Stop {
    fn from(e: OpError) -> Stop {
        Stop::Op(e)
    }
}

impl From<mentis_record::RecordError> for Stop {
    fn from(e: mentis_record::RecordError) -> Stop {
        Stop::Op(e.into())
    }
}

pub type Got<T> = Result<T, Stop>;

pub fn unowned<T>(why: &'static str) -> Got<T> {
    Err(Stop::Unowned(why))
}

/// `Refused({...})`.
pub fn refused<T, const N: usize>(items: [(&str, Py); N]) -> Got<T> {
    Err(Stop::Refused(dict(items)))
}

/// A refusal of its words alone.
pub fn refused_says<T>(error: impl Into<String>) -> Got<T> {
    refused([("error", Py::Str(error.into()))])
}

/// `repr(text)`, where Rust can say it as Python does.
pub fn repr(text: &str) -> Got<String> {
    pyjson::repr(text).ok_or(Stop::Unowned("text Rust can't quote as Python does"))
}

/// The engine and the bundle the blocks are checked with.
#[derive(Clone, Copy)]
pub struct Checker<'a> {
    pub engines: &'a Engines,
    pub bundle: &'a Bundle,
    /// `str(path)`, as `renderer.bundle` says it.
    pub path: &'a str,
}

impl Checker<'_> {
    fn call(&self, asked: &Py) -> Got<Py> {
        let answer = self
            .engines
            .answers(self.bundle, &asked.dumps())
            .map_err(|_| Stop::Unowned("a fill check the engine could not run"))?;
        match pyjson::loads(&answer) {
            Some(got @ Py::Dict(_)) => Ok(got),
            _ => unowned("a fill check's malformed result (Python words it)"),
        }
    }

    /// `render_check.answers(text, name, values)`: `{"checked": True, **got, "renderer": {...}}`.
    pub fn answers(&self, text: &str, name: &str, values: Py) -> Got<Py> {
        let got = self.call(&dict([
            ("text", Py::str(text)),
            ("name", Py::str(name)),
            ("values", values),
        ]))?;
        if !matches!(got.get("found"), Some(Py::Bool(_)))
            || !matches!(got.get("fields"), Some(Py::List(_)))
        {
            return unowned("a fill check's malformed result (Python words it)");
        }
        let mut out = dict([("checked", Py::Bool(true))]);
        if let Py::Dict(items) = got {
            for (key, value) in items {
                out.set(&key, value);
            }
        }
        out.set(
            "renderer",
            dict([
                ("bundle", Py::str(self.path)),
                ("sha256", Py::str(&self.bundle.digest[..16])),
            ]),
        );
        Ok(out)
    }

    /// `render_check.fill_of(block)`: `{"checked": True, "fillable": .., "fields": [..]}`.
    pub fn fill_of(&self, kind: &str, info: &str, body: &str, closed: bool) -> Got<Py> {
        let got = self.call(&dict([(
            "block",
            dict([
                ("type", Py::str(kind)),
                ("info", Py::str(info)),
                ("body", Py::str(body)),
                ("closed", Py::Bool(closed)),
            ]),
        )]))?;
        if !matches!(got.get("fillable"), Some(Py::Bool(_)))
            || !matches!(got.get("fields"), Some(Py::List(_)))
        {
            return unowned("a fill reader's malformed result (Python words it)");
        }
        let mut out = dict([("checked", Py::Bool(true))]);
        if let Py::Dict(items) = got {
            for (key, value) in items {
                out.set(&key, value);
            }
        }
        Ok(out)
    }
}

// -- the record ----------------------------------------------------------------------------------

/// One entry as these reads take it.
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub family: Option<String>,
    pub def_name: Option<String>,
    pub is_link: bool,
    pub body: Py,
    pub by: Option<String>,
    pub at: Py,
}

impl Entry {
    /// `is_node(entry)`.
    pub fn is_node(&self) -> bool {
        self.family.as_deref() == Some("entry") && !self.is_link
    }

    pub fn is_kind(&self, kind: &str) -> bool {
        self.is_node() && self.def_name.as_deref() == Some(kind)
    }
}

pub fn entry(scope: &mut dyn ReadScope, id: &str) -> Got<Option<Entry>> {
    let mut found = None;
    let mut body = None;
    scope.query(ENTRY, &[Param::Text(id)], &mut |r| {
        found = Some(Entry {
            id: id.to_owned(),
            family: reads::text(r, 0)?,
            def_name: reads::text(r, 1)?,
            is_link: reads::text(r, 2)?.is_some(),
            body: Py::None,
            by: reads::text(r, 4)?,
            at: reads::number(r, 5)?,
        });
        body = reads::text(r, 3)?;
        Ok(Flow::Stop)
    })?;
    if let (Some(e), Some(body)) = (found.as_mut(), body) {
        e.body = pyjson::loads(&body).ok_or(Stop::Unowned("a body Python has to read"))?;
    }
    Ok(found)
}

/// `responses._one(corpus, eid, kind, what)`.
pub fn one(scope: &mut dyn ReadScope, eid: &str, kind: &str, what: &str) -> Got<Entry> {
    let got = if eid.is_empty() {
        None
    } else {
        entry(scope, eid)?
    };
    let Some(e) = got.filter(Entry::is_node) else {
        return refused([
            ("error", Py::Str(format!("the record holds no such {what}"))),
            ("ref", Py::str(eid)),
        ]);
    };
    if e.def_name.as_deref() != Some(kind) {
        return refused([
            ("error", Py::Str(format!("{eid} is not a {what}"))),
            ("ref", Py::str(eid)),
            ("kind", Py::opt_str(e.def_name.as_deref())),
        ]);
    }
    Ok(e)
}

/// `responses._set`.
pub fn the_set(scope: &mut dyn ReadScope, sid: &str) -> Got<Entry> {
    one(scope, sid, RESPONSE_SET, "response set")
}

/// A set's body, with what every reading of a set takes from it.
#[derive(Clone, Debug)]
pub struct Set {
    pub id: String,
    pub body: Py,
    /// `sb["post"]`.
    pub root: String,
}

impl Set {
    pub fn of(e: Entry) -> Got<Set> {
        let Some(root) = e.body.get("post").and_then(Py::as_str).map(str::to_owned) else {
            return unowned("a response set naming no post");
        };
        Ok(Set {
            id: e.id,
            body: e.body,
            root,
        })
    }

    pub fn get(&self, key: &str) -> Py {
        self.body.get(key).cloned().unwrap_or(Py::None)
    }

    /// `sb["block"]`.
    pub fn block(&self) -> Got<&str> {
        match self.body.get("block") {
            Some(Py::Str(b)) => Ok(b),
            _ => unowned("a set whose block isn't a name"),
        }
    }

    /// `sb.get("part", 0)`.
    pub fn part(&self) -> Py {
        self.body.get("part").cloned().unwrap_or_else(|| Py::int(0))
    }

    pub fn mode(&self) -> Option<&str> {
        self.body.get("mode").and_then(Py::as_str)
    }

    pub fn holder(&self) -> Option<&str> {
        self.body.get("holder").and_then(Py::as_str)
    }
}

pub fn read_set(scope: &mut dyn ReadScope, sid: &str) -> Got<Set> {
    Set::of(the_set(scope, sid)?)
}

pub fn links_to(scope: &mut dyn ReadScope, to: &str, relation: &str) -> Got<Vec<(String, String)>> {
    links(scope, LINKS_TO, to, relation)
}

pub fn links_from(
    scope: &mut dyn ReadScope,
    from: &str,
    relation: &str,
) -> Got<Vec<(String, String)>> {
    links(scope, LINKS_FROM, from, relation)
}

fn links(
    scope: &mut dyn ReadScope,
    sql: &'static str,
    key: &str,
    relation: &str,
) -> Got<Vec<(String, String)>> {
    let mut out = Vec::new();
    scope.query(sql, &[Param::Text(key), Param::Text(relation)], &mut |r| {
        out.push((
            reads::text(r, 0)?.unwrap_or_default(),
            reads::text(r, 1)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

/// `cv.conversation_of(turn)`.
pub fn conversation_of(scope: &mut dyn ReadScope, turn: &str) -> Got<Option<String>> {
    Ok(links_from(scope, turn, IN_CONVERSATION)?
        .into_iter()
        .next()
        .map(|(_, to)| to))
}

/// A link that something else superseded isn't counted, which these walks leave to Python.
fn counted(scope: &mut dyn ReadScope, link: &str) -> Got<()> {
    if links_to(scope, link, SUPERSEDES)?.is_empty() {
        Ok(())
    } else {
        unowned("a superseded supersession")
    }
}

/// `responses.post_root(corpus, version)`: `history(version)[0]`.
pub fn post_root(scope: &mut dyn ReadScope, version: &str) -> Got<String> {
    let mut at = version.to_owned();
    let mut seen = HashSet::from([at.clone()]);
    loop {
        let older = links_from(scope, &at, SUPERSEDES)?;
        let Some((link, to)) = older.last() else {
            return Ok(at);
        };
        counted(scope, link)?;
        if !seen.insert(to.clone()) {
            return Ok(at);
        }
        if seen.len() > LINE_BOUND {
            return unowned("a line of more versions than this walks");
        }
        at = to.clone();
    }
}

/// `versions.presented(...)` of one entry, or `None` where the record holds none.
pub fn reading(scope: &mut dyn ReadScope, id: &str) -> Got<Option<Reading>> {
    let key = Id(id.to_owned());
    let mut got = mentis_rules::now_reads(scope, std::slice::from_ref(&key))?;
    match got.remove(&key) {
        Some(r) if r.python_says => unowned("an entry `presented` reads its own way"),
        other => Ok(other),
    }
}

/// A deletion record, as a refusal or a view names it.
#[derive(Clone, Debug)]
pub struct Deletion {
    pub record: String,
    pub at: f64,
    pub by: Option<String>,
}

impl Deletion {
    /// `{"record", "at", "by"}`.
    pub fn view(&self) -> Py {
        dict([
            ("record", Py::str(&self.record)),
            ("at", Py::Float(self.at)),
            ("by", Py::opt_str(self.by.as_deref())),
        ])
    }
}

/// `versions.deletion_of(corpus, root)` of a Turn, which keeps its identity at the root.
pub fn deletion_of(scope: &mut dyn ReadScope, root: &str) -> Got<Option<Deletion>> {
    Ok(reading(scope, root)?
        .and_then(|r| r.deleted)
        .map(|d| Deletion {
            record: d.record.0,
            at: d.at,
            by: d.by.map(|b| b.0),
        }))
}

/// `versions.line_deletion`: the earliest deletion ending any line that leads on from `eid`.
fn line_deletion(scope: &mut dyn ReadScope, eid: &str) -> Got<Option<(String, f64)>> {
    let mut seen = HashSet::from([eid.to_owned()]);
    let mut todo = vec![eid.to_owned()];
    let mut found: Option<(String, f64)> = None;
    while let Some(cur) = todo.pop() {
        for (link, from) in links_to(scope, &cur, SUPERSEDES)? {
            counted(scope, &link)?;
            if !seen.insert(from.clone()) {
                continue;
            }
            if seen.len() > LINE_BOUND {
                return unowned("a line of more versions than this walks");
            }
            let Some(next) = entry(scope, &from)? else {
                continue;
            };
            if next.is_kind(DELETION) {
                let Py::Float(at) = next.at else {
                    return unowned("a deletion whose time isn't a number");
                };
                // `min` keeps the first of equals; the order among equal times is Python's.
                match &found {
                    Some((_, held)) if *held == at => {
                        return unowned("two deletions of one line at one moment");
                    }
                    Some((_, held)) if *held < at => {}
                    _ => found = Some((from, at)),
                }
            } else {
                todo.push(from);
            }
        }
    }
    Ok(found)
}

/// `responses._inert(corpus, root)`: refused on a post whose line was deleted.
pub fn inert(scope: &mut dyn ReadScope, root: &str) -> Got<()> {
    inert_saying(
        scope,
        root,
        "the post this block is in was deleted, so it accepts no new answers; what was already \
         answered is kept as history",
    )
}

/// `inert_refusal(corpus, root)` of a Turn, said in the words a write gives for it.
pub fn inert_saying(scope: &mut dyn ReadScope, root: &str, words: &str) -> Got<()> {
    let Some(e) = entry(scope, root)? else {
        return Ok(());
    };
    if !e.is_node() || e.def_name.as_deref() != Some(CONTRIBUTION) {
        return unowned("a set whose post isn't a Turn");
    }
    let said = match deletion_of(scope, root)? {
        Some(d) => Some((d.record, d.at)),
        None => line_deletion(scope, root)?,
    };
    let Some((deletion, at)) = said else {
        return Ok(());
    };
    // `{**refusal, "error": ..., "source_deleted": True}`: `error` keeps its place.
    refused([
        ("error", Py::str(words)),
        ("entry", Py::str(root)),
        ("deletion", Py::Str(deletion)),
        ("deleted_at", Py::Float(at)),
        ("source_deleted", Py::Bool(true)),
    ])
}

/// `current_version(corpus, root)`: its id and the body it holds.
pub fn current_version(scope: &mut dyn ReadScope, root: &str) -> Got<(String, Py)> {
    let Some(now) = reading(scope, root)? else {
        return unowned("a post the record doesn't hold");
    };
    let id = now
        .revision
        .as_ref()
        .map_or_else(|| root.to_owned(), |v| v.current.0.clone());
    if now.deleted.is_none() {
        let body = pyjson::loads(&now.body_json)
            .ok_or(Stop::Unowned("a body Python has to read"))?;
        return Ok((id, body));
    }
    // A deleted line's current version keeps its own words; only its presented reading is blank.
    let Some(held) = entry(scope, &id)? else {
        return unowned("a version the record doesn't hold");
    };
    Ok((id, held.body))
}

/// `part_text(version, part)`.
pub fn part_text(body: &Py, part: &Py) -> Got<Option<String>> {
    let index = match part {
        Py::Int(digits) => match digits.parse::<usize>() {
            Ok(i) => i,
            Err(_) => return Ok(None),
        },
        _ => return Ok(None),
    };
    let parts = match body.get("parts") {
        Some(Py::List(items)) => items,
        None => return Ok(None),
        Some(p) if !p.truthy() => return Ok(None),
        Some(_) => return unowned("a Turn whose parts aren't a list"),
    };
    match parts.get(index) {
        Some(p) if !p.is_dict() => unowned("a part that isn't an object"),
        Some(p) if p.get("type").and_then(Py::as_str) == Some("text") => match p.get("text") {
            Some(Py::Str(t)) => Ok(Some(t.clone())),
            None | Some(Py::None) => Ok(None),
            Some(_) => unowned("a text part whose text isn't text"),
        },
        _ => Ok(None),
    }
}

/// `_block_check(corpus, root, part, block, values)`: (check, version id).
pub fn block_check(
    scope: &mut dyn ReadScope,
    checker: Checker<'_>,
    root: &str,
    part: &Py,
    block: &str,
    values: Py,
) -> Got<(Py, String)> {
    let (version, body) = current_version(scope, root)?;
    let Some(text) = part_text(&body, part)? else {
        return refused([
            ("error", Py::str("that post has no such text part")),
            ("post", Py::str(root)),
            ("part", part.clone()),
        ]);
    };
    Ok((checker.answers(&text, block, values)?, version))
}

fn strings(v: &Py) -> Got<Vec<String>> {
    let Some(items) = v.as_list() else {
        return unowned("a list of words that isn't a list");
    };
    items
        .iter()
        .map(|i| match i {
            Py::Str(s) => Ok(s.clone()),
            _ => unowned("a list of words holding something else"),
        })
        .collect()
}

/// `_refuse_unsaveable(check, block)` of a check that ran.
pub fn refuse_unsaveable(check: &Py, block: &str) -> Got<()> {
    let of = |key: &str| check.get(key).cloned().unwrap_or(Py::None);
    if of("found") == Py::Bool(false) {
        return refused([
            (
                "error",
                Py::Str(format!("no block in this post says name={block}")),
            ),
            ("block", Py::str(block)),
        ]);
    }
    match check.get("saveable") {
        Some(Py::Bool(true)) => {}
        Some(Py::Bool(false)) => {
            let why = of("why");
            return refused([
                (
                    "error",
                    Py::Str(format!(
                        "what is filled in this block cannot be saved: {}",
                        strings(&why)?.join("; ")
                    )),
                ),
                ("block", Py::str(block)),
                ("why", why),
            ]);
        }
        _ => return unowned("a fill check saying nothing of what is saveable"),
    }
    match check.get("refused") {
        Some(v) if !v.truthy() => Ok(()),
        Some(Py::List(items)) => {
            let mut said = Vec::new();
            for r in items {
                match r.get("msg") {
                    Some(Py::Str(m)) => said.push(m.clone()),
                    _ => return unowned("a fill refusal with no words"),
                }
            }
            refused([
                ("error", Py::Str(said.join("; "))),
                ("block", Py::str(block)),
                ("refused", Py::List(items.clone())),
            ])
        }
        _ => unowned("a fill check whose refusals aren't a list"),
    }
}

/// `_recorded_check(check, field)`: the field's own problems, as an answer keeps them.
pub fn recorded_check(check: &Py, field: &str) -> Got<Py> {
    if !check.get("checked").is_some_and(Py::truthy) {
        return Ok(dict([
            ("checked", Py::Bool(false)),
            ("says", Py::str(NOT_CHECKED_HERE)),
            ("why_not", check.get("why_not").cloned().unwrap_or(Py::None)),
        ]));
    }
    let Some(problems) = check.get("problems").and_then(Py::as_list) else {
        return unowned("a fill check without its problems");
    };
    let mut mine = Vec::new();
    for p in problems {
        let (Some(of), Some(msg)) = (p.get("field"), p.get("msg")) else {
            return unowned("a fill problem Python raises on");
        };
        if of.as_str() == Some(field) {
            mine.push(msg.clone());
        }
    }
    let sha = check
        .get("renderer")
        .and_then(|r| r.get("sha256"))
        .cloned()
        .unwrap_or(Py::None);
    Ok(dict([
        ("checked", Py::Bool(true)),
        ("problems", Py::List(mine)),
        ("renderer", sha),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unchecked_field_keeps_the_checkers_explanation() {
        let check = dict([
            ("checked", Py::Bool(false)),
            ("why_not", Py::str("the renderer was unavailable")),
        ]);

        let recorded = recorded_check(&check, "choice").unwrap();

        assert_eq!(
            recorded.dumps(),
            r#"{"checked": false, "says": "not checked here", "why_not": "the renderer was unavailable"}"#
        );
    }
}

// -- sets ----------------------------------------------------------------------------------------

/// `sets_on(cv, root)` for a post's root: every response set responding to it, in link order.
pub fn sets_on(scope: &mut dyn ReadScope, root: &str) -> Got<Vec<Entry>> {
    let mut out = Vec::new();
    for (_, from) in links_to(scope, root, RESPONDS_TO)? {
        let Some(e) = entry(scope, &from)? else {
            continue;
        };
        if e.def_name.as_deref() == Some(RESPONSE_SET) {
            out.push(e);
        }
    }
    Ok(out)
}

/// One member of a set.
#[derive(Clone, Debug)]
pub struct Member {
    pub id: String,
    pub kind: String,
    pub body: Py,
    pub by: Option<String>,
    pub at: Py,
}

impl Member {
    pub fn get(&self, key: &str) -> Py {
        self.body.get(key).cloned().unwrap_or(Py::None)
    }

    pub fn time(&self) -> Got<f64> {
        match &self.at {
            Py::Float(x) => Ok(*x),
            _ => unowned("an entry whose recorded_at isn't a number"),
        }
    }

    /// `body.get("replaces") or []`, ids.
    pub fn replaced(&self) -> Got<Vec<String>> {
        match self.body.get("replaces") {
            None => Ok(Vec::new()),
            Some(v) if !v.truthy() => Ok(Vec::new()),
            Some(v) => strings(v),
        }
    }

    fn replaced_list(&self) -> Got<Py> {
        Ok(Py::List(
            self.replaced()?.into_iter().map(Py::Str).collect(),
        ))
    }
}

/// Every member of a set, every Kind, in `_members`' order.
pub fn all_members(scope: &mut dyn ReadScope, sid: &str) -> Got<Vec<Member>> {
    let mut out = Vec::new();
    let mut bodies = Vec::new();
    scope.query(MEMBERS, &[Param::Text(sid)], &mut |r| {
        bodies.push(reads::text(r, 2)?);
        out.push(Member {
            id: reads::text(r, 0)?.unwrap_or_default(),
            kind: reads::text(r, 1)?.unwrap_or_default(),
            body: Py::None,
            by: reads::text(r, 3)?,
            at: reads::number(r, 4)?,
        });
        Ok(Flow::Continue)
    })?;
    for (member, body) in out.iter_mut().zip(bodies) {
        let body = body.ok_or(Stop::Unowned("a member with no body"))?;
        member.body = pyjson::loads(&body).ok_or(Stop::Unowned("a body Python has to read"))?;
    }
    Ok(out)
}

pub fn of_kind<'a>(all: &'a [Member], kind: &str) -> Vec<&'a Member> {
    all.iter().filter(|m| m.kind == kind).collect()
}

/// `_members(corpus, sid, kind)`.
pub fn members(scope: &mut dyn ReadScope, sid: &str, kind: &str) -> Got<Vec<Member>> {
    let mut all = all_members(scope, sid)?;
    all.retain(|m| m.kind == kind);
    Ok(all)
}

/// `heads(answers)`: per field, in first-seen order, the answers nothing replaces.
pub fn heads<'a>(answers: &[&'a Member]) -> Got<Vec<(String, Vec<&'a Member>)>> {
    let mut replaced = HashSet::new();
    for a in answers {
        replaced.extend(a.replaced()?);
    }
    let mut out: Vec<(String, Vec<&Member>)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for a in answers {
        if replaced.contains(&a.id) {
            continue;
        }
        let Some(Py::Str(field)) = a.body.get("field") else {
            return unowned("an answer whose field isn't a name");
        };
        let i = *at.entry(field.clone()).or_insert_with(|| {
            out.push((field.clone(), Vec::new()));
            out.len() - 1
        });
        out[i].1.push(a);
    }
    Ok(out)
}

/// `words_heads`: the own words no later version replaces.
pub fn words_heads<'a>(words: &[&'a Member]) -> Got<Vec<&'a Member>> {
    let mut replaced = HashSet::new();
    for w in words {
        replaced.extend(w.replaced()?);
    }
    Ok(words
        .iter()
        .filter(|w| !replaced.contains(&w.id))
        .copied()
        .collect())
}

/// `shown_in(cv, sid)`.
pub fn shown_in(scope: &mut dyn ReadScope, sid: &str) -> Got<Vec<String>> {
    Ok(links_from(scope, sid, SHOWN_IN)?
        .into_iter()
        .map(|(_, to)| to)
        .collect())
}

/// The aliases `by_alias` says, one read for all.
pub struct Names(HashMap<String, String>);

impl Names {
    pub fn of<'a>(
        scope: &mut dyn ReadScope,
        ids: impl IntoIterator<Item = Option<&'a str>>,
    ) -> Got<Names> {
        let mut seen = HashSet::new();
        let ids: Vec<Id> = ids
            .into_iter()
            .flatten()
            .filter(|id| seen.insert((*id).to_owned()))
            .map(|id| Id(id.to_owned()))
            .collect();
        Ok(Names(crate::lists::aliases_of(scope, &ids)?))
    }

    /// `cv.alias(by)`.
    pub fn alias(&self, by: Option<&str>) -> Py {
        by.map_or(Py::None, |by| {
            Py::str(self.0.get(by).map_or(by, String::as_str))
        })
    }
}

/// `_row(cv, a)`: one answer.
pub fn answer_row(a: &Member, names: &Names) -> Got<Py> {
    let (Some(field), Some(value)) = (a.body.get("field"), a.body.get("value")) else {
        return unowned("an answer Python raises on");
    };
    Ok(dict([
        ("answer", Py::str(&a.id)),
        ("field", field.clone()),
        ("value", value.clone()),
        ("note", a.get("note")),
        ("replaces", a.replaced_list()?),
        ("version", a.get("version")),
        ("by", Py::opt_str(a.by.as_deref())),
        ("by_alias", names.alias(a.by.as_deref())),
        ("at", a.at.clone()),
        ("check", a.get("check")),
        ("conversation", a.get("conversation")),
    ]))
}

/// `_words_row(cv, w)`.
pub fn words_row(w: &Member, names: &Names) -> Got<Py> {
    let Some(text) = w.body.get("text") else {
        return unowned("own words Python raises on");
    };
    Ok(dict([
        ("words", Py::str(&w.id)),
        ("text", text.clone()),
        ("replaces", w.replaced_list()?),
        ("conversation", w.get("conversation")),
        ("by", Py::opt_str(w.by.as_deref())),
        ("by_alias", names.alias(w.by.as_deref())),
        ("at", w.at.clone()),
    ]))
}

// -- interpretations -----------------------------------------------------------------------------

/// `{field id: declaration}` of a check's fields, or nothing where the block isn't found.
pub fn declared(check: &Py) -> Got<Vec<(String, Py)>> {
    if !check.get("found").is_some_and(Py::truthy) {
        return Ok(Vec::new());
    }
    let Some(fields) = check.get("fields").and_then(Py::as_list) else {
        return unowned("a fill check without its fields");
    };
    let mut out: Vec<(String, Py)> = Vec::new();
    for f in fields {
        let Some(Py::Str(id)) = f.get("id") else {
            return unowned("a field Python keys by something else");
        };
        match out.iter_mut().find(|(held, _)| held == id) {
            Some((_, held)) => *held = f.clone(),
            None => out.push((id.clone(), f.clone())),
        }
    }
    Ok(out)
}

/// `_fields_now(corpus, root, part, block)`: the block's fields at the post's current version.
pub fn fields_now(
    scope: &mut dyn ReadScope,
    checker: Checker<'_>,
    root: &str,
    part: &Py,
    block: &str,
) -> Got<Option<Vec<(String, Py)>>> {
    let (check, _) = block_check(scope, checker, root, part, block, Py::Dict(Vec::new()))?;
    if !check.get("checked").is_some_and(Py::truthy) {
        return Ok(None);
    }
    declared(&check).map(Some)
}

/// `replies_in`: each interpretation's first reply.
pub fn replies(all: &[Member]) -> Got<HashMap<String, &Member>> {
    let mut out = HashMap::new();
    for r in all.iter().filter(|m| m.kind == INTERPRETATION_REPLY) {
        let Some(Py::Str(of)) = r.body.get("interpretation") else {
            return unowned("a reply naming no interpretation");
        };
        out.entry(of.clone()).or_insert(r);
    }
    Ok(out)
}

/// `_out_of_date(i, now)`: whether what this interpretation read is still there to apply.
pub fn out_of_date(body: &Py, now: Option<&[(String, Py)]>) -> Got<(Py, Py)> {
    let Some(now) = now else {
        return Ok((Py::None, Py::None));
    };
    let Some(p) = body.get("proposes") else {
        return unowned("an interpretation proposing nothing");
    };
    let field = |id: &str| now.iter().find(|(held, _)| held == id).map(|(_, f)| f);
    let stale = |why: &str| (Py::Bool(true), Py::str(why));
    match p.get("type").and_then(Py::as_str) {
        Some("set-field") => {
            let Some(Py::Str(id)) = p.get("field") else {
                return unowned("a proposed field that isn't a name");
            };
            let Some(f) = field(id) else {
                return Ok(stale("the form no longer has this field"));
            };
            match body.get("mapped") {
                Some(mapped) if *mapped != Py::None && !same_value(f, mapped) => {
                    Ok(stale("this field changed after it was read"))
                }
                _ => Ok((Py::Bool(false), Py::None)),
            }
        }
        Some("add-field") => {
            let Some(Py::Str(id)) = p.get("field").and_then(|f| f.get("id")) else {
                return unowned("a proposed field with no id");
            };
            if field(id).is_some() {
                return Ok(stale("the form has this field now"));
            }
            Ok((Py::Bool(false), Py::None))
        }
        Some(_) => Ok((Py::Bool(false), Py::None)),
        None => unowned("an interpretation proposing nothing"),
    }
}

/// Python's `==` between two values read from JSON: a dictionary's order doesn't count, and a
/// number equals the same number however it is written.
pub fn same_value(a: &Py, b: &Py) -> bool {
    let number = |v: &Py| match v {
        Py::Int(n) => n.parse::<f64>().ok(),
        Py::Float(x) => Some(*x),
        Py::Bool(x) => Some(if *x { 1.0 } else { 0.0 }),
        _ => None,
    };
    match (a, b) {
        (Py::Dict(x), Py::Dict(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|w| same_value(v, w)))
        }
        (Py::List(x), Py::List(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(v, w)| same_value(v, w))
        }
        (Py::Int(x), Py::Int(y)) => x == y,
        _ => match (number(a), number(b)) {
            (Some(x), Some(y)) => x == y,
            _ => a == b,
        },
    }
}

/// `text[start:end]` in code points.
fn slice(text: &str, start: &Py, end: &Py) -> Got<String> {
    let index = |v: &Py| match v {
        Py::Int(n) => n.parse::<usize>().ok(),
        _ => None,
    };
    let (Some(start), Some(end)) = (index(start), index(end)) else {
        return unowned("a passage whose edges aren't places in the text");
    };
    Ok(text
        .chars()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect())
}

/// `interpretation_view(cv, i, now, replies)`.
pub fn interpretation_view(
    scope: &mut dyn ReadScope,
    i: &Member,
    now: Option<&[(String, Py)]>,
    replies: &HashMap<String, &Member>,
    names: &Names,
) -> Got<Py> {
    let b = &i.body;
    let Some(Py::Str(words)) = b.get("words") else {
        return unowned("an interpretation citing no words");
    };
    let w = entry(scope, words)?;
    let text = match &w {
        Some(w) => match w.body.get("text") {
            Some(Py::Str(t)) => t.clone(),
            _ => return unowned("own words Python raises on"),
        },
        None => String::new(),
    };
    let Some(cited) = b.get("passage") else {
        return unowned("an interpretation citing no passage");
    };
    let (Some(start), Some(end)) = (cited.get("start"), cited.get("end")) else {
        return unowned("a passage Python raises on");
    };
    let r = replies.get(&i.id).copied();
    let (stale, why) = out_of_date(b, now)?;
    let outcome = match r {
        Some(r) => Some(
            r.body
                .get("outcome")
                .cloned()
                .ok_or(Stop::Unowned("a reply with no outcome"))?,
        ),
        None => None,
    };
    let Some(proposes) = b.get("proposes") else {
        return unowned("an interpretation proposing nothing");
    };
    let reply = match r {
        Some(r) => dict([
            ("reply", Py::str(&r.id)),
            ("by", Py::opt_str(r.by.as_deref())),
            ("at", r.at.clone()),
            ("answer", r.get("answer")),
            ("changed_to", r.get("changed_to")),
            ("reason", r.get("reason")),
        ]),
        None => Py::None,
    };
    let state = match &outcome {
        Some(outcome) => outcome.clone(),
        None if stale.truthy() => Py::str("out of date"),
        None => Py::str("pending"),
    };
    Ok(dict([
        ("interpretation", Py::str(&i.id)),
        ("by", Py::opt_str(i.by.as_deref())),
        ("by_alias", names.alias(i.by.as_deref())),
        ("at", i.at.clone()),
        ("words", Py::str(words)),
        (
            "for",
            w.as_ref()
                .map_or(Py::None, |w| Py::opt_str(w.by.as_deref())),
        ),
        ("passage", cited.clone()),
        ("excerpt", Py::Str(slice(&text, start, end)?)),
        ("proposes", proposes.clone()),
        ("version", i.get("version")),
        ("check", i.get("check")),
        ("status", outcome.unwrap_or_else(|| Py::str("pending"))),
        ("reply", reply),
        ("out_of_date", stale),
        ("why_out_of_date", why),
        ("state", state),
    ]))
}

/// `state(cv, sid)`: the set as it stands, computed from its entries.
pub fn state(scope: &mut dyn ReadScope, checker: Checker<'_>, sid: &str) -> Got<Py> {
    let set = read_set(scope, sid)?;
    let gone = deletion_of(scope, &set.root)?;
    let all = all_members(scope, sid)?;
    let names = Names::of(scope, all.iter().map(|m| m.by.as_deref()))?;
    let answers = of_kind(&all, ANSWER);
    let heads = heads(&answers)?;
    let mut fields = Vec::new();
    let mut current = Vec::new();
    let mut conflicts: Vec<String> = Vec::new();
    for (field, xs) in &heads {
        let rows = xs
            .iter()
            .map(|a| answer_row(a, &names))
            .collect::<Got<Vec<_>>>()?;
        let single = rows.len() == 1;
        let of = |key: &str| {
            if single {
                rows[0].get(key).cloned().unwrap_or(Py::None)
            } else {
                Py::None
            }
        };
        if single {
            current.push((field.clone(), of("value")));
        } else {
            conflicts.push(field.clone());
        }
        fields.push((
            field.clone(),
            dict([
                ("value", of("value")),
                ("answer", of("answer")),
                ("heads", Py::List(rows)),
                ("conflict", Py::Bool(!single)),
            ]),
        ));
    }
    conflicts.sort();
    let readies = of_kind(&all, MARKED_READY);
    let last = readies.last().copied();
    let mut covers: Vec<String> = heads
        .iter()
        .filter(|(_, xs)| xs.len() == 1)
        .map(|(_, xs)| xs[0].id.clone())
        .collect();
    covers.sort();
    let (ready, marked) = match last {
        Some(last) => {
            let Some(listed) = last.body.get("answers") else {
                return unowned("a marked-ready covering nothing it says");
            };
            let mut said = strings(listed)?;
            said.sort();
            (
                said == covers && conflicts.is_empty(),
                dict([
                    ("entry", Py::str(&last.id)),
                    ("by", Py::opt_str(last.by.as_deref())),
                    ("at", last.at.clone()),
                    ("answers", listed.clone()),
                ]),
            )
        }
        None => (false, Py::None),
    };
    let block = set.block()?.to_owned();
    let mut out = dict([
        ("set", Py::str(sid)),
        ("post", Py::str(&set.root)),
        ("part", set.get("part")),
        ("block", Py::str(&block)),
        ("type", set.get("type")),
        ("mode", set.get("mode")),
        ("holder", set.get("holder")),
        ("fields", Py::Dict(fields)),
        (
            "conflicts",
            Py::List(conflicts.iter().map(Py::str).collect()),
        ),
        ("answers", Py::int(answers.len())),
        ("ready", Py::Bool(ready)),
        ("marked_ready", marked),
        (
            "source_deleted",
            gone.as_ref().map_or(Py::None, Deletion::view),
        ),
    ]);
    out.set("changed_since_ready", Py::Bool(last.is_some() && !ready));
    out.set("started_from", set.get("started_from"));
    out.set(
        "shown_in",
        Py::List(shown_in(scope, sid)?.into_iter().map(Py::Str).collect()),
    );
    if gone.is_some() {
        out.set("checked", Py::Bool(false));
        out.set("why_not", Py::str("the source post was deleted"));
        out.set("valid", Py::None);
        out.set("missing", Py::None);
        out.set("problems", Py::None);
        return with_words(scope, &all, &names, out, None);
    }
    let (check, version) = block_check(
        scope,
        checker,
        &set.root,
        &set.part(),
        &block,
        Py::Dict(current),
    )?;
    out.set("version", Py::str(&version));
    // Each head row says whether it was given against an earlier version.
    if let Py::Dict(items) = &mut out
        && let Some((_, Py::Dict(fields))) = items.iter_mut().find(|(k, _)| k == "fields")
    {
        for (_, field) in fields {
            let Py::Dict(field) = field else { continue };
            let Some((_, Py::List(rows))) = field.iter_mut().find(|(k, _)| k == "heads") else {
                continue;
            };
            for row in rows {
                let earlier = row.get("version").and_then(Py::as_str) != Some(version.as_str());
                row.set("earlier_version", Py::Bool(earlier));
            }
        }
    }
    let of = |key: &str| {
        check
            .get(key)
            .cloned()
            .ok_or(Stop::Unowned("a fill check without what a state says"))
    };
    out.set("checked", Py::Bool(true));
    out.set(
        "valid",
        Py::Bool(of("valid")?.truthy() && conflicts.is_empty()),
    );
    for key in ["missing", "problems", "refused", "not_asked", "saveable", "why"] {
        out.set(key, of(key)?);
    }
    let now = declared(&check)?;
    with_words(scope, &all, &names, out, Some(&now))
}

/// `_with_words(cv, sid, out, now)`.
fn with_words(
    scope: &mut dyn ReadScope,
    all: &[Member],
    names: &Names,
    mut out: Py,
    now: Option<&[(String, Py)]>,
) -> Got<Py> {
    let words = words_heads(&of_kind(all, OWN_WORDS))?
        .into_iter()
        .map(|w| words_row(w, names))
        .collect::<Got<Vec<_>>>()?;
    let replies = replies(all)?;
    let mut proposals = Vec::new();
    for i in of_kind(all, INTERPRETATION) {
        proposals.push(interpretation_view(scope, i, now, &replies, names)?);
    }
    let pending = proposals
        .iter()
        .filter(|p| p.get("status").and_then(Py::as_str) == Some("pending"))
        .count();
    out.set("own_words", Py::List(words));
    out.set("proposals", Py::List(proposals));
    out.set("pending", Py::int(pending));
    Ok(out)
}

/// `_gaps(text, covered)`: the stretches with something other than space no cited range covers.
fn gaps(text: &str, mut covered: Vec<(usize, usize)>) -> Py {
    let chars: Vec<char> = text.chars().collect();
    let length = chars.len();
    covered.push((length, length));
    let mut out = Vec::new();
    let mut at = 0;
    for (start, end) in covered {
        if start > at {
            let stretch: String = chars[at.min(length)..start.min(length)].iter().collect();
            if !crate::python::strip(&stretch).is_empty() {
                out.push(dict([
                    ("start", Py::int(at)),
                    ("end", Py::int(start)),
                    ("excerpt", Py::Str(stretch)),
                ]));
            }
        }
        at = at.max(end);
    }
    Py::List(out)
}

/// `_earlier(cv, sid, wid)`: every earlier version one version of own words replaces.
fn earlier(words: &[&Member], wid: &str) -> Got<HashSet<String>> {
    let mut replaced = HashMap::new();
    for w in words {
        replaced.insert(w.id.as_str(), w.replaced()?);
    }
    let mut seen = HashSet::new();
    let mut todo = replaced.get(wid).cloned().unwrap_or_default();
    while let Some(x) = todo.pop() {
        if seen.insert(x.clone()) {
            todo.extend(replaced.get(x.as_str()).cloned().unwrap_or_default());
        }
    }
    Ok(seen)
}

/// `accounting(cv, sid)`: what became of every passage of each person's words as they now read.
pub fn accounting(scope: &mut dyn ReadScope, checker: Checker<'_>, sid: &str) -> Got<Py> {
    let set = read_set(scope, sid)?;
    let now = match deletion_of(scope, &set.root)? {
        Some(_) => None,
        None => fields_now(scope, checker, &set.root, &set.part(), set.block()?)?,
    };
    let all = all_members(scope, sid)?;
    let names = Names::of(scope, all.iter().map(|m| m.by.as_deref()))?;
    let replies = replies(&all)?;
    let every = of_kind(&all, INTERPRETATION);
    let words = of_kind(&all, OWN_WORDS);
    let mut out = Vec::new();
    for w in words_heads(&words)? {
        let Some(Py::Str(text)) = w.body.get("text") else {
            return unowned("own words Python raises on");
        };
        let mut mine = Vec::new();
        let mut covered = Vec::new();
        for i in &every {
            if i.body.get("words").and_then(Py::as_str) != Some(w.id.as_str()) {
                continue;
            }
            let view = interpretation_view(scope, i, now.as_deref(), &replies, &names)?;
            let edge = |key: &str| match view.get("passage").and_then(|p| p.get(key)) {
                Some(Py::Int(n)) => n.parse::<usize>().ok(),
                _ => None,
            };
            let (Some(start), Some(end)) = (edge("start"), edge("end")) else {
                return unowned("a passage whose edges aren't places in the text");
            };
            covered.push((start, end));
            mine.push(view);
        }
        covered.sort_unstable();
        let before = earlier(&words, &w.id)?;
        let mut on_earlier = Vec::new();
        for i in &every {
            if i.body
                .get("words")
                .and_then(Py::as_str)
                .is_some_and(|x| before.contains(x))
            {
                on_earlier.push(interpretation_view(
                    scope,
                    i,
                    now.as_deref(),
                    &replies,
                    &names,
                )?);
            }
        }
        let mut row = words_row(w, &names)?;
        row.set("passages", Py::List(mine));
        row.set("not_cited", gaps(text, covered));
        row.set("on_earlier_wording", Py::List(on_earlier));
        out.push(row);
    }
    Ok(dict([("set", Py::str(sid)), ("words", Py::List(out))]))
}
