//! `conversation/erasure.py`'s reads, rule for rule: what a permanent deletion of a Conversation
//! erases and keeps (`inventory`), what it would do and the token naming exactly that (`impact`),
//! what is left once done (`tombstone`), and whether it is offered at all
//! (`Conversations.PERMANENT_DELETION`).
//!
//! Every statement is Python's own, in Python's order, over any [`ReadScope`]: a read scope beside
//! the writer for `GET .../deletion-impact`, and the writer's own transaction for the deletion,
//! which reads the inventory again inside it. Lists whose order Python takes from a statement take
//! it from the same statement here, so the erase set, and the erasure rows written from it, come
//! out in the same order.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use mentis_record::write::{LagRow, lagging};
use mentis_record::{Flow, Param, ReadScope, Row};
use sha2::{Digest, Sha256};

use crate::OpError;
use crate::pyjson::{self, Py, dict};
use crate::python;
use crate::window::reads;

pub const DELETED: &str = "conversation-deleted";
pub const CLEANUP_ACT: &str = "conversation-erasure-cleanup";

const OCCURRENCE_KINDS: [&str; 10] = [
    "anchor",
    "reaction",
    "response-set",
    "answer",
    "marked-ready",
    "own-words",
    "interpretation",
    "interpretation-reply",
    "timer-mark",
    "deletion",
];
const VERSION_RELATIONS: [&str; 2] = ["supersedes", "proposes-to-supersede"];
const CARRYING_ACTS: [&str; 1] = ["operation-keyed"];
const KEEP_ACTS: [&str; 4] = [
    DELETED,
    CLEANUP_ACT,
    "conversation-erasure-reapplied",
    "artifact-purged",
];
const STATE_ACTS: [(&str, &str); 5] = [
    ("conversation-archived", "archived"),
    ("conversation-unarchived", "active"),
    ("conversation-trashed", "trashed"),
    ("conversation-restored", "active"),
    (DELETED, "deleted"),
];
/// `erasure.REF_RULES`.
pub const REF_RULES: i64 = 2;
/// `held.STORE` and `held.LOCATOR`.
const HELD_STORE: [&str; 2] = ["artifacts", "sha256"];
const LOCATOR: &str = "sha256:";

/// `erasure.CANNOT_ERASE`.
pub fn cannot_erase() -> Py {
    let one = |what: &str, why: &str| dict([("what", Py::str(what)), ("why", Py::str(why))]);
    Py::List(vec![
        one(
            "earlier backups, snapshots and exports",
            "copies made before deletion are outside this Brain",
        ),
        one(
            "MARS session logs and data directories",
            "MARS keeps its own logs; Mentis does not own them",
        ),
        one(
            "git worktrees and commits",
            "Git belongs to the work; Mentis does not rewrite it",
        ),
        one(
            "agent workspaces and files outside Mentis",
            "they are the agents' and the owner's own files",
        ),
        one(
            "the physical disk blocks SQLite freed",
            "freed space is zeroed in the database file and the WAL is truncated, but the file system may keep old blocks",
        ),
    ])
}

/// `GET /fluid/api/conversation-deletion`: `dict(Conversations.PERMANENT_DELETION)`.
pub fn permanent_deletion() -> Py {
    dict([
        ("available", Py::Bool(true)),
        (
            "why",
            Py::str(
                "Permanently deleting a conversation in Trash removes its posts, replies, files only it holds and what agents were sent and said there. Rules, lessons, decisions and other records that came from it are kept.",
            ),
        ),
        (
            "detail",
            Py::str(
                "Content is erased in place by an attested erasure: each erased row keeps its id, links, who and when, and the record says what was erased and by whom. Copies made before (backups, MARS logs, git) are not reached.",
            ),
        ),
    ])
}

// -- statements ----------------------------------------------------------------------------------

const POSTS: &str =
    "SELECT link_from FROM entry WHERE link_relation = 'in-conversation' AND link_to = ?";
const TOPICS: &str = "SELECT link_from FROM entry WHERE link_relation = 'topic-of' AND link_to = ?";
const TOPIC_ELSEWHERE: &str = "SELECT 1 FROM entry WHERE link_relation = 'topic-of' AND link_from = ? AND link_to <> ? LIMIT 1";
const HANGING: &str = "SELECT l.link_from, l.link_to, l.link_relation, f.def_name FROM entry l JOIN entry f ON f.id = l.link_from WHERE l.link_to IN (SELECT value FROM json_each(?)) AND f.link_relation IS NULL";
const KINDS: &str = "SELECT id, def_name FROM entry WHERE id IN (SELECT value FROM json_each(?))";
const ACTS_HERE: &str = "SELECT id, act FROM operational WHERE conversation = ? ORDER BY seq";
const ACTS_BY_TURN: &str = "SELECT o.id, o.act, o.conversation FROM operational o WHERE o.turn IN (SELECT value FROM json_each(?))";
const ACTS_BY_REF: &str = "SELECT DISTINCT o.id, o.act, o.conversation FROM ref_index r JOIN operational o ON o.id = r.src WHERE r.target IN (SELECT value FROM json_each(?)) AND r.kind LIKE 'act:%'";
const ACT_BY_ID: &str = "SELECT act, conversation FROM operational WHERE id = ?";
const DELIVERIES: &str = "SELECT id FROM delivery WHERE conversation = ?";
const PRODUCED: &str = "SELECT l.link_to, o.id FROM entry l JOIN operational o ON o.id = l.link_from JOIN entry a ON a.id = l.link_to AND a.family = 'admission' WHERE l.link_relation = 'produced' AND o.conversation = ?";
const LINKS_TOUCHING: &str = "SELECT id, body FROM entry WHERE link_relation IS NOT NULL AND (link_from IN (SELECT value FROM json_each(?)) OR link_to IN (SELECT value FROM json_each(?)))";
const REFS_TO: &str = "SELECT src, kind FROM ref_index WHERE target = ?";
const LINKED: &str = "SELECT l.id, l.link_from, l.link_to, l.link_relation FROM entry l WHERE l.link_relation IS NOT NULL AND (l.link_from IN (SELECT value FROM json_each(?)) OR l.link_to IN (SELECT value FROM json_each(?)))";
const ENTRY: &str = "SELECT family, def_name, body, link_relation, recorded_at, attributed_to FROM entry WHERE id = ?";
const REPLIES: &str = "SELECT DISTINCT link_from FROM entry WHERE link_relation = 'replies-to' AND link_from IN (SELECT value FROM json_each(?))";
const OTHERS_LINKED_INTO: &str = "SELECT DISTINCT h.link_to FROM entry l JOIN entry h ON h.link_from = l.link_from AND h.link_relation = 'in-conversation' WHERE l.link_relation = 'linked-into' AND l.link_to = ? AND h.link_to <> ?";
const OTHERS_POSTS_LINKED: &str = "SELECT DISTINCT link_to FROM entry WHERE link_relation = 'linked-into' AND link_from IN (SELECT value FROM json_each(?)) AND link_to <> ?";
const WORK_ACROSS: &str = "SELECT COUNT(*) FROM operational o JOIN operational p ON p.id = o.caused_by WHERE (o.conversation = ? AND COALESCE(p.conversation,'') <> ?) OR (p.conversation = ? AND COALESCE(o.conversation,'') <> ?)";
const STATE: &str = "SELECT act FROM operational WHERE conversation = ? AND act IN ('conversation-archived','conversation-unarchived','conversation-trashed','conversation-restored','conversation-deleted') ORDER BY seq";
const SUPERSEDES_FROM: &str =
    "SELECT 1 FROM entry WHERE link_relation = 'supersedes' AND link_from = ? LIMIT 1";
const HAS_INDEX: &str = "SELECT 1 FROM sqlite_master WHERE type='table' AND name='ref_index'";
const INDEX_RULES: &str = "SELECT target FROM ref_index WHERE src = ? AND kind = ?";
const DELETIONS: &str =
    "SELECT conversation, at, actor, id FROM operational WHERE act = ? ORDER BY seq";
const ACT_DETAIL: &str = "SELECT detail FROM operational WHERE id = ?";
// `+act`: scoped by the Conversation's index, not by every cleanup act in the Brain.
const LATEST_CLEANUP: &str = "SELECT id, at, detail FROM operational WHERE conversation = ? AND +act = ? ORDER BY seq DESC LIMIT 1";
const ERASED_HERE: &str = "SELECT x.row_id FROM erasure x JOIN operational o ON o.id = x.deletion WHERE x.tbl = 'entry' AND o.conversation = ?";

/// Every statement of this module's own, for the door's query-plan guard.
pub const STATEMENTS: [&str; 30] = [
    POSTS,
    TOPICS,
    TOPIC_ELSEWHERE,
    HANGING,
    KINDS,
    ACTS_HERE,
    ACTS_BY_TURN,
    ACTS_BY_REF,
    ACT_BY_ID,
    DELIVERIES,
    PRODUCED,
    LINKS_TOUCHING,
    REFS_TO,
    LINKED,
    ENTRY,
    REPLIES,
    OTHERS_LINKED_INTO,
    OTHERS_POSTS_LINKED,
    WORK_ACROSS,
    STATE,
    SUPERSEDES_FROM,
    HAS_INDEX,
    INDEX_RULES,
    DELETIONS,
    ACT_DETAIL,
    LATEST_CLEANUP,
    ERASED_HERE,
    mentis_record::write::LAG_STATEMENTS[1],
    mentis_record::write::LAG_STATEMENTS[2],
    mentis_record::write::LAG_STATEMENTS[3],
];

// -- small readers -------------------------------------------------------------------------------

fn not_owned(why: &str) -> OpError {
    OpError::NotOwned { why: why.into() }
}

/// `json.dumps(sorted(set(ids)))`: what Python hands `json_each`.
fn js<'a>(ids: impl IntoIterator<Item = &'a String>) -> String {
    let sorted: BTreeSet<&str> = ids.into_iter().map(String::as_str).collect();
    Py::List(sorted.into_iter().map(Py::str).collect()).dumps()
}

fn text(row: &dyn Row, i: usize) -> Result<Option<String>, mentis_record::RecordError> {
    reads::text(row, i)
}

fn column(row: &dyn Row, i: usize) -> Result<String, mentis_record::RecordError> {
    Ok(text(row, i)?.unwrap_or_default())
}

fn strings(scope: &mut dyn ReadScope, sql: &'static str, params: &[Param<'_>]) -> Result<Vec<Option<String>>, OpError> {
    let mut out = Vec::new();
    scope.query(sql, params, &mut |r| {
        out.push(text(r, 0)?);
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

fn exists(scope: &mut dyn ReadScope, sql: &'static str, params: &[Param<'_>]) -> Result<bool, OpError> {
    let mut found = false;
    scope.query(sql, params, &mut |_| {
        found = true;
        Ok(Flow::Stop)
    })?;
    Ok(found)
}

/// One entry as `Corpus.read` gives what these reads ask of it.
pub(crate) struct EntryRow {
    pub(crate) family: String,
    pub(crate) kind: Option<String>,
    /// The body as Python reads it: an erased one as its Kind's shape beside `erased`.
    pub(crate) body: Py,
    pub(crate) link: bool,
    pub(crate) recorded_at: Py,
    pub(crate) attributed_to: Py,
}

/// `store._ERASED_SHAPES`.
fn erased_shape(kind: Option<&str>, act: &str) -> Py {
    let mut out = match kind {
        Some("conversation") => dict([("name", Py::str("Deleted conversation")), ("about", Py::str(""))]),
        Some("contribution") => dict([("parts", Py::List(Vec::new())), ("addressed_to", Py::List(Vec::new()))]),
        Some("topic") => dict([("name", Py::str("Deleted topic")), ("about", Py::str(""))]),
        Some("admission") => dict([("content", Py::str("erased"))]),
        _ => dict([]),
    };
    out.set("erased", Py::str(act));
    out
}

pub(crate) fn entry(scope: &mut dyn ReadScope, id: &str) -> Result<Option<EntryRow>, OpError> {
    let mut got = None;
    scope.query(ENTRY, &[Param::Text(id)], &mut |r| {
        got = Some((
            column(r, 0)?,
            text(r, 1)?,
            column(r, 2)?,
            text(r, 3)?.is_some(),
            reads::number(r, 4)?,
            text(r, 5)?.map_or(Py::None, Py::str),
        ));
        Ok(Flow::Stop)
    })?;
    let Some((family, kind, raw, link, recorded_at, attributed_to)) = got else {
        return Ok(None);
    };
    let body = if raw.starts_with("{\"erased\":") {
        let held = pyjson::loads(&raw).ok_or_else(|| not_owned("a body Python has to read"))?;
        match held.get("erased") {
            Some(Py::Str(act)) => erased_shape(kind.as_deref(), act),
            _ => held,
        }
    } else {
        pyjson::loads(&raw).ok_or_else(|| not_owned("a body Python has to read"))?
    };
    Ok(Some(EntryRow {
        family,
        kind,
        body,
        link,
        recorded_at,
        attributed_to,
    }))
}

/// `erasure.erased_by` of a body's stored text: the deletion it names.
fn erased_by_text(raw: &str) -> Option<String> {
    if !raw.starts_with("{\"erased\":") {
        return None;
    }
    match pyjson::loads(raw)?.get("erased") {
        Some(Py::Str(act)) => Some(act.clone()),
        _ => None,
    }
}

/// `erasure.erased_by` of a body as read.
fn erased_by(body: &Py) -> bool {
    matches!(body.get("erased"), Some(Py::Str(_)))
}

/// `erasure._title`.
fn title(id: &str, body: &Py) -> Py {
    for key in ["title", "name", "statement", "text", "summary"] {
        if let Some(Py::Str(v)) = body.get(key) {
            let v = python::strip(v);
            if !v.is_empty() {
                return Py::str(v.chars().take(120).collect::<String>());
            }
        }
    }
    Py::str(id)
}

/// `Conversations.conversation_state`: `active`, `archived`, `trashed` or `deleted`.
pub fn conversation_state(scope: &mut dyn ReadScope, cid: &str) -> Result<&'static str, OpError> {
    let acts = strings(scope, STATE, &[Param::Text(cid)])?;
    let last = acts.into_iter().flatten().last();
    Ok(last
        .and_then(|act| STATE_ACTS.iter().find(|(a, _)| *a == act).map(|(_, s)| *s))
        .unwrap_or("active"))
}

/// `Conversations.is_conversation`: an entry of the Kind that is not a later version of one.
pub fn is_conversation(scope: &mut dyn ReadScope, cid: &str) -> Result<bool, OpError> {
    if cid.is_empty() {
        return Ok(false);
    }
    let Some(row) = entry(scope, cid)? else {
        return Ok(false);
    };
    if row.kind.as_deref() != Some("conversation") {
        return Ok(false);
    }
    Ok(!exists(scope, SUPERSEDES_FROM, &[Param::Text(cid)])?)
}

/// `Store._refs`: whether this Brain keeps the reference index.
pub fn keeps_index(scope: &mut dyn ReadScope) -> Result<bool, OpError> {
    exists(scope, HAS_INDEX, &[])
}

/// `erasure.index_rules_read`.
fn index_rules(scope: &mut dyn ReadScope) -> Result<i64, OpError> {
    let got = strings(scope, INDEX_RULES, &[Param::Text("~rules"), Param::Text("~rules")])?;
    Ok(match got.into_iter().next() {
        Some(Some(t)) => match python::int(&t) {
            python::PythonInt::Value(n) => i64::try_from(n).unwrap_or(0),
            _ => 0,
        },
        _ => 0,
    })
}

/// `erasure._index_current`: the refusal, or `None` when the index may judge files.
pub fn index_refusal(scope: &mut dyn ReadScope, root: &Path, cid: &str) -> Result<Option<Py>, OpError> {
    if !keeps_index(scope)? {
        return Ok(None);
    }
    let got = index_rules(scope)?;
    if got == REF_RULES {
        return Ok(None);
    }
    Ok(Some(dict([
        (
            "error",
            Py::str(format!(
                "the reference index was built by an earlier Mentis and may miss references, so no file can safely be judged exclusive yet. Restart the server (it rebuilds the index) or run `python -m mentis.conversation.erasure reindex \"{}\"`, then look again",
                root.display()
            )),
        ),
        ("code", Py::str("reference-index-stale")),
        ("conversation", Py::str(cid)),
        ("index_rules", Py::int(got)),
        ("rules", Py::int(REF_RULES)),
    ])))
}

/// `held.digest_of`.
pub fn digest_of(locator: Option<&Py>) -> Option<String> {
    let Some(Py::Str(locator)) = locator else {
        return None;
    };
    let d = locator.strip_prefix(LOCATOR)?;
    (d.len() == 64 && d.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        .then(|| d.to_owned())
}

/// `held.path(root, digest)`.
pub fn held_path(root: &Path, digest: &str) -> std::path::PathBuf {
    root.join(HELD_STORE[0])
        .join(HELD_STORE[1])
        .join(&digest[..2])
        .join(digest)
}

// -- the inventory -------------------------------------------------------------------------------

/// One file a deletion removes or keeps (`_file_label` and, when kept, why).
#[derive(Clone, Debug)]
pub struct File {
    pub id: String,
    pub label: Py,
    pub size: Py,
    pub digest: Option<String>,
    pub why: Option<String>,
}

/// `erasure.inventory`: everything a deletion of a Conversation erases and keeps.
#[derive(Clone, Debug, Default)]
pub struct Inventory {
    pub conversation: String,
    pub entries: Vec<String>,
    pub roots: Vec<String>,
    pub posts: Vec<String>,
    pub topics: Vec<String>,
    pub links_erased: Vec<String>,
    pub links_kept: usize,
    pub files_removed: Vec<File>,
    pub files_kept: Vec<File>,
    pub acts_erased: Vec<(String, String)>,
    pub acts_kept: Vec<(String, String)>,
    pub carrying: Vec<(String, String)>,
    pub deliveries: Vec<String>,
    pub surviving: Vec<Py>,
}

/// `_acts_about`: (act id, act, conversation) of every act whose `turn` or `about` names one of
/// these ids, in Python's dict order.
fn acts_about(
    scope: &mut dyn ReadScope,
    ids: &BTreeSet<String>,
    lag: &[LagRow],
) -> Result<Vec<(String, String, Option<String>)>, OpError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let list = js(ids.iter());
    let mut out: Vec<(String, String, Option<String>)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for sql in [ACTS_BY_TURN, ACTS_BY_REF] {
        let mut rows = Vec::new();
        scope.query(sql, &[Param::Text(&list)], &mut |r| {
            rows.push((column(r, 0)?, column(r, 1)?, text(r, 2)?));
            Ok(Flow::Continue)
        })?;
        for row in rows {
            match at.get(&row.0) {
                Some(&i) => out[i] = row,
                None => {
                    at.insert(row.0.clone(), out.len());
                    out.push(row);
                }
            }
        }
    }
    for (src, _, t, kind) in lag {
        if ids.contains(t) && kind.starts_with("act:") && !at.contains_key(src) {
            let mut got = None;
            scope.query(ACT_BY_ID, &[Param::Text(src)], &mut |r| {
                got = Some((column(r, 0)?, text(r, 1)?));
                Ok(Flow::Stop)
            })?;
            if let Some((act, conv)) = got {
                at.insert(src.clone(), out.len());
                out.push((src.clone(), act, conv));
            }
        }
    }
    Ok(out)
}

/// `_links_to_fixed_point`: (link ids whose body is erased, how many touched links had nothing to
/// erase).
fn links_to_fixed_point(scope: &mut dyn ReadScope, erased: &BTreeSet<String>) -> Result<(Vec<String>, usize), OpError> {
    let mut seen: HashSet<String> = erased.iter().cloned().collect();
    let mut out: BTreeSet<String> = BTreeSet::new();
    let mut empty = 0;
    let mut frontier: BTreeSet<String> = erased.clone();
    while !frontier.is_empty() {
        let mut next = BTreeSet::new();
        let list = js(frontier.iter());
        let mut rows = Vec::new();
        scope.query(LINKS_TOUCHING, &[Param::Text(&list), Param::Text(&list)], &mut |r| {
            rows.push((column(r, 0)?, column(r, 1)?));
            Ok(Flow::Continue)
        })?;
        for (lid, body) in rows {
            if !seen.insert(lid.clone()) {
                continue;
            }
            next.insert(lid.clone());
            if body == "{}" || erased_by_text(&body).is_some() {
                empty += 1;
                continue;
            }
            out.insert(lid);
        }
        frontier = next;
    }
    Ok((out.into_iter().collect(), empty))
}

/// `_shared_why`: why this file is not exclusive to the deleted Conversation, or `None`.
fn shared_why(
    scope: &mut dyn ReadScope,
    adm: &str,
    inside: &HashSet<String>,
    lag: &[LagRow],
) -> Result<Option<&'static str>, OpError> {
    let body = entry(scope, adm)?.map_or(Py::None, |e| e.body);
    if body.get("collection").is_some_and(Py::truthy) {
        return Ok(Some("part of a source collection"));
    }
    let mut refs: Vec<(String, String)> = Vec::new();
    scope.query(REFS_TO, &[Param::Text(adm)], &mut |r| {
        refs.push((column(r, 0)?, column(r, 1)?));
        Ok(Flow::Continue)
    })?;
    refs.extend(
        lag.iter()
            .filter(|(_, _, t, _)| t == adm)
            .map(|(src, _, _, kind)| (src.clone(), kind.clone())),
    );
    for (src, rel) in refs {
        if rel == "link:produced" || rel == "link:purged" || inside.contains(&src) {
            continue;
        }
        if rel == "link:pictured-by" {
            return Ok(Some("a profile picture"));
        }
        if rel.starts_with("act:") || rel.starts_with("detail:") || rel == "material" {
            return Ok(Some("supplied to work elsewhere"));
        }
        return Ok(Some("referenced by something that is kept"));
    }
    Ok(None)
}

/// `_file_label`: (label, size, digest).
fn file_label(scope: &mut dyn ReadScope, root: &Path, adm: &str) -> Result<(Py, Py, Option<String>), OpError> {
    let body = entry(scope, adm)?.map_or(Py::None, |e| e.body);
    let empty = dict([]);
    let body = if body.truthy() { body } else { empty.clone() };
    let env = body.get("envelope").filter(|v| v.truthy()).cloned().unwrap_or(empty);
    if !body.is_dict() || !env.is_dict() {
        return Err(not_owned("a file label Python would fail to read"));
    }
    let name = env
        .get("claimed_name")
        .filter(|v| v.truthy())
        .or_else(|| body.get("name").filter(|v| v.truthy()))
        .cloned()
        .unwrap_or_else(|| Py::str(adm));
    let mut size = body
        .get("size")
        .filter(|v| v.truthy())
        .or_else(|| env.get("size"))
        .cloned()
        .unwrap_or(Py::None);
    let digest = digest_of(body.get("locator"));
    if size == Py::None {
        size = match digest.as_deref().map(|d| std::fs::metadata(held_path(root, d))) {
            Some(Ok(meta)) => Py::int(meta.len()),
            _ => Py::None,
        };
    }
    Ok((name, size, digest))
}

/// `erasure.inventory(cv, cid)`. Read only.
pub fn inventory(scope: &mut dyn ReadScope, root: &Path, cid: &str) -> Result<Inventory, OpError> {
    let posts: Vec<String> = strings(scope, POSTS, &[Param::Text(cid)])?.into_iter().flatten().collect();
    let mut topics = Vec::new();
    for t in strings(scope, TOPICS, &[Param::Text(cid)])?.into_iter().flatten() {
        if !exists(scope, TOPIC_ELSEWHERE, &[Param::Text(&t), Param::Text(cid)])? {
            topics.push(t);
        }
    }
    let mut erase: BTreeSet<String> = BTreeSet::new();
    erase.insert(cid.to_owned());
    erase.extend(posts.iter().cloned());
    erase.extend(topics.iter().cloned());
    let roots = erase.clone();
    let mut kind_of: HashMap<String, Option<String>> = HashMap::new();
    {
        let list = js(erase.iter());
        scope.query(KINDS, &[Param::Text(&list)], &mut |r| {
            kind_of.insert(column(r, 0)?, text(r, 1)?);
            Ok(Flow::Continue)
        })?;
    }
    let mut frontier = erase.clone();
    while !frontier.is_empty() {
        let mut next = BTreeSet::new();
        let list = js(frontier.iter());
        let mut rows = Vec::new();
        scope.query(HANGING, &[Param::Text(&list)], &mut |r| {
            rows.push((column(r, 0)?, column(r, 1)?, column(r, 2)?, text(r, 3)?));
            Ok(Flow::Continue)
        })?;
        for (frm, to, rel, fkind) in rows {
            if erase.contains(&frm) {
                continue;
            }
            kind_of.insert(frm.clone(), fkind.clone());
            let to_kind = kind_of.get(&to).cloned().flatten();
            let version = VERSION_RELATIONS.contains(&rel.as_str())
                && (fkind == to_kind || fkind.as_deref() == Some("deletion"));
            let occurrence = fkind.as_deref().is_some_and(|k| OCCURRENCE_KINDS.contains(&k));
            if version || occurrence {
                next.insert(frm);
            }
        }
        erase.extend(next.iter().cloned());
        frontier = next;
    }
    let lag = if keeps_index(scope)? {
        lagging(scope).map_err(|why| not_owned(&why))?
    } else {
        Vec::new()
    };
    let mut acts_erased = Vec::new();
    let mut acts_kept = Vec::new();
    let mut seen_acts: HashSet<String> = HashSet::new();
    {
        let mut rows = Vec::new();
        scope.query(ACTS_HERE, &[Param::Text(cid)], &mut |r| {
            rows.push((column(r, 0)?, column(r, 1)?));
            Ok(Flow::Continue)
        })?;
        for (aid, act) in rows {
            seen_acts.insert(aid.clone());
            if KEEP_ACTS.contains(&act.as_str()) {
                acts_kept.push((aid, act));
            } else {
                acts_erased.push((aid, act));
            }
        }
    }
    for (aid, act, conv) in acts_about(scope, &erase, &lag)? {
        if seen_acts.contains(&aid) || conv.is_some() || KEEP_ACTS.contains(&act.as_str()) {
            continue;
        }
        seen_acts.insert(aid.clone());
        acts_erased.push((aid, act));
    }
    let deliveries: Vec<String> =
        strings(scope, DELIVERIES, &[Param::Text(cid)])?.into_iter().flatten().collect();
    let mut produced: BTreeSet<String> = BTreeSet::new();
    scope.query(PRODUCED, &[Param::Text(cid)], &mut |r| {
        produced.insert(column(r, 0)?);
        Ok(Flow::Continue)
    })?;
    let mut first: BTreeSet<String> = erase.clone();
    first.extend(acts_erased.iter().map(|(a, _)| a.clone()));
    first.extend(deliveries.iter().cloned());
    let (links_erased, links_kept) = links_to_fixed_point(scope, &first)?;
    let mut inside: HashSet<String> = first.iter().cloned().collect();
    inside.extend(links_erased.iter().cloned());
    let mut files_removed = Vec::new();
    let mut files_kept = Vec::new();
    for adm in &produced {
        let why = shared_why(scope, adm, &inside, &lag)?;
        let (label, size, digest) = file_label(scope, root, adm)?;
        let file = File {
            id: adm.clone(),
            label,
            size,
            digest,
            why: why.map(str::to_owned),
        };
        if why.is_some() {
            files_kept.push(file);
        } else {
            files_removed.push(file);
        }
    }
    let erase_files: BTreeSet<String> = files_removed.iter().map(|f| f.id.clone()).collect();
    let entry_ids: BTreeSet<String> = erase.union(&erase_files).cloned().collect();
    let mut carrying = Vec::new();
    if !entry_ids.is_empty() {
        for (aid, act, conv) in acts_about(scope, &entry_ids, &lag)? {
            if CARRYING_ACTS.contains(&act.as_str())
                && conv.as_deref().is_some_and(|c| c != cid)
                && !seen_acts.contains(&aid)
            {
                seen_acts.insert(aid.clone());
                carrying.push((aid, act));
            }
        }
    }
    let mut again: BTreeSet<String> = inside.iter().cloned().collect();
    again.extend(erase_files.iter().cloned());
    again.extend(carrying.iter().map(|(a, _)| a.clone()));
    let (more, _) = links_to_fixed_point(scope, &again)?;
    let links_erased: Vec<String> = links_erased
        .into_iter()
        .chain(more)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    // SURVIVING RECORDS linked to what is erased
    let mut surviving = Vec::new();
    {
        let list = js(erase.iter());
        let mut rows = Vec::new();
        scope.query(LINKED, &[Param::Text(&list), Param::Text(&list)], &mut |r| {
            rows.push((text(r, 1)?, text(r, 2)?, column(r, 3)?));
            Ok(Flow::Continue)
        })?;
        let mut seen: HashSet<String> = HashSet::new();
        for (frm, to, rel) in rows {
            let from_erased = frm.as_ref().is_some_and(|f| erase.contains(f));
            let Some(other) = (if from_erased { to } else { frm }) else {
                continue;
            };
            if erase.contains(&other) || seen.contains(&other) {
                continue;
            }
            seen.insert(other.clone());
            let Some(got) = entry(scope, &other)? else {
                continue;
            };
            if got.family != "entry" || got.link {
                continue;
            }
            if matches!(
                got.kind.as_deref(),
                Some("contribution" | "conversation" | "participant" | "topic")
            ) {
                continue;
            }
            surviving.push(dict([
                ("id", Py::str(&other)),
                ("kind", Py::opt_str(got.kind.as_deref())),
                ("title", title(&other, &got.body)),
                ("relation", Py::str(rel)),
            ]));
        }
    }
    Ok(Inventory {
        conversation: cid.to_owned(),
        entries: erase.into_iter().collect(),
        roots: roots.into_iter().collect(),
        posts: { let mut p = posts; p.sort(); p },
        topics: { let mut t = topics; t.sort(); t },
        links_erased,
        links_kept,
        files_removed,
        files_kept,
        acts_erased,
        acts_kept,
        carrying,
        deliveries,
        surviving,
    })
}

impl Inventory {
    /// `_targets_of`: the (table, row id) erase set, in Python's order.
    pub fn targets(&self) -> Vec<(&'static str, String)> {
        let mut out: Vec<(&'static str, String)> = Vec::new();
        out.extend(self.entries.iter().map(|e| ("entry", e.clone())));
        out.extend(self.files_removed.iter().map(|f| ("entry", f.id.clone())));
        out.extend(self.links_erased.iter().map(|l| ("entry", l.clone())));
        out.extend(self.acts_erased.iter().map(|(a, _)| ("operational", a.clone())));
        out.extend(self.carrying.iter().map(|(a, _)| ("operational", a.clone())));
        out.extend(self.deliveries.iter().map(|d| ("delivery", d.clone())));
        out
    }
}

/// `json.dumps(value, sort_keys=True)`: every dict's keys sorted, then Python's default spacing.
fn sorted_keys(value: &Py) -> Py {
    match value {
        Py::List(items) => Py::List(items.iter().map(sorted_keys).collect()),
        Py::Dict(items) => {
            let mut fields: Vec<(String, Py)> =
                items.iter().map(|(k, v)| (k.clone(), sorted_keys(v))).collect();
            fields.sort_by(|a, b| a.0.cmp(&b.0));
            Py::Dict(fields)
        }
        other => other.clone(),
    }
}

fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// `erasure._impact_of`: counts, labels and the token naming exactly this impact.
pub fn impact_of(scope: &mut dyn ReadScope, inv: &Inventory) -> Result<Py, OpError> {
    let cid = inv.conversation.as_str();
    let posts: BTreeSet<String> = inv.posts.iter().cloned().collect();
    let replies: BTreeSet<String> = {
        let list = js(posts.iter());
        strings(scope, REPLIES, &[Param::Text(&list)])?.into_iter().flatten().collect()
    };
    let roots: HashSet<&String> = inv.roots.iter().collect();
    let versions = inv.entries.iter().filter(|e| !roots.contains(e)).count();
    let mut others: BTreeSet<String> = strings(scope, OTHERS_LINKED_INTO, &[Param::Text(cid), Param::Text(cid)])?
        .into_iter()
        .flatten()
        .collect();
    {
        let list = js(posts.iter());
        others.extend(
            strings(scope, OTHERS_POSTS_LINKED, &[Param::Text(&list), Param::Text(cid)])?
                .into_iter()
                .flatten(),
        );
    }
    let mut work_across = Py::int(0);
    scope.query(
        WORK_ACROSS,
        &[Param::Text(cid), Param::Text(cid), Param::Text(cid), Param::Text(cid)],
        &mut |r| {
            work_across = reads::number(r, 0)?;
            Ok(Flow::Stop)
        },
    )?;
    let counts = dict([
        ("posts", Py::int(posts.difference(&replies).count())),
        ("replies", Py::int(replies.intersection(&posts).count())),
        ("versions", Py::int(versions)),
        ("topics", Py::int(inv.topics.len())),
        ("entries", Py::int(inv.entries.len())),
        ("links_with_words_erased", Py::int(inv.links_erased.len())),
        ("acts", Py::int(inv.acts_erased.len() + inv.carrying.len())),
        ("acts_kept", Py::int(inv.acts_kept.len())),
        ("runs_material", Py::int(inv.deliveries.len())),
    ]);
    let why = |f: &File| f.why.as_deref().map_or(Py::None, Py::str);
    let mut out = dict([
        ("conversation", Py::str(cid)),
        ("counts", counts),
        (
            "files_removed",
            Py::List(
                inv.files_removed
                    .iter()
                    .map(|f| dict([("label", f.label.clone()), ("size", f.size.clone())]))
                    .collect(),
            ),
        ),
        (
            "files_kept",
            Py::List(
                inv.files_kept
                    .iter()
                    .map(|f| dict([("label", f.label.clone()), ("why", why(f))]))
                    .collect(),
            ),
        ),
        ("surviving_records", Py::List(inv.surviving.clone())),
        (
            "relationships",
            dict([
                ("other_conversations", Py::List(others.into_iter().map(Py::str).collect())),
                ("work_across", work_across),
                ("surviving_records", Py::int(inv.surviving.len())),
            ]),
        ),
        ("cannot_erase", cannot_erase()),
    ]);
    // THE TOKEN NAMES WHAT WOULD BE DONE: every file's Admission id and digest, and a digest of
    // the exact erase set
    let mut erase_set: Vec<(&str, String)> = inv.targets();
    erase_set.sort();
    let erase_set = Py::List(
        erase_set
            .into_iter()
            .map(|(t, id)| Py::List(vec![Py::str(t), Py::str(id)]))
            .collect(),
    );
    out.set("erase_digest", Py::str(sha256_hex(&erase_set.dumps())));
    let digest = |f: &File| f.digest.as_deref().map_or(Py::None, Py::str);
    let mut basis = out.clone();
    basis.set(
        "files_removed_ids",
        Py::List(
            inv.files_removed
                .iter()
                .map(|f| Py::List(vec![Py::str(&f.id), digest(f)]))
                .collect(),
        ),
    );
    basis.set(
        "files_kept_ids",
        Py::List(
            inv.files_kept
                .iter()
                .map(|f| Py::List(vec![Py::str(&f.id), digest(f), why(f)]))
                .collect(),
        ),
    );
    out.set("token", Py::str(sha256_hex(&sorted_keys(&basis).dumps())));
    Ok(out)
}

/// Why an impact or a deletion is refused, as `versions.Refused` carries it.
#[derive(Clone, Debug)]
pub struct Refused(pub Py);

impl Refused {
    pub fn code(&self) -> Option<&str> {
        self.0.get("code").and_then(Py::as_str)
    }
}

pub fn not_in_trash(cid: &str, state: &str) -> Refused {
    Refused(dict([
        ("error", Py::str("only a conversation in Trash can be permanently deleted")),
        ("conversation", Py::str(cid)),
        ("state", Py::str(state)),
        ("code", Py::str("not-in-trash")),
    ]))
}

/// `erasure.impact(cv, cid)`: requires Trash.
pub fn impact(scope: &mut dyn ReadScope, root: &Path, cid: &str) -> Result<Result<Py, Refused>, OpError> {
    let state = conversation_state(scope, cid)?;
    if !is_conversation(scope, cid)? && state != "deleted" {
        return Ok(Err(Refused(dict([
            ("error", Py::str(format!("{cid} is not a conversation in this record"))),
            ("conversation", Py::str(cid)),
        ]))));
    }
    if state != "trashed" {
        return Ok(Err(not_in_trash(cid, state)));
    }
    if let Some(refusal) = index_refusal(scope, root, cid)? {
        return Ok(Err(Refused(refusal)));
    }
    let inv = inventory(scope, root, cid)?;
    Ok(Ok(impact_of(scope, &inv)?))
}

/// `GET .../deletion-impact`'s answer to a refusal (`fluid.handle_get`): 409 `not-in-trash`,
/// 422 otherwise, with `refused`.
pub fn refused_answer(refused: Refused) -> (u16, Py) {
    let status = if refused.code() == Some("not-in-trash") { 409 } else { 422 };
    let mut body = refused.0;
    body.set("refused", Py::Bool(true));
    (status, body)
}

// -- tombstones ----------------------------------------------------------------------------------

/// `erasure.deleted(cv)[cid]`: (at, by, act) of its latest deletion.
pub fn deletion_of(scope: &mut dyn ReadScope, cid: &str) -> Result<Option<(Py, Py, String)>, OpError> {
    let mut got = None;
    scope.query(DELETIONS, &[Param::Text(DELETED)], &mut |r| {
        if text(r, 0)?.as_deref() == Some(cid) {
            got = Some((
                reads::number(r, 1)?,
                text(r, 2)?.map_or(Py::None, Py::str),
                column(r, 3)?,
            ));
        }
        Ok(Flow::Continue)
    })?;
    Ok(got)
}

/// Every deleted Conversation, in the order `erasure.deleted` keys them (first deletion's place).
pub fn deleted_all(scope: &mut dyn ReadScope) -> Result<Vec<String>, OpError> {
    let mut out: Vec<String> = Vec::new();
    scope.query(DELETIONS, &[Param::Text(DELETED)], &mut |r| {
        if let Some(cid) = text(r, 0)?
            && !out.contains(&cid)
        {
            out.push(cid);
        }
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

/// An act's `detail` as Python reads it (`{}` where it holds nothing).
pub fn act_detail(scope: &mut dyn ReadScope, aid: &str) -> Result<Py, OpError> {
    let got = strings(scope, ACT_DETAIL, &[Param::Text(aid)])?;
    let detail = match got.into_iter().next().flatten() {
        Some(raw) => pyjson::loads(&raw).ok_or_else(|| not_owned("a detail Python has to read"))?,
        None => Py::None,
    };
    Ok(if detail.truthy() { detail } else { dict([]) })
}

/// `erasure.cleanup_status(cv, cid)`: the latest recorded cleanup, `pending` with none.
pub fn cleanup_status(scope: &mut dyn ReadScope, cid: &str) -> Result<Py, OpError> {
    let mut got = None;
    scope.query(LATEST_CLEANUP, &[Param::Text(cid), Param::Text(CLEANUP_ACT)], &mut |r| {
        got = Some((column(r, 0)?, reads::number(r, 1)?, text(r, 2)?));
        Ok(Flow::Stop)
    })?;
    let Some((aid, at, detail)) = got else {
        return Ok(dict([
            ("status", Py::str("pending")),
            ("reason", Py::str("no cleanup attempt recorded yet")),
            ("act", Py::None),
            ("at", Py::None),
        ]));
    };
    let detail = match detail {
        Some(raw) => pyjson::loads(&raw).ok_or_else(|| not_owned("a detail Python has to read"))?,
        None => Py::None,
    };
    let mut out = if detail.truthy() { detail } else { dict([]) };
    if !out.is_dict() {
        return Err(not_owned("a cleanup detail that isn't an object"));
    }
    out.set("act", Py::str(aid));
    out.set("at", at);
    Ok(out)
}

/// `erasure._status_view`.
fn status_view(st: &Py) -> Py {
    let inner = |key: &str, inner: &str| {
        st.get(key)
            .filter(|v| v.truthy())
            .and_then(|v| v.get(inner))
            .cloned()
            .unwrap_or(Py::None)
    };
    let remaining = st
        .get("files")
        .filter(|v| v.truthy())
        .and_then(|f| f.get("remaining"))
        .and_then(Py::as_list)
        .map_or(0, <[Py]>::len);
    dict([
        ("status", st.get("status").cloned().unwrap_or(Py::None)),
        ("at", st.get("at").cloned().unwrap_or(Py::None)),
        ("act", st.get("act").cloned().unwrap_or(Py::None)),
        ("reason", st.get("reason").cloned().unwrap_or(Py::None)),
        ("database", inner("database", "verified")),
        ("files_remaining", Py::int(remaining)),
        ("ledger", inner("ledger", "written")),
    ])
}

/// `erasure._surviving_now`: records kept that still point at the deleted Conversation or its
/// erased posts.
fn surviving_now(scope: &mut dyn ReadScope, cid: &str) -> Result<Vec<Py>, OpError> {
    let mut erased: BTreeSet<String> = strings(scope, ERASED_HERE, &[Param::Text(cid)])?
        .into_iter()
        .flatten()
        .collect();
    erased.insert(cid.to_owned());
    let list = js(erased.iter());
    let mut rows = Vec::new();
    // `link_from, link_to, link_relation` of LINKED, whose first column is the link's id
    scope.query(LINKED, &[Param::Text(&list), Param::Text(&list)], &mut |r| {
        rows.push((text(r, 1)?, text(r, 2)?, text(r, 3)?));
        Ok(Flow::Continue)
    })?;
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (frm, to, rel) in rows {
        let from_erased = frm.as_ref().is_some_and(|f| erased.contains(f));
        let Some(other) = (if from_erased { to } else { frm }) else {
            continue;
        };
        if erased.contains(&other) || seen.contains(&other) {
            continue;
        }
        seen.insert(other.clone());
        let Some(got) = entry(scope, &other)? else {
            continue;
        };
        if got.family != "entry" || got.link {
            continue;
        }
        if matches!(
            got.kind.as_deref(),
            Some("contribution" | "conversation" | "participant" | "topic")
        ) {
            continue;
        }
        if erased_by(&got.body) {
            continue;
        }
        out.push(dict([
            ("id", Py::str(&other)),
            ("kind", Py::opt_str(got.kind.as_deref())),
            ("title", title(&other, &got.body)),
            ("relation", Py::opt_str(rel.as_deref())),
        ]));
    }
    Ok(out)
}

/// `erasure.tombstone(cv, cid)` with its surviving records: `None` for a Conversation that was
/// never deleted.
pub fn tombstone(scope: &mut dyn ReadScope, cid: &str) -> Result<Option<Py>, OpError> {
    let Some((at, by, act)) = deletion_of(scope, cid)? else {
        return Ok(None);
    };
    let made = entry(scope, cid)?;
    let detail = act_detail(scope, &act)?;
    let counts = detail
        .get("impact")
        .filter(|v| v.truthy())
        .cloned()
        .unwrap_or_else(|| dict([]));
    let status = cleanup_status(scope, cid)?;
    let (created, created_by) = match made {
        Some(e) => (e.recorded_at, e.attributed_to),
        None => (Py::None, Py::None),
    };
    let surviving = surviving_now(scope, cid)?;
    Ok(Some(dict([
        ("id", Py::str(cid)),
        ("kind", Py::str("conversation")),
        ("deleted", Py::Bool(true)),
        ("name", Py::str("Deleted conversation")),
        ("created", created),
        ("created_by", created_by),
        ("deleted_at", at),
        ("deleted_by", by),
        ("act", Py::str(act)),
        ("counts", counts),
        ("physical_cleanup", status_view(&status)),
        ("surviving_records", Py::List(surviving)),
    ])))
}
