//! `workspace_objects` at the agent door (M3): `worker._workspace_objects`, the curated references of
//! the Fluid workspace this run's work was routed from, and `fluid.workspace_manifest`'s reading of
//! that workspace's file.
//!
//! **A read, answered in a writer job that writes nothing.** Who may read the workspace, and what
//! each reference in it may say to this run, are the artifact door's reach rules
//! (`crate::artifacts`), which read the record at the writer's position. The manifest is a file and
//! is read before the job; nothing of it is answered unless the job finds the run's work was routed
//! from that workspace, so naming a workspace still gives nothing.
//!
//! **Equal bytes or forward**, with one exception said here: the order of the keys inside each
//! reference. Python builds those from a `frozenset`, whose order differs between its own processes;
//! this writes them in the order the manifest's types declare.
//!
//! A hand-started session reads under a request it carries (`under`), as a run carrying it would.
//!
//! Forwards: a call carrying an `op_key`, a scope other than a dispatched run's or a session's, authority the owner
//! has since withdrawn (Python words it), a manifest `pyjson` can't hold, a manifest that is a
//! link, and every shape the reach rules forward.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::Path;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{Txn, WriteError};
use sha2::{Digest, Sha256};

use crate::artifacts::{self, Grant, R, Rec, Stop, fwd};
use crate::leases::{Answer, Forward, is_py_space, plain_refusal};

/// The op this answers.
pub const MOVED: [&str; 1] = ["workspace_objects"];

const REQUEST_ROUTED: &str = "agent-request-routed";
const REACH_CONVERSATION: &str = "conversation";

const WITHHELD_REACH: &str = "outside this run's reach";
/// `_DELETED_REFERENCE`: what a reference to a deleted post or Conversation, or to material that
/// came in on one, says beside it.
const DELETED_REFERENCE: &str = "DELETED MATERIAL: this names a post or Conversation that has been \
     deleted, or material that came in on one. Mark any passage that uses it as deleted material.";
const WITHHELD_TEXT: &str =
    "free text, which may name anything and cannot be judged against this run's reach";
const UNREADABLE: &str = "the saved workspace cannot be read; it was left as it is";
const NOT_HELD: &str = "selected by the request, and this workspace no longer holds it";
const NOTE: &str = "curated references as somebody chose them: not resolved, not bytes and not \
     standing. Read what one refers to before relying on it.";

// -- the manifest, as `workspace_manifest` reads it ------------------------------------------------

const FORMAT: &str = "mentis.fluid-workspace";
const KINDS: [&str; 9] = [
    "magnet",
    "conversation",
    "chat",
    "file",
    "image",
    "evidence",
    "report",
    "participant",
    "other",
];
const MAX_BYTES: u64 = 256 * 1024;
const MAX_OBJECTS: usize = 200;
const MAX_NAME: usize = 200;
const MAX_REF: usize = 1000;
const MAX_VERSION: usize = 200;
const MAX_OP: usize = 120;
const MAX_EXTRAS: usize = 32;
const MAX_EXTRA_BYTES: usize = 4096;
const MAX_EXTRA_DEPTH: usize = 6;
const MAX_SECONDS: f64 = 1e11;
const MAX_REVISION: i64 = 1 << 53;

/// Names no manifest carries at any depth.
const RESERVED: [&str; 17] = [
    "layout",
    "layouts",
    "arrangement",
    "tree",
    "pages",
    "zones",
    "floats",
    "theme",
    "themes",
    "look",
    "looks",
    "appearance",
    "background",
    "presentation",
    "resolved",
    "resolution",
    "authoritative",
];

/// A curated reference's frozen V1 fields, and no unknown one (`curated_references`).
#[derive(Clone, Debug, PartialEq)]
pub struct Reference {
    id: String,
    kind: &'static str,
    r: String,
    brain: Option<String>,
    by: Option<String>,
    at: Option<Py>,
    source_kind: &'static str,
    source_ref: String,
    observed: Option<Vec<(String, Py)>>,
}

/// `workspace_manifest.workspace(root, wid)`.
#[derive(Clone, Debug, PartialEq)]
pub enum Kept {
    Missing,
    Unreadable,
    Deleted(Py),
    Held {
        name: String,
        revision: Py,
        objects: Vec<Reference>,
    },
}

impl Reference {
    /// The reference as `curated_references` gives it, its keys in the declared order, with what
    /// is said of its source, its curator and its Brain.
    fn told(&self, brain: Option<&str>, by: Option<&str>, source: Py) -> Vec<(String, Py)> {
        let mut provenance = Vec::new();
        for (key, value) in [("brain", brain), ("by", by)] {
            if let Some(value) = value {
                provenance.push((key.to_owned(), Py::str(value)));
            }
        }
        if let Some(at) = &self.at {
            provenance.push(("at".to_owned(), at.clone()));
        }
        provenance.push(("source".to_owned(), source));
        let mut out = vec![
            ("id".to_owned(), Py::str(&self.id)),
            ("kind".to_owned(), Py::str(self.kind)),
            ("ref".to_owned(), Py::str(&self.r)),
            ("curated".to_owned(), Py::Bool(true)),
        ];
        if let Some(observed) = &self.observed {
            out.push(("observed".to_owned(), Py::Dict(observed.clone())));
        }
        out.push(("provenance".to_owned(), Py::Dict(provenance)));
        out
    }

    fn source(&self) -> Py {
        pyjson::dict([
            ("kind", Py::str(self.source_kind)),
            ("ref", Py::str(&self.source_ref)),
        ])
    }
}

impl Kept {
    /// What the file says, every reference as it was curated: what a reading is checked by.
    pub fn shown(&self) -> Py {
        match self {
            Kept::Missing => pyjson::dict([("state", Py::str("missing"))]),
            Kept::Unreadable => pyjson::dict([("state", Py::str("unreadable"))]),
            Kept::Deleted(at) => {
                pyjson::dict([("state", Py::str("deleted")), ("deleted", at.clone())])
            }
            Kept::Held {
                name,
                revision,
                objects,
            } => {
                let objects = objects
                    .iter()
                    .map(|o| Py::Dict(o.told(o.brain.as_deref(), o.by.as_deref(), o.source())))
                    .collect();
                pyjson::dict([
                    ("state", Py::str("held")),
                    ("name", Py::str(name)),
                    ("revision", revision.clone()),
                    ("objects", Py::List(objects)),
                ])
            }
        }
    }
}

/// Why a manifest isn't one: Python says "unreadable" of every such reason.
struct Refused;

type Checked<T> = Result<T, Refused>;

fn check(ok: bool) -> Checked<()> {
    if ok { Ok(()) } else { Err(Refused) }
}

fn made_of(s: &str, least: usize, most: usize, ok: impl Fn(u8) -> bool) -> bool {
    (least..=most).contains(&s.len()) && s.bytes().all(ok)
}

fn is_hex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// `_WORKSPACE_ID.fullmatch`.
pub fn is_workspace_id(s: &str) -> bool {
    s.strip_prefix("wsp-").is_some_and(|rest| {
        made_of(rest, 1, 60, |b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'
        })
    })
}

fn is_id(s: &str) -> bool {
    made_of(s, 1, 80, is_word) && !s.starts_with("wsp-")
}

fn is_magnet(s: &str) -> bool {
    s.strip_prefix("mag-")
        .is_some_and(|rest| made_of(rest, 1, 60, is_word))
}

fn is_admission(s: &str) -> bool {
    s.strip_prefix("adm-")
        .is_some_and(|rest| rest.len() >= 8 && rest.bytes().all(is_hex))
}

fn is_post(s: &str) -> bool {
    s.strip_prefix("ent-")
        .is_some_and(|rest| made_of(rest, 8, 76, is_hex))
}

fn is_turn_name(s: &str) -> bool {
    made_of(s, 1, 80, |b| is_word(b) || b == b'.' || b == b':')
}

fn is_live(s: &str) -> bool {
    let parts: Vec<&str> = s.splitn(3, ':').collect();
    parts.len() == 3 && parts[0] == "live" && parts.iter().all(|p| !p.is_empty())
}

fn is_brain(s: &str) -> bool {
    s.strip_prefix("brain:").is_some_and(is_turn_name)
}

/// `[0-9]+` in `cite`'s offsets: no leading zero.
fn offset(s: &str) -> Option<&str> {
    let plain = !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (plain && (s == "0" || !s.starts_with('0'))).then_some(s)
}

/// `[start:end]` at the head of `s`, with `end > start`: what follows it.
fn span(s: &str) -> Option<&str> {
    let (inside, rest) = s.strip_prefix('[')?.split_once(']')?;
    let (start, end) = inside.split_once(':')?;
    let (start, end) = (offset(start)?, offset(end)?);
    ((end.len(), end) > (start.len(), start)).then_some(rest)
}

fn is_d12(s: &str) -> bool {
    s.len() == 12 && s.bytes().all(is_hex)
}

/// `[a-z0-9][a-z0-9.-]*`.
fn is_lower_name(s: &str) -> bool {
    let low = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    s.bytes().next().is_some_and(low) && s.bytes().all(|b| low(b) || b == b'.' || b == b'-')
}

/// An extractor id: `name@version+hash12`.
fn is_extractor(s: &str) -> bool {
    let Some((name, rest)) = s.split_once('@') else {
        return false;
    };
    let Some((version, hash)) = rest.split_once('+') else {
        return false;
    };
    is_lower_name(name)
        && version
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && is_d12(hash)
}

/// `{scheme:token}`, the end of an extracted citation.
fn is_anchor(s: &str) -> bool {
    let Some(inside) = s.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return false;
    };
    let Some((scheme, token)) = inside.split_once(':') else {
        return false;
    };
    let scheme_ok = scheme.split_once('/').is_some_and(|(name, version)| {
        is_lower_name(name) && !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit())
    });
    scheme_ok
        && !token.is_empty()
        && !token
            .chars()
            .any(|c| is_py_space(c) || c == '{' || c == '}')
}

/// `cite.parse(s).ref`, or `None` where it raises `Malformed`.
pub fn cited(s: &str) -> Option<&str> {
    if s.trim_matches(is_py_space) != s {
        return None;
    }
    let (r, rest) = s.split_once('@')?;
    if !is_admission(r) || !rest.get(..12).is_some_and(is_d12) {
        return None;
    }
    let rest = &rest[12..];
    if let Some(extracted) = rest.strip_prefix('~') {
        let (extractor, rest) = extracted.split_once('/')?;
        if !is_extractor(extractor) || !rest.get(..12).is_some_and(is_d12) {
            return None;
        }
        return span(&rest[12..]).filter(|tail| is_anchor(tail)).map(|_| r);
    }
    span(rest).filter(|tail| tail.is_empty()).map(|_| r)
}

fn dict_of(v: Option<&Py>) -> Checked<&[(String, Py)]> {
    match v {
        Some(Py::Dict(items)) => Ok(items),
        _ => Err(Refused),
    }
}

fn field<'a>(items: &'a [(String, Py)], name: &str) -> Option<&'a Py> {
    items.iter().find(|(k, _)| k == name).map(|(_, v)| v)
}

/// `_checks._text`.
fn text(v: Option<&Py>, most: usize, blank: bool) -> Checked<&str> {
    let Some(Py::Str(s)) = v else {
        return Err(Refused);
    };
    check(s.chars().count() <= most && (blank || !s.is_empty()))?;
    check(!s.chars().any(|c| c < ' ' || c == '\u{7f}'))?;
    Ok(s)
}

fn matched(v: Option<&Py>, form: impl Fn(&str) -> bool) -> Checked<&str> {
    match v {
        Some(Py::Str(s)) if form(s) => Ok(s),
        _ => Err(Refused),
    }
}

/// `_checks._num`: the value itself, an `int` kept as one.
fn num(v: Option<&Py>, lo: f64, hi: f64) -> Checked<Py> {
    let n = match v {
        Some(Py::Int(digits)) => digits.parse::<f64>().map_err(|_| Refused)?,
        Some(Py::Float(n)) => *n,
        _ => return Err(Refused),
    };
    check(n.is_finite() && lo <= n && n <= hi)?;
    Ok(v.cloned().unwrap_or(Py::None))
}

fn seconds(v: Option<&Py>) -> Checked<Py> {
    num(v, 0.0, MAX_SECONDS)
}

fn kind(v: Option<&Py>) -> Checked<&'static str> {
    let Some(Py::Str(s)) = v else {
        return Err(Refused);
    };
    KINDS.into_iter().find(|k| k == s).ok_or(Refused)
}

fn reference(kind: &str, v: Option<&Py>) -> Checked<String> {
    let v = text(v, MAX_REF, false)?;
    let formed = match kind {
        "magnet" => is_magnet(v),
        "conversation" | "chat" | "participant" => is_id(v),
        "file" | "image" => is_admission(v) || is_live(v),
        "evidence" => {
            cited(v).is_some() || is_admission(v) || is_post(v) || is_live(v) || is_brain(v)
        }
        "report" => is_admission(v) || is_post(v) || is_live(v),
        _ => true,
    };
    check(v.trim_matches(is_py_space) == v && formed)?;
    Ok(v.to_owned())
}

fn extra_name(k: &str) -> Checked<()> {
    let formed = k
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && made_of(k, 1, 80, |b| is_word(b) || b == b'.');
    check(formed)?;
    let folded = k.to_ascii_lowercase();
    check(!RESERVED.contains(&folded.as_str()))
}

fn plain_json(v: &Py, depth: usize) -> Checked<()> {
    check(depth <= MAX_EXTRA_DEPTH)?;
    match v {
        Py::Dict(items) => {
            for (k, x) in items {
                extra_name(k)?;
                plain_json(x, depth + 1)?;
            }
        }
        Py::List(items) => {
            for x in items {
                plain_json(x, depth + 1)?;
            }
        }
        Py::Float(n) => check(n.is_finite())?,
        _ => {}
    }
    Ok(())
}

/// `_extras`: what a mapping holds beyond its known fields, within bounds.
fn extras(items: &[(String, Py)], known: &[&str]) -> Checked<()> {
    let beyond: Vec<&(String, Py)> = items
        .iter()
        .filter(|(k, _)| !known.contains(&k.as_str()))
        .collect();
    check(beyond.len() <= MAX_EXTRAS)?;
    for (k, x) in beyond {
        extra_name(k)?;
        plain_json(x, 0)?;
        check(x.dumps().len() <= MAX_EXTRA_BYTES)?;
    }
    Ok(())
}

pub fn object_id(kind: &str, r: &str) -> String {
    let digest = Sha256::digest(format!("{kind}\0{r}").as_bytes());
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("wob-{hex}")
}

/// `_object(v, stored=True)`.
fn object(v: &Py) -> Checked<Reference> {
    let items = dict_of(Some(v))?;
    extras(
        items,
        &["id", "kind", "ref", "curated", "provenance", "observed"],
    )?;
    let kind_ = kind(field(items, "kind"))?;
    let r = reference(kind_, field(items, "ref"))?;
    let id = object_id(kind_, &r);
    check(field(items, "id").and_then(Py::as_str) == Some(id.as_str()))?;
    check(field(items, "curated") == Some(&Py::Bool(true)))?;

    let provenance = dict_of(field(items, "provenance"))?;
    extras(provenance, &["source", "brain", "by", "at"])?;
    let source = dict_of(field(provenance, "source"))?;
    extras(source, &["kind", "ref"])?;
    let source_kind = kind(field(source, "kind"))?;
    let source_ref = reference(source_kind, field(source, "ref"))?;
    let brain = match field(provenance, "brain") {
        None => None,
        v => Some(matched(v, is_turn_name)?.to_owned()),
    };
    let by = match field(provenance, "by") {
        None => None,
        v => Some(reference("participant", v)?),
    };
    let at = match field(provenance, "at") {
        None => None,
        v => Some(seconds(v)?),
    };

    let observed = match field(items, "observed") {
        None => None,
        v => {
            let observed = dict_of(v)?;
            extras(observed, &["version", "at"])?;
            let (version, at) = (field(observed, "version"), field(observed, "at"));
            check(version.is_some() || at.is_some())?;
            let mut out = Vec::new();
            if version.is_some() {
                let version = text(version, MAX_VERSION, false)?;
                out.push(("version".to_owned(), Py::str(version)));
            }
            if at.is_some() {
                out.push(("at".to_owned(), seconds(at)?));
            }
            Some(out)
        }
    };
    Ok(Reference {
        id,
        kind: kind_,
        r,
        brain,
        by,
        at,
        source_kind,
        source_ref,
        observed,
    })
}

fn ops(v: Option<&Py>) -> Checked<()> {
    let Some(Py::List(items)) = v else {
        return Err(Refused);
    };
    for item in items {
        let Py::List(pair) = item else {
            return Err(Refused);
        };
        check(pair.len() == 2)?;
        text(pair.first(), MAX_OP, false)?;
        matched(pair.get(1), |s| s.len() == 64 && s.bytes().all(is_hex))?;
    }
    Ok(())
}

const MANIFEST_ONLY: [&str; 6] = [
    "name",
    "revision",
    "created",
    "updated",
    "objects",
    "conversation",
];

/// `_known_version` and `_kept`: a file's whole content, checked.
fn kept(data: &[(String, Py)], wid: &str) -> Checked<Kept> {
    check(field(data, "format").and_then(Py::as_str) == Some(FORMAT))?;
    check(matches!(field(data, "schema_version"), Some(Py::Int(v)) if v == "1"))?;
    check(field(data, "id").and_then(Py::as_str) == Some(wid))?;
    if field(data, "deleted").is_some() {
        check(MANIFEST_ONLY.iter().all(|k| field(data, k).is_none()))?;
        extras(data, &["format", "schema_version", "id", "deleted", "ops"])?;
        let deleted = seconds(field(data, "deleted"))?;
        ops(field(data, "ops"))?;
        return Ok(Kept::Deleted(deleted));
    }
    let mut known = vec!["format", "schema_version", "id", "ops"];
    known.extend(MANIFEST_ONLY);
    extras(data, &known)?;
    let Some(Py::List(objects)) = field(data, "objects") else {
        return Err(Refused);
    };
    check(objects.len() <= MAX_OBJECTS)?;
    let objects: Vec<Reference> = objects.iter().map(object).collect::<Checked<_>>()?;
    let ids: HashSet<&str> = objects.iter().map(|o| o.id.as_str()).collect();
    check(ids.len() == objects.len())?;
    let revision = field(data, "revision");
    check(matches!(revision, Some(Py::Int(n))
        if n.parse::<i64>().is_ok_and(|n| (1..=MAX_REVISION).contains(&n))))?;
    let name = text(field(data, "name"), MAX_NAME, true)?.to_owned();
    seconds(field(data, "created"))?;
    seconds(field(data, "updated"))?;
    ops(field(data, "ops"))?;
    if field(data, "conversation").is_some() {
        reference("conversation", field(data, "conversation"))?;
    }
    Ok(Kept::Held {
        name,
        revision: revision.cloned().unwrap_or(Py::None),
        objects,
    })
}

/// `workspace(root, wid)` for a well-formed `wid`, or `None` where Python has to read it: a link,
/// a file this can't open or isn't a plain file, or content `pyjson` won't hold (which Python may
/// read or may call unreadable).
pub fn load(root: &Path, wid: &str) -> Option<Kept> {
    if !is_workspace_id(wid) {
        return None;
    }
    let folder = root.join("presentation").join("fluid-workspaces");
    let path = folder.join(format!("{wid}.json"));
    let found = match std::fs::symlink_metadata(&path) {
        Ok(found) => found,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Kept::Missing),
        Err(_) => return None,
    };
    if !found.is_file() {
        return None;
    }
    if found.len() > MAX_BYTES {
        return Some(Kept::Unreadable);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .ok()?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return Some(Kept::Unreadable);
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return Some(Kept::Unreadable);
    };
    let data = pyjson::loads(&text)?;
    Some(match &data {
        Py::Dict(items) => kept(items, wid).unwrap_or(Kept::Unreadable),
        _ => Kept::Unreadable,
    })
}

// -- what the record lets this run be told ---------------------------------------------------------

/// `anchors.digest(request)`.
fn digest(request: &Py) -> String {
    Sha256::digest(pyjson::dump(request).as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `commands.selection_digest(wid, oid)`.
fn selection_digest(wid: &str, oid: &str) -> String {
    digest(&pyjson::dict([
        ("workspace", Py::str(wid)),
        ("object", Py::str(oid)),
    ]))
}

/// `_routed_from`: the act saying this work, or work that handed it out, was routed from `wid`: its
/// id and what it selected.
fn routed_from(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    wid: &str,
) -> R<Option<(String, Option<Py>)>> {
    let mut seen = HashSet::new();
    let mut cur = rec.expectation(Some(expectation))?;
    while let Some(c) = cur {
        if !seen.insert(c.id.clone()) {
            break;
        }
        let acts = match c.turn.as_deref().filter(|t| !t.is_empty()) {
            Some(turn) => rec.on_turn(turn)?,
            None => Vec::new(),
        };
        for act in acts.iter().filter(|a| a.is(REQUEST_ROUTED)) {
            let destination = match act.detail_get("rule")?.and_then(Py::as_str) {
                Some("workspace") => Py::None,
                Some("destination") => match act.detail_get("own")? {
                    Some(own) if own.truthy() => own.clone(),
                    _ => Py::List(vec![
                        Py::str("conversation"),
                        Py::opt_str(act.conversation.as_deref()),
                    ]),
                },
                _ => continue,
            };
            let routed = digest(&pyjson::dict([
                ("from", Py::List(vec![Py::str("workspace"), Py::str(wid)])),
                ("destination", destination),
            ]));
            if act.detail_get("digest")?.and_then(Py::as_str) == Some(routed.as_str()) {
                let selection = act
                    .detail_get("selection")?
                    .filter(|s| !matches!(s, Py::None))
                    .cloned();
                return Ok(Some((act.id.clone(), selection)));
            }
        }
        cur = artifacts::handed_out_under(rec, &c)?;
    }
    Ok(None)
}

/// `_reference_reach`.
struct Reach<'g> {
    grant: &'g Grant,
    caretaker: bool,
    here: Option<String>,
    asked: HashSet<String>,
    members: Option<HashSet<String>>,
    /// One answer per reference: a manifest names the same ones again and again.
    said: HashMap<(String, String), Option<&'static str>>,
}

impl<'g> Reach<'g> {
    fn new(rec: &mut Rec<'_, '_>, grant: &'g Grant, expectation: &str) -> R<Self> {
        let (reach, conversation, _) = artifacts::reach_of(rec, Some(expectation))?;
        let here = conversation.filter(|c| {
            reach == Some(REACH_CONVERSATION)
                && grant.conversation.as_ref().is_none_or(|g| g == c)
                && !c.is_empty()
        });
        let mut asked = HashSet::new();
        for e in artifacts::lineage(rec, Some(expectation))? {
            asked.extend(artifacts::asking_turns(rec, &e)?);
        }
        Ok(Reach {
            grant,
            caretaker: crate::read_access::caretaker(rec, grant)?.is_caretaker(),
            here,
            asked,
            members: None,
            said: HashMap::new(),
        })
    }

    fn post(&mut self, rec: &mut Rec<'_, '_>, r: &str) -> R<Option<&'static str>> {
        if self.caretaker {
            return Ok(rec.entry(r)?.is_none().then_some(WITHHELD_REACH));
        }
        if r.is_empty() || !artifacts::live(rec, r)? {
            return Ok(Some(WITHHELD_REACH));
        }
        if self.asked.contains(r) {
            return Ok(None);
        }
        if let Some(here) = &self.here
            && rec.first_link_from(r, "in-conversation")?.as_deref() == Some(here.as_str())
        {
            return Ok(None);
        }
        Ok(Some(WITHHELD_REACH))
    }

    fn artifact(&mut self, rec: &mut Rec<'_, '_>, r: &str) -> R<Option<&'static str>> {
        // An acquired object is read with `read_source` by whoever holds a grant, though
        // `reachable` serves only its images.
        if artifacts::acquired_reach(rec, r)?.is_some() {
            return Ok(None);
        }
        Ok(artifacts::reachable(rec, self.grant, r)?
            .err()
            .map(|_| WITHHELD_REACH))
    }

    fn decide(&mut self, rec: &mut Rec<'_, '_>, kind: &str, r: &str) -> R<Option<&'static str>> {
        Ok(match kind {
            "magnet" => None,
            "other" => Some(WITHHELD_TEXT),
            "conversation" | "chat" | "participant" if self.caretaker => {
                rec.entry(r)?.is_none().then_some(WITHHELD_REACH)
            }
            "conversation" | "chat" => (self.here.as_deref() != Some(r)).then_some(WITHHELD_REACH),
            "participant" => {
                if self.members.is_none()
                    && let Some(here) = self.here.clone()
                {
                    self.members = Some(
                        rec.links_to(&here, "participates-in")?
                            .into_iter()
                            .filter_map(|(_, from)| from)
                            .collect(),
                    );
                }
                let member = self.members.as_ref().is_some_and(|m| m.contains(r));
                (!member).then_some(WITHHELD_REACH)
            }
            _ => {
                if let Some(rest) = r.strip_prefix("live:") {
                    let post = rest.split(':').next().unwrap_or_default().to_owned();
                    self.post(rec, &post)?
                } else if let Some(post) = r.strip_prefix("brain:") {
                    self.post(rec, post)?
                } else if r.starts_with("ent-") {
                    self.post(rec, r)?
                } else if r.contains('@') {
                    match cited(r) {
                        Some(admission) => self.artifact(rec, admission)?,
                        None => Some(WITHHELD_REACH),
                    }
                } else {
                    self.artifact(rec, r)?
                }
            }
        })
    }

    /// `why(kind, ref)`: why this run may not be told `ref`, or `None`.
    fn why(&mut self, rec: &mut Rec<'_, '_>, kind: &str, r: &str) -> R<Option<&'static str>> {
        let key = (kind.to_owned(), r.to_owned());
        if let Some(said) = self.said.get(&key) {
            return Ok(*said);
        }
        let said = self.decide(rec, kind, r)?;
        self.said.insert(key, said);
        Ok(said)
    }

    /// `why.deleted(kind, ref)`: whether the Caretaker is told this reference although the post or
    /// Conversation it names now reads as deleted. Ordinary runs are not told deleted posts at all
    /// (`post`); the Caretaker is, and THE REFERENCE THEN SAYS SO (owner ruling opr-b234b23b6ba5:
    /// deleted material is always clearly marked; review N4).
    ///
    /// An ARTIFACT reference (`adm-`, or a citation of one) is marked for every reader told it
    /// whose material came in on a deleted Turn or Conversation (`deleted_marking`, as
    /// `read_artifact` marks its bytes; review N2 of C2).
    fn deleted_ref(&mut self, rec: &mut Rec<'_, '_>, kind: &str, r: &str) -> R<bool> {
        if !matches!(kind, "conversation" | "chat" | "magnet" | "other" | "participant")
            && !r.starts_with("live:")
            && !r.starts_with("brain:")
            && !r.starts_with("ent-")
        {
            let admission = if r.contains('@') { cited(r) } else { Some(r) };
            return Ok(match admission.filter(|a| a.starts_with("adm-")) {
                Some(admission) => artifacts::deleted_marking(rec, admission)?.is_some(),
                None => false,
            });
        }
        if !self.caretaker {
            return Ok(false);
        }
        let named = match kind {
            "conversation" | "chat" => Some(r),
            "magnet" | "other" | "participant" => None,
            _ => {
                if let Some(rest) = r.strip_prefix("live:") {
                    rest.split(':').next()
                } else if let Some(post) = r.strip_prefix("brain:") {
                    Some(post)
                } else if r.starts_with("ent-") {
                    Some(r)
                } else {
                    None
                }
            }
        };
        let Some(named) = named.filter(|n| !n.is_empty()) else {
            return Ok(false);
        };
        Ok(rec.entry(named)?.is_some() && !artifacts::live(rec, named)?)
    }

    /// `_within_reach`: the reference as this run may be told it, and whether its provenance lost
    /// anything.
    fn within(&mut self, rec: &mut Rec<'_, '_>, o: &Reference) -> R<(Py, bool)> {
        let mut lost = false;
        let source = match self.why(rec, o.source_kind, &o.source_ref)? {
            Some(because) => {
                lost = true;
                pyjson::dict([
                    ("kind", Py::str(o.source_kind)),
                    ("withheld", Py::Bool(true)),
                    ("reason", Py::str(because)),
                ])
            }
            None if self.deleted_ref(rec, o.source_kind, &o.source_ref)? => {
                let mut told = o.source();
                told.set("deleted", Py::Bool(true));
                told.set("note", Py::str(DELETED_REFERENCE));
                told
            }
            None => o.source(),
        };
        let mut by = o.by.as_deref();
        let mut by_withheld = None;
        if let Some(who) = by
            && let Some(because) = self.why(rec, "participant", who)?
        {
            (by, by_withheld, lost) = (None, Some(because), true);
        }
        // A Brain's id says nothing, unless it is an entry this record holds.
        let mut brain = o.brain.as_deref();
        let mut brain_withheld = None;
        if let Some(id) = brain
            && rec.entry(id)?.is_some()
            && let Some(because) = self.why(rec, "evidence", &format!("brain:{id}"))?
        {
            (brain, brain_withheld, lost) = (None, Some(because), true);
        }
        let mut out = o.told(brain, by, source);
        if let Some((_, Py::Dict(provenance))) = out.last_mut() {
            let said = [
                ("by_withheld", by_withheld),
                ("brain_withheld", brain_withheld),
            ];
            for (key, because) in said {
                if let Some(because) = because {
                    provenance.push((key.to_owned(), Py::str(because)));
                }
            }
        }
        let mut told = Py::Dict(out);
        // The reference itself names a deleted post or Conversation the Caretaker is told: said.
        if self.deleted_ref(rec, o.kind, &o.r)? {
            told.set("deleted", Py::Bool(true));
            told.set("note", Py::str(DELETED_REFERENCE));
        }
        Ok((told, lost))
    }
}

fn ok(body: Py) -> Answer {
    Answer { status: 200, body }
}

fn run(rec: &mut Rec<'_, '_>, grant: &Grant, args: &Py, manifest: Option<&Kept>) -> R<Answer> {
    if args.get("op_key").is_some() {
        return fwd("a read carrying an op_key");
    }
    // A HAND-STARTED SESSION reads a workspace only under a request it carries, named in `under`
    // and checked against what it carries (`session_work::carried_grant`).
    let carried = match crate::session_work::carried_grant(rec, grant, "workspace_objects", args)? {
        Ok(carried) => carried,
        Err(refused) => return Ok(refused),
    };
    let (grant, args) = match &carried {
        Some((g, a)) => (g, a),
        None => (grant, args),
    };
    if !crate::turns::admitted(rec, grant, "workspace_objects")? {
        return fwd("workspace_objects not admitted by the authority in force");
    }
    let wid = match args.get("workspace") {
        Some(Py::Str(wid)) if is_workspace_id(wid) => wid,
        _ => {
            return Ok(plain_refusal(
                "workspace_objects names one workspace, by its wsp- id".into(),
            ));
        }
    };
    let Some(expectation) = grant.expectation.as_deref().filter(|e| !e.is_empty()) else {
        return Ok(plain_refusal(
            "this execution carries no request, so no workspace was routed to it".into(),
        ));
    };
    let Some((routed_by, selection)) = routed_from(rec, expectation, wid)? else {
        return Ok(plain_refusal(format!(
            "{wid} is not this run's to read: neither the request it carries nor one it descends \
             from was routed from that workspace. Naming a workspace gives nothing, and being in \
             its Conversation does not either"
        )));
    };
    let mut out = vec![
        ("workspace".to_owned(), Py::str(wid)),
        ("state".to_owned(), Py::str("held")),
        ("objects".to_owned(), Py::List(Vec::new())),
        ("withheld".to_owned(), Py::int(0)),
        ("routed_by".to_owned(), Py::str(routed_by)),
    ];
    if selection.is_some() {
        out.push(("selection".to_owned(), Py::str("explicit")));
    }
    let mut out = Py::Dict(out);
    let Some(manifest) = manifest else {
        return fwd("a saved workspace Python has to read");
    };
    let (name, revision, references) = match manifest {
        Kept::Unreadable => {
            out.set("state", Py::str("unreadable"));
            out.set("reason", Py::str(UNREADABLE));
            return Ok(ok(out));
        }
        Kept::Deleted(at) => {
            out.set("state", Py::str("deleted"));
            out.set("deleted", at.clone());
            return Ok(ok(out));
        }
        Kept::Missing => {
            out.set("state", Py::str("missing"));
            return Ok(ok(out));
        }
        Kept::Held {
            name,
            revision,
            objects,
        } => (name, revision, objects),
    };
    let chosen: Vec<Option<&Reference>> = match &selection {
        None => references.iter().map(Some).collect(),
        Some(Py::List(selected)) => {
            let held: HashMap<String, &Reference> = references
                .iter()
                .map(|r| (selection_digest(wid, &r.id), r))
                .collect();
            let mut chosen = Vec::new();
            for d in selected {
                let Py::Str(d) = d else {
                    return fwd("a selection that isn't a list of digests");
                };
                chosen.push(held.get(d).copied());
            }
            // The record's own bound: a request selects at most the objects a workspace holds.
            if chosen.len() > MAX_OBJECTS {
                return fwd("a selection larger than a workspace");
            }
            chosen
        }
        Some(_) => return fwd("a selection that isn't a list of digests"),
    };
    let mut reach = Reach::new(rec, grant, expectation)?;
    let mut objects = Vec::new();
    let (mut withheld, mut partly, mut missing) = (0, 0, 0);
    for reference in chosen {
        let Some(reference) = reference else {
            missing += 1;
            objects.push(pyjson::dict([
                ("curated", Py::Bool(true)),
                ("missing", Py::Bool(true)),
                ("reason", Py::str(NOT_HELD)),
            ]));
            continue;
        };
        if let Some(because) = reach.why(rec, reference.kind, &reference.r)? {
            withheld += 1;
            objects.push(pyjson::dict([
                ("kind", Py::str(reference.kind)),
                ("curated", Py::Bool(true)),
                ("withheld", Py::Bool(true)),
                ("reason", Py::str(because)),
            ]));
            continue;
        }
        let (told, lost) = reach.within(rec, reference)?;
        partly += i64::from(lost);
        objects.push(told);
    }
    out.set("name", Py::str(name));
    out.set("revision", revision.clone());
    out.set("objects", Py::List(objects));
    out.set("withheld", Py::int(withheld));
    out.set("provenance_withheld", Py::int(partly));
    if selection.is_some() {
        out.set("missing", Py::int(missing));
    }
    out.set("note", Py::str(NOTE));
    Ok(ok(out))
}

/// The writer job: `manifest` is what [`load`] read before it, `None` where it couldn't. It writes
/// nothing; a forward is the job's error, as every door job's is.
pub fn answer(
    tx: &mut Txn<'_>,
    root: &Path,
    grant: &Grant,
    args: &Py,
    manifest: Option<&Kept>,
) -> Result<Answer, WriteError> {
    answer_with_objects(tx, root, grant, args, manifest, None)
}

/// [`answer`], with pre-read object references (`objectref::read_reach`) for `artifacts::reachable`.
pub fn answer_with_objects(
    tx: &mut Txn<'_>,
    root: &Path,
    grant: &Grant,
    args: &Py,
    manifest: Option<&Kept>,
    objects: Option<&crate::objectref::Readings>,
) -> Result<Answer, WriteError> {
    let decided = if !args.is_dict()
        || !matches!(grant.scope.as_str(), "worker" | "organising" | "manual-session")
    {
        Ok(Err(Forward("a scope whose reach is Python's")))
    } else {
        let mut rec = Rec::new(tx, root);
        rec.objects = objects.cloned();
        match run(&mut rec, grant, args, manifest) {
            Ok(answer) => Ok(Ok(answer)),
            Err(Stop::Forward(why)) => Ok(Err(Forward(why))),
            Err(Stop::Write(e)) => Err(e),
        }
    };
    crate::leases::rolled_back(decided)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_citation_is_read_as_cite_parse_reads_it() {
        let adm = "adm-0123456789ab";
        let d = "0123456789ab";
        for good in [
            format!("{adm}@{d}[0:1]"),
            format!("{adm}@{d}[9:10]"),
            format!("{adm}@{d}~pdf-text@1.2+{d}/{d}[0:4]{{page/1:3}}"),
        ] {
            assert_eq!(cited(&good), Some(adm), "{good}");
        }
        for bad in [
            format!("{adm}@{d}[1:1]"),
            format!("{adm}@{d}[10:9]"),
            format!("{adm}@{d}[01:2]"),
            format!("{adm}@{d}[0:1] "),
            format!("{adm}@{d}[0:1]{{page/1:3}}"),
            format!("adm-0123@{d}[0:1]"),
            format!("{adm}@{d}~pdf-text@1.2+{d}/{d}[0:4]"),
            format!("{adm}@{d}~pdf-text@1.2+{d}/{d}[0:4]{{page/1:a b}}"),
            adm.to_owned(),
        ] {
            assert_eq!(cited(&bad), None, "{bad}");
        }
    }
}
