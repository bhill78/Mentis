//! Native Conversation and Turn exchange exports.
//!
//! The closure is read through one `ReadScope`, hence one SQLite snapshot.  Stored erasure markers
//! and their attestations are carried verbatim; this module never calls a presentation reader that
//! could replace a marker with a friendly shape.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_ops::OpError;
use mentis_ops::pyjson::{Py, dict};
use mentis_record::{Flow, Param, ReadClass, ReadScope, RecordError, Row, Value as DbValue};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::{Ask, Context, Door, Reply, Route};
use crate::pressure;

#[derive(Debug)]
enum ExportError {
    Record(RecordError),
    Message(String),
}

impl ExportError {
    fn message(&self) -> String {
        match self {
            Self::Record(error) => error.to_string(),
            Self::Message(error) => error.clone(),
        }
    }

    fn under_pressure(&self) -> bool {
        matches!(self, Self::Record(error) if pressure::under_pressure(&OpError::Record(error.clone())))
    }
}

impl From<RecordError> for ExportError {
    fn from(error: RecordError) -> Self {
        Self::Record(error)
    }
}

impl From<String> for ExportError {
    fn from(error: String) -> Self {
        Self::Message(error)
    }
}

impl From<&str> for ExportError {
    fn from(error: &str) -> Self {
        Self::Message(error.to_owned())
    }
}

type ExportResult<T> = Result<T, ExportError>;

pub const CONVERSATION: Route = Route {
    name: "conversation-export",
    door: Door::Export,
    answer: answer_conversation,
};
pub const TURN: Route = Route {
    name: "turn-export",
    door: Door::Export,
    answer: answer_turn,
};

// Kept as literals: ReadScope deliberately accepts no request-built SQL.
const ENTRY_IDS: &str = "SELECT seq,id,family,def_name,def_version,body,attributed_to,written_by,recorded_at,origin,link_from,link_to,link_relation,link_relation_version,prev_hash,hash FROM entry WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const LINKS_REL_TO: &str = "SELECT seq,id,family,def_name,def_version,body,attributed_to,written_by,recorded_at,origin,link_from,link_to,link_relation,link_relation_version,prev_hash,hash FROM entry WHERE link_relation IN (SELECT value FROM json_each(?1)) AND link_to IN (SELECT value FROM json_each(?2)) ORDER BY seq";
const LINKS_REL_FROM: &str = "SELECT seq,id,family,def_name,def_version,body,attributed_to,written_by,recorded_at,origin,link_from,link_to,link_relation,link_relation_version,prev_hash,hash FROM entry WHERE link_relation IN (SELECT value FROM json_each(?1)) AND link_from IN (SELECT value FROM json_each(?2)) ORDER BY seq";
const LINKS_FROM: &str = "SELECT seq,id,family,def_name,def_version,body,attributed_to,written_by,recorded_at,origin,link_from,link_to,link_relation,link_relation_version,prev_hash,hash FROM entry WHERE link_relation IS NOT NULL AND link_from IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const DEFINITIONS: &str = "SELECT seq,id,family,def_name,def_version,body,attributed_to,written_by,recorded_at,origin,link_from,link_to,link_relation,link_relation_version,prev_hash,hash FROM entry WHERE family = 'definition' AND def_name = ?1 ORDER BY seq";
const ROLE: &str = "SELECT json_extract(body, '$.relation') FROM entry WHERE family = 'definition' AND json_extract(body, '$.substrate_role') = ?1 ORDER BY seq LIMIT 1";
const ACT_IDS: &str = "SELECT seq,id,at,actor,act,conversation,turn,execution,runtime,because,caused_by,about,detail,prev_hash,hash FROM operational WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const ACT_CONVERSATIONS: &str = "SELECT seq,id,at,actor,act,conversation,turn,execution,runtime,because,caused_by,about,detail,prev_hash,hash FROM operational WHERE conversation IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const ACT_TURNS: &str = "SELECT seq,id,at,actor,act,conversation,turn,execution,runtime,because,caused_by,about,detail,prev_hash,hash FROM operational WHERE turn IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const ACT_NAMED: &str = "SELECT seq,id,at,actor,act,conversation,turn,execution,runtime,because,caused_by,about,detail,prev_hash,hash FROM operational WHERE act = ?1 ORDER BY seq";
const ACT_CAUSED: &str = "SELECT seq,id,at,actor,act,conversation,turn,execution,runtime,because,caused_by,about,detail,prev_hash,hash FROM operational WHERE caused_by IN (SELECT value FROM json_each(?1)) ORDER BY seq";
const DELETED: &str = "SELECT 1 FROM operational INDEXED BY idx_operational_conversation \
    WHERE conversation = ?1 AND act = 'conversation-deleted' LIMIT 1";
const LEDGER: &str =
    "SELECT seq,id,from_version,to_version,checksum FROM schema_migration ORDER BY seq";
const ENTRY_HEAD: &str = "SELECT COUNT(*),COALESCE(MAX(seq),0),(SELECT hash FROM entry ORDER BY seq DESC LIMIT 1) FROM entry";
const OP_HEAD: &str = "SELECT COUNT(*),COALESCE(MAX(seq),0),(SELECT hash FROM operational ORDER BY seq DESC LIMIT 1) FROM operational";
const DELIVERY_HEAD: &str = "SELECT COUNT(*),COALESCE(MAX(seq),0),(SELECT hash FROM delivery ORDER BY seq DESC LIMIT 1) FROM delivery";
const ERASURES: &str = "SELECT tbl,row_id,deletion,row_hash,residual FROM erasure WHERE (tbl = 'entry' AND row_id IN (SELECT value FROM json_each(?1))) OR (tbl = 'operational' AND row_id IN (SELECT value FROM json_each(?2))) ORDER BY tbl,row_id";

/// Every statement an export can run, for `door_query_plans`.
pub const STATEMENTS: &[&str] = &[
    ENTRY_IDS,
    LINKS_REL_TO,
    LINKS_REL_FROM,
    LINKS_FROM,
    DEFINITIONS,
    ROLE,
    ACT_IDS,
    ACT_CONVERSATIONS,
    ACT_TURNS,
    ACT_NAMED,
    ACT_CAUSED,
    DELETED,
    LEDGER,
    ENTRY_HEAD,
    OP_HEAD,
    DELIVERY_HEAD,
    ERASURES,
];

const CONVERSATION_KIND: &str = "conversation";
const TURN_KIND: &str = "contribution";
const PARTICIPANT: &str = "participant";
const TOPIC: &str = "topic";
const ANCHOR: &str = "anchor";
const REACTION: &str = "reaction";
const ADMISSION: &str = "admission";
const SUPERSEDES: &str = "supersedes";
const ESTABLISHES: &str = "establishes";
const SCOPED_TO: &str = "scoped-to";
const CARRIES_INTAKE: &str = "carries-intake";
const DESIGNATED_AS: &str = "designated-as";
const IN_CONVERSATION: &str = "in-conversation";
const TOPIC_OF: &str = "topic-of";
const PARTICIPATES_IN: &str = "participates-in";
const ANCHORS_IN: &str = "anchors-in";
const REACTS_TO: &str = "reacts-to";
const ABOUT_TOPIC: &str = "about-topic";
const PURGED: &str = "purged";
const TURN_ADDRESSED: &str = "turn-addressed";
const DECISION_FORM: &str = "decision-form";
const DECISION_FORM_ATTACHED: &str = "decision-form-attached";
const EXPECTATION_RECORDED: &str = "expectation-recorded";
const EXPECTATION_MET: &str = "expectation-met";
const DECISION_ANSWERED: &str = "decision-answered";
const PARTICIPANT_RENAMED: &str = "participant-renamed";

const THREAD_RELATIONS: &[&str] = &[
    IN_CONVERSATION,
    "replies-to",
    ABOUT_TOPIC,
    TOPIC_OF,
    PARTICIPATES_IN,
    ANCHORS_IN,
    REACTS_TO,
    "opened-from",
    "draws-on",
    "shown-in",
    "produced",
];
const CONVERSATION_ACTS: &[&str] = &[
    "conversation-renamed",
    "conversation-named-provisionally",
    "conversation-archived",
    "conversation-unarchived",
    "conversation-trashed",
    "conversation-restored",
];

#[derive(Clone, Debug)]
struct Entry {
    seq: i64,
    id: String,
    family: String,
    def_name: Option<String>,
    def_version: Option<i64>,
    body: String,
    attributed_to: String,
    written_by: Option<String>,
    recorded_at: f64,
    origin: Option<String>,
    link_from: Option<String>,
    link_to: Option<String>,
    link_relation: Option<String>,
    link_relation_version: Option<i64>,
    hash: Option<String>,
}

#[derive(Clone, Debug)]
struct Act {
    seq: i64,
    id: String,
    at: f64,
    actor: String,
    act: String,
    conversation: Option<String>,
    turn: Option<String>,
    execution: Option<String>,
    runtime: Option<String>,
    because: Option<String>,
    caused_by: Option<String>,
    about: String,
    detail: String,
    hash: Option<String>,
}

fn text(row: &dyn Row, n: usize) -> Result<String, RecordError> {
    row.value(n)?
        .text()
        .map(str::to_owned)
        .ok_or(RecordError::NoSuchColumn { column: n })
}
fn opt_text(row: &dyn Row, n: usize) -> Result<Option<String>, RecordError> {
    Ok(match row.value(n)? {
        DbValue::Null => None,
        v => v.text().map(str::to_owned),
    })
}
fn integer(row: &dyn Row, n: usize) -> Result<i64, RecordError> {
    row.value(n)?
        .integer()
        .ok_or(RecordError::NoSuchColumn { column: n })
}
fn opt_integer(row: &dyn Row, n: usize) -> Result<Option<i64>, RecordError> {
    Ok(match row.value(n)? {
        DbValue::Null => None,
        v => v.integer(),
    })
}
fn real(row: &dyn Row, n: usize) -> Result<f64, RecordError> {
    match row.value(n)? {
        DbValue::Real(v) => Ok(v),
        DbValue::Integer(v) => Ok(v as f64),
        _ => Err(RecordError::NoSuchColumn { column: n }),
    }
}

fn entry(row: &dyn Row) -> Result<Entry, RecordError> {
    Ok(Entry {
        seq: integer(row, 0)?,
        id: text(row, 1)?,
        family: text(row, 2)?,
        def_name: opt_text(row, 3)?,
        def_version: opt_integer(row, 4)?,
        body: text(row, 5)?,
        attributed_to: text(row, 6)?,
        written_by: opt_text(row, 7)?,
        recorded_at: real(row, 8)?,
        origin: opt_text(row, 9)?,
        link_from: opt_text(row, 10)?,
        link_to: opt_text(row, 11)?,
        link_relation: opt_text(row, 12)?,
        link_relation_version: opt_integer(row, 13)?,
        hash: opt_text(row, 15)?,
    })
}
fn act(row: &dyn Row) -> Result<Act, RecordError> {
    Ok(Act {
        seq: integer(row, 0)?,
        id: text(row, 1)?,
        at: real(row, 2)?,
        actor: text(row, 3)?,
        act: text(row, 4)?,
        conversation: opt_text(row, 5)?,
        turn: opt_text(row, 6)?,
        execution: opt_text(row, 7)?,
        runtime: opt_text(row, 8)?,
        because: opt_text(row, 9)?,
        caused_by: opt_text(row, 10)?,
        about: text(row, 11)?,
        detail: text(row, 12)?,
        hash: opt_text(row, 14)?,
    })
}

fn strings<I, S>(values: I) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    serde_json::to_string(
        &values
            .into_iter()
            .map(|v| v.as_ref().to_owned())
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

struct Db<'a> {
    scope: &'a mut dyn ReadScope,
}
impl Db<'_> {
    fn entries<I, S>(&mut self, ids: I) -> Result<BTreeMap<String, Entry>, RecordError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let ids = strings(ids);
        let mut out = BTreeMap::new();
        self.scope
            .query(ENTRY_IDS, &[Param::Text(&ids)], &mut |r| {
                let e = entry(r)?;
                out.insert(e.id.clone(), e);
                Ok(Flow::Continue)
            })?;
        Ok(out)
    }
    fn links(
        &mut self,
        rels: Option<&[&str]>,
        to: Option<&BTreeSet<String>>,
        from: Option<&BTreeSet<String>>,
    ) -> Result<Vec<Entry>, RecordError> {
        let rel = rels.map(|x| strings(x.iter().copied()));
        let to_s = to.map(|x| strings(x));
        let from_s = from.map(|x| strings(x));
        let mut out = Vec::new();
        let (sql, params): (&'static str, Vec<Param<'_>>) =
            match (rel.as_deref(), to_s.as_deref(), from_s.as_deref()) {
                (Some(r), Some(t), None) => (LINKS_REL_TO, vec![Param::Text(r), Param::Text(t)]),
                (Some(r), None, Some(f)) => (LINKS_REL_FROM, vec![Param::Text(r), Param::Text(f)]),
                (None, None, Some(f)) => (LINKS_FROM, vec![Param::Text(f)]),
                _ => return Ok(out),
            };
        self.scope.query(sql, &params, &mut |r| {
            out.push(entry(r)?);
            Ok(Flow::Continue)
        })?;
        Ok(out)
    }
    fn definitions(&mut self, name: &str) -> Result<Vec<Entry>, RecordError> {
        let mut o = Vec::new();
        self.scope
            .query(DEFINITIONS, &[Param::Text(name)], &mut |r| {
                o.push(entry(r)?);
                Ok(Flow::Continue)
            })?;
        Ok(o)
    }
    fn role(&mut self, role: &str) -> Result<Option<String>, RecordError> {
        let mut o = None;
        self.scope.query(ROLE, &[Param::Text(role)], &mut |r| {
            o = opt_text(r, 0)?;
            Ok(Flow::Stop)
        })?;
        Ok(o)
    }
    fn acts_json(
        &mut self,
        sql: &'static str,
        values: &BTreeSet<String>,
    ) -> Result<Vec<Act>, RecordError> {
        let p = strings(values);
        let mut o = Vec::new();
        self.scope.query(sql, &[Param::Text(&p)], &mut |r| {
            o.push(act(r)?);
            Ok(Flow::Continue)
        })?;
        Ok(o)
    }
    fn acts_named(&mut self, name: &str) -> Result<Vec<Act>, RecordError> {
        let mut o = Vec::new();
        self.scope
            .query(ACT_NAMED, &[Param::Text(name)], &mut |r| {
                o.push(act(r)?);
                Ok(Flow::Continue)
            })?;
        Ok(o)
    }
    fn deleted(&mut self, cid: &str) -> Result<bool, RecordError> {
        let mut yes = false;
        self.scope.query(DELETED, &[Param::Text(cid)], &mut |_| {
            yes = true;
            Ok(Flow::Stop)
        })?;
        Ok(yes)
    }
}

fn parsed(raw: &str, empty: Value) -> Value {
    serde_json::from_str(raw).unwrap_or(empty)
}
fn body(e: &Entry) -> Map<String, Value> {
    parsed(&e.body, json!({}))
        .as_object()
        .cloned()
        .unwrap_or_default()
}
fn detail(a: &Act) -> Map<String, Value> {
    parsed(&a.detail, json!({}))
        .as_object()
        .cloned()
        .unwrap_or_default()
}
fn about(a: &Act) -> Vec<Value> {
    parsed(&a.about, json!([]))
        .as_array()
        .cloned()
        .unwrap_or_default()
}
fn is_node(e: &Entry) -> bool {
    e.family == "entry" && e.link_relation.is_none()
}

struct Closure<'a> {
    records: Db<'a>,
    sup: String,
    establishes: String,
    never: BTreeSet<String>,
    rows: BTreeMap<String, Entry>,
    acts: BTreeMap<String, Act>,
    refs: BTreeSet<String>,
    blobs: BTreeMap<String, String>,
    purged: Vec<String>,
}

impl<'a> Closure<'a> {
    fn new(mut db: Db<'a>) -> Result<Self, RecordError> {
        let sup = db.role(SUPERSEDES)?.unwrap_or_else(|| SUPERSEDES.into());
        let establishes = db.role(ESTABLISHES)?.unwrap_or_else(|| ESTABLISHES.into());
        let never = [
            establishes.clone(),
            SCOPED_TO.into(),
            CARRIES_INTAKE.into(),
            DESIGNATED_AS.into(),
        ]
        .into_iter()
        .collect();
        Ok(Self {
            records: db,
            sup,
            establishes,
            never,
            rows: BTreeMap::new(),
            acts: BTreeMap::new(),
            refs: BTreeSet::new(),
            blobs: BTreeMap::new(),
            purged: Vec::new(),
        })
    }
    fn add<I: IntoIterator<Item = Entry>>(&mut self, rows: I) {
        for e in rows {
            if !e
                .link_relation
                .as_ref()
                .is_some_and(|r| self.never.contains(r))
            {
                self.rows.entry(e.id.clone()).or_insert(e);
            }
        }
    }
    fn nodes(&self, kind: Option<&str>) -> Vec<Entry> {
        self.rows
            .values()
            .filter(|e| is_node(e) && kind.is_none_or(|k| e.def_name.as_deref() == Some(k)))
            .cloned()
            .collect()
    }
    fn lines(&mut self) -> Result<(), RecordError> {
        let mut frontier: BTreeSet<String> = self.rows.keys().cloned().collect();
        while !frontier.is_empty() {
            let rel = [self.sup.as_str()];
            let mut found = self.records.links(Some(&rel), Some(&frontier), None)?;
            found.extend(self.records.links(Some(&rel), None, Some(&frontier))?);
            let mut ends = BTreeSet::new();
            for l in &found {
                if !self.rows.contains_key(&l.id) {
                    if let Some(x) = &l.link_from {
                        ends.insert(x.clone());
                    }
                    if let Some(x) = &l.link_to {
                        ends.insert(x.clone());
                    }
                }
            }
            for k in self.rows.keys() {
                ends.remove(k);
            }
            let got = self.records.entries(&ends)?;
            let before: BTreeSet<String> = self.rows.keys().cloned().collect();
            let mut fresh = Vec::new();
            for l in found {
                if self.rows.contains_key(&l.id) {
                    continue;
                }
                let far = [
                    l.link_from
                        .as_ref()
                        .and_then(|x| got.get(x).or_else(|| self.rows.get(x))),
                    l.link_to
                        .as_ref()
                        .and_then(|x| got.get(x).or_else(|| self.rows.get(x))),
                ];
                if far.iter().any(|x| {
                    x.is_none()
                        || x.unwrap()
                            .link_relation
                            .as_ref()
                            .is_some_and(|r| self.never.contains(r))
                }) {
                    for x in [&l.link_from, &l.link_to].into_iter().flatten() {
                        if !got.contains_key(x) && !self.rows.contains_key(x) {
                            self.refs.insert(x.clone());
                        }
                    }
                    continue;
                }
                fresh.push(l);
                for x in far.into_iter().flatten() {
                    if !self.rows.contains_key(&x.id) {
                        fresh.push(x.clone());
                    }
                }
            }
            self.add(fresh);
            frontier = self
                .rows
                .keys()
                .filter(|x| !before.contains(*x))
                .cloned()
                .collect();
        }
        Ok(())
    }
    fn inbound(
        &mut self,
        relation: &str,
        to: &BTreeSet<String>,
        kinds: &[&str],
    ) -> Result<Vec<Entry>, RecordError> {
        let links = self.records.links(Some(&[relation]), Some(to), None)?;
        let got = self
            .records
            .entries(links.iter().filter_map(|l| l.link_from.as_ref()))?;
        let mut pulled = Vec::new();
        for l in links {
            if let Some(n) = l
                .link_from
                .as_ref()
                .and_then(|x| got.get(x))
                .filter(|e| is_node(e) && kinds.contains(&e.def_name.as_deref().unwrap_or("")))
            {
                self.add([l, n.clone()]);
                pulled.push(n.clone());
            }
        }
        Ok(pulled)
    }
    fn outbound(
        &mut self,
        relations: Option<&[&str]>,
        from: Option<BTreeSet<String>>,
    ) -> Result<(), RecordError> {
        let ids = from.unwrap_or_else(|| {
            self.nodes(None)
                .into_iter()
                .filter(|n| n.def_name.as_deref() != Some(PARTICIPANT))
                .map(|n| n.id)
                .collect()
        });
        for l in self.records.links(relations, None, Some(&ids))? {
            if l.link_relation
                .as_ref()
                .is_some_and(|r| self.never.contains(r) || r == &self.sup)
            {
                continue;
            }
            if let Some(x) = &l.link_to {
                self.refs.insert(x.clone());
            }
            self.add([l]);
        }
        Ok(())
    }
    fn turn_shape(&mut self) -> Result<(), RecordError> {
        let turns = self
            .nodes(Some(TURN_KIND))
            .into_iter()
            .map(|n| n.id)
            .collect();
        let anchors = self.inbound(ANCHORS_IN, &turns, &[ANCHOR])?;
        let aids = anchors.into_iter().map(|n| n.id).collect();
        self.inbound(REACTS_TO, &aids, &[REACTION])?;
        self.lines()
    }
    fn meaning_acts(
        &mut self,
        conversations: BTreeSet<String>,
        turns: BTreeSet<String>,
        pending: bool,
    ) -> Result<(), RecordError> {
        let mut rows = Vec::new();
        if !conversations.is_empty() {
            rows.extend(
                self.records
                    .acts_json(ACT_CONVERSATIONS, &conversations)?
                    .into_iter()
                    .filter(|a| CONVERSATION_ACTS.contains(&a.act.as_str())),
            );
        }
        if !turns.is_empty() {
            rows.extend(
                self.records
                    .acts_json(ACT_TURNS, &turns)?
                    .into_iter()
                    .filter(|a| {
                        [TURN_ADDRESSED, DECISION_FORM, DECISION_FORM_ATTACHED]
                            .contains(&a.act.as_str())
                    }),
            );
        }
        if pending && !conversations.is_empty() {
            rows.extend(
                self.records
                    .acts_json(ACT_CONVERSATIONS, &conversations)?
                    .into_iter()
                    .filter(|a| a.act == DECISION_FORM && a.turn.is_none()),
            );
        }
        let attached: BTreeSet<String> = rows
            .iter()
            .filter(|a| a.act == DECISION_FORM_ATTACHED)
            .filter_map(|a| a.caused_by.clone())
            .collect();
        if !attached.is_empty() {
            rows.extend(
                self.records
                    .acts_json(ACT_IDS, &attached)?
                    .into_iter()
                    .filter(|a| a.act == DECISION_FORM),
            );
        }
        let forms: BTreeSet<String> = rows
            .iter()
            .filter(|a| a.act == DECISION_FORM)
            .map(|a| a.id.clone())
            .collect();
        if !forms.is_empty() {
            rows.extend(
                self.records
                    .acts_named(EXPECTATION_RECORDED)?
                    .into_iter()
                    .filter(|a| {
                        detail(a)
                            .get("form")
                            .and_then(Value::as_str)
                            .is_some_and(|x| forms.contains(x))
                    }),
            );
        }
        let qids: BTreeSet<String> = rows
            .iter()
            .filter(|a| a.act == EXPECTATION_RECORDED)
            .map(|a| a.id.clone())
            .collect();
        if !qids.is_empty() {
            rows.extend(
                self.records
                    .acts_json(ACT_CAUSED, &qids)?
                    .into_iter()
                    .filter(|a| [DECISION_ANSWERED, EXPECTATION_MET].contains(&a.act.as_str())),
            );
        }
        for a in rows {
            self.acts.entry(a.id.clone()).or_insert(a);
        }
        Ok(())
    }
    fn participants(&mut self) -> Result<(), RecordError> {
        let mut named = BTreeSet::new();
        for e in self.rows.values() {
            named.insert(e.attributed_to.clone());
            if e.def_name.as_deref() == Some(TURN_KIND) {
                if let Some(xs) = body(e).get("addressed_to").and_then(Value::as_array) {
                    named.extend(xs.iter().filter_map(Value::as_str).map(str::to_owned));
                }
            }
        }
        for a in self.acts.values() {
            named.insert(a.actor.clone());
            if a.act == TURN_ADDRESSED {
                named.extend(about(a).iter().filter_map(Value::as_str).map(str::to_owned));
            }
        }
        let got = self.records.entries(&named)?;
        self.add(
            got.into_values()
                .filter(|e| is_node(e) && e.def_name.as_deref() == Some(PARTICIPANT)),
        );
        self.lines()
    }
    fn participant_acts(&mut self) -> Result<(), RecordError> {
        let people: BTreeSet<String> = self
            .nodes(Some(PARTICIPANT))
            .into_iter()
            .map(|n| n.id)
            .collect();
        if people.is_empty() {
            return Ok(());
        }
        for a in self.records.acts_named(PARTICIPANT_RENAMED)? {
            if detail(&a)
                .get("participant")
                .and_then(Value::as_str)
                .is_some_and(|p| people.contains(p))
            {
                self.acts.entry(a.id.clone()).or_insert(a);
            }
        }
        Ok(())
    }
    fn admissions(&mut self) -> Result<(), RecordError> {
        let mut named = BTreeSet::new();
        for e in self.rows.values() {
            if e.def_name.as_deref() == Some(TURN_KIND) {
                if let Some(parts) = body(e).get("parts").and_then(Value::as_array) {
                    for p in parts {
                        if let Some(r) = p.get("ref").and_then(Value::as_str) {
                            named.insert(r.to_owned());
                        }
                    }
                }
            }
            if let Some(x) = &e.link_to {
                named.insert(x.clone());
            }
        }
        let wanted: BTreeSet<String> = named
            .difference(&self.rows.keys().cloned().collect())
            .cloned()
            .collect();
        let got = self.records.entries(&wanted)?;
        let adms: Vec<Entry> = got
            .into_values()
            .filter(|e| e.family == ADMISSION)
            .collect();
        let aids = adms.iter().map(|e| e.id.clone()).collect();
        let purged: BTreeSet<String> = self
            .records
            .links(Some(&[PURGED]), Some(&aids), None)?
            .into_iter()
            .filter_map(|e| e.link_to)
            .collect();
        for a in adms {
            self.add([a.clone()]);
            let b = body(&a);
            let digest = b
                .get("locator")
                .and_then(Value::as_str)
                .and_then(|s| s.strip_prefix("sha256:"))
                .filter(|s| {
                    s.len() == 64
                        && s.bytes().all(|c| {
                            c.is_ascii_hexdigit()
                                && (!c.is_ascii_alphabetic() || c.is_ascii_lowercase())
                        })
                });
            if b.get("content").and_then(Value::as_str) == Some("held") {
                if let Some(d) = digest {
                    if purged.contains(&a.id) {
                        self.purged.push(a.id.clone());
                    } else {
                        self.blobs.entry(d.to_owned()).or_insert(a.id.clone());
                    }
                }
            }
        }
        self.refs.extend(named);
        Ok(())
    }
    fn act_refs(&mut self) {
        for a in self.acts.values() {
            for x in [&a.caused_by, &a.turn, &a.conversation]
                .into_iter()
                .flatten()
            {
                self.refs.insert(x.clone());
            }
            self.refs
                .extend(about(a).iter().filter_map(Value::as_str).map(str::to_owned));
            let d = detail(a);
            for k in ["reply", "version", "replaces", "form", "post"] {
                if let Some(x) = d.get(k).and_then(Value::as_str) {
                    self.refs.insert(x.to_owned());
                }
            }
        }
    }
}

fn root(cl: &mut Closure<'_>, id: &str, kind: &str, flag: &str) -> ExportResult<Entry> {
    let got = cl.records.entries([id])?;
    let Some(e) = got.get(id).cloned() else {
        return Err(format!("{id} is not in this Brain").into());
    };
    if !is_node(&e) || e.def_name.as_deref() != Some(kind) {
        return Err(format!(
            "{id} is '{}', not a {kind}; {flag} names a {kind}",
            e.def_name.as_deref().unwrap_or(&e.family)
        )
        .into());
    }
    let from = [id.to_owned()].into_iter().collect();
    if !cl
        .records
        .links(Some(&[cl.sup.as_str()]), None, Some(&from))?
        .is_empty()
    {
        return Err(format!(
            "{id} is a later version of a {kind}, not one of its own; name the {kind} it revises"
        )
        .into());
    }
    Ok(e)
}

fn conversation_closure<'a>(mut cl: Closure<'a>, id: &str) -> ExportResult<Closure<'a>> {
    let e = root(&mut cl, id, CONVERSATION_KIND, "--conversation")?;
    cl.add([e]);
    let ids = [id.to_owned()].into_iter().collect();
    cl.inbound(IN_CONVERSATION, &ids, &[TURN_KIND])?;
    cl.inbound(TOPIC_OF, &ids, &[TOPIC])?;
    cl.inbound(PARTICIPATES_IN, &ids, &[PARTICIPANT])?;
    cl.lines()?;
    cl.turn_shape()?;
    cl.outbound(Some(THREAD_RELATIONS), None)?;
    let turns = cl
        .nodes(Some(TURN_KIND))
        .into_iter()
        .map(|n| n.id)
        .collect();
    cl.meaning_acts(ids, turns, true)?;
    cl.participants()?;
    cl.participant_acts()?;
    cl.admissions()?;
    cl.lines()?;
    cl.act_refs();
    Ok(cl)
}

fn turn_closure<'a>(mut cl: Closure<'a>, id: &str) -> ExportResult<Closure<'a>> {
    let e = root(&mut cl, id, TURN_KIND, "--turn")?;
    cl.add([e]);
    cl.lines()?;
    cl.turn_shape()?;
    let turns: BTreeSet<String> = cl
        .nodes(Some(TURN_KIND))
        .into_iter()
        .map(|n| n.id)
        .collect();
    let homes = cl.records.links(
        Some(&[IN_CONVERSATION]),
        None,
        Some(&[id.to_owned()].into_iter().collect()),
    )?;
    let convs = cl
        .records
        .entries(homes.iter().filter_map(|h| h.link_to.as_ref()))?;
    for h in homes {
        if h.link_to.as_ref().is_some_and(|x| convs.contains_key(x)) {
            let home = h.link_to.as_ref().unwrap().clone();
            cl.add([h, convs[&home].clone()]);
        }
    }
    let filings = cl.records.links(Some(&[ABOUT_TOPIC]), None, Some(&turns))?;
    let topics: BTreeMap<String, Entry> = cl
        .records
        .entries(filings.iter().filter_map(|f| f.link_to.as_ref()))?
        .into_iter()
        .filter(|(_, e)| e.def_name.as_deref() == Some(TOPIC))
        .collect();
    cl.add(topics.values().cloned());
    let topic_ids = topics.keys().cloned().collect();
    let conv_ids = convs.keys().cloned().collect::<BTreeSet<_>>();
    for t in cl
        .records
        .links(Some(&[TOPIC_OF]), None, Some(&topic_ids))?
    {
        if t.link_to.as_ref().is_some_and(|x| conv_ids.contains(x)) {
            cl.add([t]);
        }
    }
    cl.lines()?;
    let from = cl
        .nodes(None)
        .into_iter()
        .filter(|n| {
            [TURN_KIND, ANCHOR, REACTION, TOPIC].contains(&n.def_name.as_deref().unwrap_or(""))
        })
        .map(|n| n.id)
        .collect();
    cl.outbound(Some(THREAD_RELATIONS), Some(from))?;
    cl.meaning_acts(conv_ids, turns, false)?;
    cl.participants()?;
    cl.participant_acts()?;
    cl.admissions()?;
    cl.lines()?;
    cl.act_refs();
    Ok(cl)
}

fn entry_record(e: &Entry) -> Value {
    let definition = e
        .def_name
        .as_ref()
        .map(|name| json!({"name":name,"version":e.def_version}));
    let link=e.link_relation.as_ref().map(|relation|json!({"from":e.link_from,"to":e.link_to,"relation":relation,"relation_version":e.link_relation_version}));
    json!({"id":e.id,"family":e.family,"definition":definition,"body":parsed(&e.body,Value::Null),"attributed_to":e.attributed_to,"written_by":e.written_by,"recorded_at":e.recorded_at,"origin":e.origin,"link":link,"origin_seq":e.seq,"origin_hash":e.hash})
}
fn act_record(a: &Act) -> Value {
    json!({"id":a.id,"at":a.at,"actor":a.actor,"act":a.act,"conversation":a.conversation,"turn":a.turn,"execution":a.execution,"runtime":a.runtime,"because":a.because,"caused_by":a.caused_by,"about":parsed(&a.about,json!([])),"detail":parsed(&a.detail,json!({})),"origin_seq":a.seq,"origin_hash":a.hash})
}
fn sha(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn label(e: &Entry) -> Option<String> {
    let b = body(e);
    for k in ["name", "alias", "title"] {
        if let Some(x) = b
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|x| !x.is_empty())
        {
            return Some(x.chars().take(120).collect());
        }
    }
    if let Some(parts) = b.get("parts").and_then(Value::as_array) {
        for p in parts {
            if let Some(x) = p
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|x| !x.is_empty())
            {
                return Some(x.chars().take(120).collect());
            }
        }
    }
    for k in ["text", "behaviour", "what", "reason"] {
        if let Some(x) = b
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|x| !x.is_empty())
        {
            return Some(x.chars().take(120).collect());
        }
    }
    None
}

impl Closure<'_> {
    fn definitions_json(&mut self) -> ExportResult<Vec<Value>> {
        let named: BTreeSet<(String, i64)> = self
            .rows
            .values()
            .filter_map(|e| Some((e.def_name.clone()?, e.def_version?)))
            .collect();
        let mut out = Vec::new();
        for (name, version) in named {
            let rows = self.records.definitions(&name)?;
            let found = rows.into_iter().find(|e| e.def_version == Some(version));
            if found.is_none() && name == ADMISSION {
                out.push(json!({"name":name,"version":version,"body":null,"body_sha256":null,"fixed":true}));
                continue;
            }
            let Some(row) = found else {
                out.push(json!({"name":name,"version":version,"body":null,"body_sha256":null,"missing":"the exporting Brain holds no such definition"}));
                continue;
            };
            let b = parsed(&row.body, Value::Null);
            let canonical = compact(&b)?;
            let family = if b.get("kind").is_some() {
                "kind"
            } else {
                "relation"
            };
            out.push(json!({"name":name,"version":version,"body":b,"body_sha256":sha(&canonical),"family":family}));
        }
        Ok(out)
    }
    fn evidence_json(&mut self) -> ExportResult<Vec<Value>> {
        let ids: BTreeSet<String> = self
            .rows
            .values()
            .filter(|e| is_node(e))
            .map(|e| e.id.clone())
            .collect();
        let standing = self
            .records
            .links(Some(&[self.establishes.as_str()]), Some(&ids), None)?;
        let mut placed =
            self.records
                .links(Some(&[SCOPED_TO, CARRIES_INTAKE]), None, Some(&ids))?;
        let linked: BTreeSet<String> = standing
            .iter()
            .chain(&placed)
            .map(|e| e.id.clone())
            .collect();
        let ended_links = self
            .records
            .links(Some(&[self.sup.as_str()]), Some(&linked), None)?;
        let mut ended: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for e in ended_links {
            if let (Some(to), Some(from)) = (e.link_to, e.link_from) {
                ended.entry(to).or_default().push(from)
            }
        }
        let supers = self
            .records
            .links(Some(&[self.sup.as_str()]), Some(&ids), None)?;
        let mut superseded: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for e in supers {
            if let (Some(to), Some(from)) = (e.link_to, e.link_from) {
                superseded.entry(to).or_default().push(from)
            }
        }
        let mut out: BTreeMap<String, Value> = BTreeMap::new();
        for e in standing {
            let Some(to) = e.link_to.as_deref() else {
                continue;
            };
            if !self.rows.contains_key(to) {
                continue;
            }
            evidence_one(&mut out, &self.rows, &superseded, to);
            out.get_mut(to).unwrap()["established"].as_array_mut().unwrap().push(json!({"link":e.id,"by":e.attributed_to,"at":e.recorded_at,"reason":body(&e).get("reason").cloned().unwrap_or(Value::Null),"ended_by":ended.get(&e.id).cloned().unwrap_or_default()}));
        }
        for e in placed.drain(..) {
            let Some(from) = e.link_from.as_deref() else {
                continue;
            };
            if !self.rows.contains_key(from) {
                continue;
            }
            evidence_one(&mut out, &self.rows, &superseded, from);
            let key = if e.link_relation.as_deref() == Some(SCOPED_TO) {
                "placements"
            } else {
                "intake"
            };
            out.get_mut(from).unwrap()[key].as_array_mut().unwrap().push(json!({"link":e.id,"to":e.link_to,"by":e.attributed_to,"at":e.recorded_at,"ended_by":ended.get(&e.id).cloned().unwrap_or_default()}));
        }
        for id in &ids {
            if superseded.contains_key(id) {
                evidence_one(&mut out, &self.rows, &superseded, id);
            }
        }
        Ok(out.into_values().collect())
    }
    fn stubs_json(&mut self, fork: &str) -> ExportResult<Vec<Value>> {
        let wanted: BTreeSet<String> = self
            .refs
            .iter()
            .filter(|x| !x.is_empty() && !self.rows.contains_key(*x) && !self.acts.contains_key(*x))
            .cloned()
            .collect();
        let entries = self.records.entries(&wanted)?;
        let rest: BTreeSet<String> = wanted
            .difference(&entries.keys().cloned().collect())
            .cloned()
            .collect();
        let acts = self
            .records
            .acts_json(ACT_IDS, &rest)?
            .into_iter()
            .map(|a| (a.id.clone(), a))
            .collect::<BTreeMap<_, _>>();
        let mut out = Vec::new();
        for id in wanted {
            if let Some(e) = entries.get(&id) {
                out.push(json!({"id":id,"kind":e.def_name.as_deref().unwrap_or(&e.family),"label":label(e),"origin":fork}));
            } else if let Some(a) = acts.get(&id) {
                out.push(json!({"id":id,"kind":"act","act":a.act,"label":a.because,"origin":fork}));
            } else if id.contains('-') && id.len() <= 40 && !id.contains(' ') {
                out.push(json!({"id":id,"kind":null,"label":null,"origin":fork,"note":"not in the exporting Brain either"}));
            }
        }
        Ok(out)
    }
}

fn evidence_one(
    out: &mut BTreeMap<String, Value>,
    rows: &BTreeMap<String, Entry>,
    superseded: &BTreeMap<String, Vec<String>>,
    eid: &str,
) {
    out.entry(eid.to_owned()).or_insert_with(||json!({"entry":eid,"kind":rows[eid].def_name,"established":[],"placements":[],"intake":[],"superseded_by":superseded.get(eid).cloned().unwrap_or_default()}));
}

struct PythonCompact;
impl serde_json::ser::Formatter for PythonCompact {
    fn begin_array_value<W: ?Sized + std::io::Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_key<W: ?Sized + std::io::Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> std::io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_value<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        w.write_all(b": ")
    }
}
fn compact(value: &Value) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, PythonCompact);
    serde::Serialize::serialize(value, &mut ser).map_err(|e| e.to_string())?;
    Ok(out)
}
fn pretty(value: &Value) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
    serde::Serialize::serialize(value, &mut ser).map_err(|e| e.to_string())?;
    Ok(out)
}
fn jsonl(rows: &[Value]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for r in rows {
        out.extend(compact(r)?);
        out.push(b'\n');
    }
    Ok(out)
}

fn ledger(scope: &mut dyn ReadScope) -> ExportResult<Vec<Value>> {
    let mut out = Vec::new();
    scope.query(LEDGER,&[],&mut|r|{out.push(json!({"seq":integer(r,0)?,"id":text(r,1)?,"from_version":integer(r,2)?,"to_version":integer(r,3)?,"checksum":text(r,4)?}));Ok(Flow::Continue)})?;
    Ok(out)
}
fn head(scope: &mut dyn ReadScope, sql: &'static str) -> ExportResult<Value> {
    let mut out = Value::Null;
    scope.query(sql, &[], &mut |r| {
        out = json!({"count":integer(r,0)?,"max_seq":integer(r,1)?,"head":opt_text(r,2)?});
        Ok(Flow::Stop)
    })?;
    Ok(out)
}
fn iso_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |x| x.as_secs()) as i64;
    let (days, rest) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}+00:00",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}
fn exporter() -> Value {
    // `build.rs` reads this checkout's exact HEAD once at build time.  An installed BUILD.json
    // carries the same commit; do not add a second runtime file door beside `front::deployed`.
    match option_env!("MENTIS_BUILD_COMMIT") {
        Some(commit) => json!({"commit":commit,"dirty":false}),
        None => json!({"commit":null,"dirty":null}),
    }
}

fn erasures(
    scope: &mut dyn ReadScope,
    entries: &BTreeSet<String>,
    acts: &BTreeSet<String>,
) -> ExportResult<Vec<Value>> {
    let ep = strings(entries);
    let ap = strings(acts);
    let mut out: BTreeMap<(String, String), Value> = BTreeMap::new();
    scope.query(ERASURES,&[Param::Text(&ep),Param::Text(&ap)],&mut|r|{let tbl=text(r,0)?;let id=text(r,1)?;out.insert((tbl.clone(),id.clone()),json!({"tbl":tbl,"row_id":id,"deletion":text(r,2)?,"row_hash":text(r,3)?,"residual":text(r,4)?}));Ok(Flow::Continue)})?;
    let mut db = Db { scope };
    for a in db.acts_named("erasure-attested")? {
        if let Some(xs) = detail(&a).get("erasures").and_then(Value::as_array) {
            for e in xs {
                let Some(tbl) = e.get("tbl").and_then(Value::as_str) else {
                    continue;
                };
                let Some(id) = e.get("row_id").and_then(Value::as_str) else {
                    continue;
                };
                if (tbl == "entry" && entries.contains(id))
                    || (tbl == "operational" && acts.contains(id))
                {
                    out.entry((tbl.to_owned(), id.to_owned()))
                        .or_insert_with(|| e.clone());
                }
            }
        }
    }
    Ok(out.into_values().collect())
}

struct Built {
    members: Vec<(String, Vec<u8>)>,
    filename: String,
}
fn material(context: &Context, id: &str, kind: &str) -> ExportResult<Built> {
    let mut scope = context.record.read_scope(ReadClass::Foreground)?;
    let initial = Db {
        scope: scope.as_mut(),
    }
    .entries([id])?;
    if initial.is_empty() {
        return Err(format!("NOT_FOUND:no such {kind}: {id}").into());
    }
    if (kind == "conversation"
        && Db {
            scope: scope.as_mut(),
        }
        .deleted(id)?)
        || initial[id].body.starts_with("{\"erased\":\"")
    {
        return Err(format!("{id} was permanently deleted; there is nothing to export").into());
    }
    let ledger = ledger(scope.as_mut())?;
    if ledger.is_empty() {
        return Err("this Brain predates the schema ledger, so a receiving Brain could not check that the two share a schema".into());
    }
    let corpus = context.record.corpus_id().to_owned();
    let forks = Db {
        scope: scope.as_mut(),
    }
    .acts_named("brain-forked")?;
    let fork = forks
        .iter()
        .rev()
        .find_map(|a| {
            detail(a)
                .get("fork_id")
                .and_then(Value::as_str)
                .filter(|x| !x.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| corpus.clone());
    let cl = Closure::new(Db {
        scope: scope.as_mut(),
    })?;
    let mut cl = if kind == "conversation" {
        conversation_closure(cl, id)?
    } else {
        turn_closure(cl, id)?
    };
    let mut raw_entries: Vec<Entry> = cl.rows.values().cloned().collect();
    raw_entries.sort_by_key(|e| e.seq);
    let mut raw_acts: Vec<Act> = cl.acts.values().cloned().collect();
    raw_acts.sort_by_key(|a| a.seq);
    let entries: Vec<Value> = raw_entries.iter().map(entry_record).collect();
    let acts: Vec<Value> = raw_acts.iter().map(act_record).collect();
    let definitions = cl.definitions_json()?;
    let evidence = cl.evidence_json()?;
    let stubs = cl.stubs_json(&fork)?;
    let entry_ids = raw_entries.iter().map(|e| e.id.clone()).collect();
    let act_ids = raw_acts.iter().map(|a| a.id.clone()).collect();
    let erasures = erasures(cl.records.scope, &entry_ids, &act_ids)?;
    let heads = json!({"entry":head(cl.records.scope,ENTRY_HEAD)?,"operational":head(cl.records.scope,OP_HEAD)?,"delivery":head(cl.records.scope,DELIVERY_HEAD)?});
    let carried_blobs = cl.blobs.clone();
    let mut purged = cl.purged.clone();
    purged.sort();
    drop(cl);
    drop(scope);
    let mut blobs = BTreeMap::new();
    let mut missing = Vec::new();
    for (digest, admission) in &carried_blobs {
        let path = context
            .brain
            .join("artifacts")
            .join("sha256")
            .join(&digest[..2])
            .join(digest);
        match fs::read(&path) {
            Ok(data) if sha(&data) == *digest => {
                blobs.insert(digest.clone(), data);
            }
            Ok(_) => missing.push(json!({"digest":digest,"admission":admission,"state":"corrupt"})),
            Err(_) => {
                missing.push(json!({"digest":digest,"admission":admission,"state":"missing"}))
            }
        }
    }
    let mut files = vec![
        ("entries.jsonl".into(), jsonl(&entries)?),
        ("acts.jsonl".into(), jsonl(&acts)?),
        (
            "definitions.json".into(),
            pretty(&Value::Array(definitions.clone()))?,
        ),
        (
            "evidence.json".into(),
            pretty(&Value::Array(evidence.clone()))?,
        ),
        ("stubs.json".into(), pretty(&Value::Array(stubs.clone()))?),
    ];
    for (d, b) in blobs {
        files.push((format!("blobs/sha256/{}/{d}", &d[..2]), b));
    }
    let hashes: Map<String, Value> = files
        .iter()
        .map(|(n, b)| (n.clone(), Value::String(sha(b))))
        .collect();
    let manifest = json!({"origin":{"corpus_id":corpus,"marker_corpus_id":corpus,"fork_id":fork},"ledger":ledger,"exporter":exporter(),"exported_at":iso_now(),"by":null,"marks":[{"id":id,"kind":kind}],"origin_heads":heads,"blobs_missing":missing,"blobs_purged":purged,"erasures":erasures,"format":"mentis-export","version":1,"counts":{"entries":entries.len(),"acts":acts.len(),"definitions":definitions.len(),"evidence":evidence.len(),"stubs":stubs.len(),"blobs":files.len()-5},"members":hashes});
    let mut members = vec![("MANIFEST.json".into(), pretty(&manifest)?)];
    members.extend(files);
    let filename = if kind == "conversation" {
        let name = raw_entries
            .iter()
            .filter(|e| is_node(e) && e.def_name.as_deref() == Some(CONVERSATION_KIND))
            .max_by_key(|e| e.seq)
            .and_then(|e| {
                body(e)
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        let safe = name
            .unwrap_or_default()
            .chars()
            .filter(|c| mentis_record::pyunicode::isalnum(*c) || ['-', '_'].contains(c))
            .collect::<String>();
        if safe.trim().is_empty() {
            format!("conversation-{id}.zip")
        } else {
            format!("{}-{id}.zip", safe.trim())
        }
    } else {
        format!("turn-{id}.zip")
    };
    Ok(Built { members, filename })
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ ((0u32.wrapping_sub(crc & 1)) & 0xedb88320);
        }
    }
    !crc
}
fn le16(out: &mut Vec<u8>, n: u16) {
    out.extend(n.to_le_bytes())
}
fn le32(out: &mut Vec<u8>, n: u32) {
    out.extend(n.to_le_bytes())
}
fn le64(out: &mut Vec<u8>, n: u64) {
    out.extend(n.to_le_bytes())
}
fn dos_now() -> (u16, u16) {
    let now = jiff::Zoned::now();
    (
        (now.hour() as u16) << 11 | (now.minute() as u16) << 5 | (now.second() as u16 / 2),
        (((i32::from(now.year()) - 1980).clamp(0, 127) as u16) << 9)
            | ((now.month() as u16) << 5)
            | now.day() as u16,
    )
}
fn zip_bytes(members: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let (time, date) = dos_now();
    zip_bytes_at(members, time, date)
}
fn zip_bytes_at(members: &[(String, Vec<u8>)], time: u16, date: u16) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in members {
        let name = name.as_bytes();
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(data).map_err(|e| e.to_string())?;
        let compressed = encoder.finish().map_err(|e| e.to_string())?;
        let crc = crc32(data);
        let offset = out.len() as u64;
        let cs = compressed.len() as u64;
        let us = data.len() as u64;
        let nl =
            u16::try_from(name.len()).map_err(|_| "export member name exceeds ZIP32".to_owned())?;
        let file64 = us > 0x7fff_ffff || cs > 0x7fff_ffff;
        let mut local_extra = Vec::new();
        if file64 {
            le16(&mut local_extra, 1);
            le16(&mut local_extra, 16);
            le64(&mut local_extra, us);
            le64(&mut local_extra, cs);
        }
        le32(&mut out, 0x04034b50);
        le16(&mut out, if file64 { 45 } else { 20 });
        le16(&mut out, 0);
        le16(&mut out, 8);
        le16(&mut out, time);
        le16(&mut out, date);
        le32(&mut out, crc);
        le32(&mut out, if file64 { u32::MAX } else { cs as u32 });
        le32(&mut out, if file64 { u32::MAX } else { us as u32 });
        le16(&mut out, nl);
        le16(&mut out, local_extra.len() as u16);
        out.extend(name);
        out.extend(local_extra);
        out.extend(compressed);
        let offset64 = offset > 0x7fff_ffff;
        let mut central_extra = Vec::new();
        if file64 || offset64 {
            let mut values = Vec::new();
            if file64 {
                le64(&mut values, us);
                le64(&mut values, cs);
            }
            if offset64 {
                le64(&mut values, offset);
            }
            le16(&mut central_extra, 1);
            le16(&mut central_extra, values.len() as u16);
            central_extra.extend(values);
        }
        let version = if central_extra.is_empty() { 20 } else { 45 };
        le32(&mut central, 0x02014b50);
        le16(
            &mut central,
            (if cfg!(windows) { 0 } else { 3 }) << 8 | version,
        );
        le16(&mut central, version);
        le16(&mut central, 0);
        le16(&mut central, 8);
        le16(&mut central, time);
        le16(&mut central, date);
        le32(&mut central, crc);
        le32(&mut central, if file64 { u32::MAX } else { cs as u32 });
        le32(&mut central, if file64 { u32::MAX } else { us as u32 });
        le16(&mut central, nl);
        le16(&mut central, central_extra.len() as u16);
        le16(&mut central, 0);
        le16(&mut central, 0);
        le16(&mut central, 0);
        le32(&mut central, 0x01800000);
        le32(
            &mut central,
            if offset64 { u32::MAX } else { offset as u32 },
        );
        central.extend(name);
        central.extend(central_extra);
    }
    let start = out.len() as u64;
    let size = central.len() as u64;
    out.extend(central);
    let count = members.len() as u64;
    if count > 0xffff || start > 0x7fff_ffff || size > 0x7fff_ffff {
        let end64 = out.len() as u64;
        le32(&mut out, 0x06064b50);
        le64(&mut out, 44);
        le16(&mut out, 45);
        le16(&mut out, 45);
        le32(&mut out, 0);
        le32(&mut out, 0);
        le64(&mut out, count);
        le64(&mut out, count);
        le64(&mut out, size);
        le64(&mut out, start);
        le32(&mut out, 0x07064b50);
        le32(&mut out, 0);
        le64(&mut out, end64);
        le32(&mut out, 1);
    }
    le32(&mut out, 0x06054b50);
    le16(&mut out, 0);
    le16(&mut out, 0);
    le16(&mut out, count.min(0xffff) as u16);
    le16(&mut out, count.min(0xffff) as u16);
    le32(&mut out, size.min(u64::from(u32::MAX)) as u32);
    le32(&mut out, start.min(u64::from(u32::MAX)) as u32);
    le16(&mut out, 0);
    Ok(out)
}
fn temporary_archive(bytes: &[u8]) -> Result<PathBuf, String> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|e| e.to_string())?;
    let dir = std::env::temp_dir().join(format!(
        "mentis-export-{}",
        random
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    ));
    fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("export.zip");
    if let Err(e) = fs::write(&path, bytes) {
        let _ = fs::remove_dir(&dir);
        return Err(e.to_string());
    }
    Ok(path)
}
fn unquote(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = |x: u8| match x {
                b'0'..=b'9' => Some(x - b'0'),
                b'a'..=b'f' => Some(x - b'a' + 10),
                b'A'..=b'F' => Some(x - b'A' + 10),
                _ => None,
            };
            if let (Some(a), Some(c)) = (h(b[i + 1]), h(b[i + 2])) {
                out.push(a * 16 + c);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
fn answer(context: &Context, ask: &Ask, kind: &str) -> Reply {
    let prefix = if kind == "conversation" {
        "/api/conversations/"
    } else {
        "/api/turns/"
    };
    let Some(raw) = ask
        .path
        .strip_prefix(prefix)
        .and_then(|x| x.strip_suffix("/export"))
    else {
        return Reply::NotOwned;
    };
    let id = unquote(raw);
    let built = pressure::patiently_while(
        pressure::patience(),
        || material(context, &id, kind),
        |got| matches!(got, Err(error) if error.under_pressure()),
    );
    let built = match built {
        Ok(built) => built,
        Err(error) if error.under_pressure() => return Reply::Busy,
        Err(error) => return error_answer(error.message()),
    };
    match zip_bytes(&built.members).and_then(|bytes| {
        let length = bytes.len() as u64;
        let path = temporary_archive(&bytes)?;
        Ok((path, built.filename, length))
    }) {
        Ok((path, filename, length)) => Reply::Download {
            path,
            filename,
            length,
        },
        Err(e) => json_answer(500, &e, "OSError"),
    }
}
fn error_answer(error: String) -> Reply {
    if let Some(error) = error.strip_prefix("NOT_FOUND:") {
        json_answer(404, error, "NotFoundError")
    } else if error.contains("is not in this Brain") || error.contains("not in this Brain") {
        json_answer(404, &error, "NotFoundError")
    } else if error.contains("was permanently deleted")
        || error.contains("predates the schema ledger")
        || error.contains("not a conversation")
        || error.contains("not a contribution")
        || error.contains("is a later version")
    {
        json_answer(400, &error, "ExchangeRefused")
    } else {
        json_answer(500, &error, "OSError")
    }
}
fn json_answer(status: u16, error: &str, kind: &str) -> Reply {
    Reply::Answer {
        status,
        content_type: "application/json",
        body: dict([("error", Py::str(error)), ("kind", Py::str(kind))])
            .dumps()
            .into_bytes(),
    }
}
fn answer_conversation(c: &Context, a: &Ask) -> Reply {
    answer(c, a, "conversation")
}
fn answer_turn(c: &Context, a: &Ask) -> Reply {
    answer(c, a, "turn")
}

#[cfg(test)]
mod archive_tests {
    use super::*;

    #[test]
    fn refusals_are_python_json_bytes_including_ascii_escaping() {
        assert_eq!(
            json_answer(404, "no such turn: café", "NotFoundError"),
            Reply::Answer {
                status: 404,
                content_type: "application/json",
                body: br#"{"error": "no such turn: caf\u00e9", "kind": "NotFoundError"}"#.to_vec(),
            }
        );
    }

    #[test]
    fn only_record_pressure_is_retried_and_answered_busy() {
        for error in [
            RecordError::Busy {
                class: "foreground",
            },
            RecordError::ScopeExpired,
            RecordError::Sqlite {
                detail: "database is locked".into(),
            },
        ] {
            assert!(ExportError::Record(error).under_pressure());
        }
        assert!(
            !ExportError::Record(RecordError::Sqlite {
                detail: "disk I/O error".into(),
            })
            .under_pressure()
        );
        assert!(!ExportError::Message("semantic refusal".into()).under_pressure());
    }

    #[test]
    fn the_zip_is_byte_for_byte_python_zipfile_at_the_same_clock_tick() {
        let Some(python) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("mentis-zip-oracle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let members = vec![
            (
                "MANIFEST.json".to_owned(),
                b"{\n \"format\": \"mentis-export\"\n}".to_vec(),
            ),
            (
                "entries.jsonl".to_owned(),
                "{\"body\": \"caf\u{e9}\"}\n".as_bytes().to_vec(),
            ),
            ("acts.jsonl".to_owned(), vec![b'x'; 32 * 1024]),
        ];
        for (name, body) in &members {
            fs::write(dir.join(name), body).unwrap();
        }
        let script = "import pathlib,sys,zipfile\nzipfile.time.localtime=lambda *a:(2026,12,3,4,5,6,0,0,0)\nd=pathlib.Path(sys.argv[1])\nwith zipfile.ZipFile(d/'python.zip','w',zipfile.ZIP_DEFLATED) as z:\n for n in ('MANIFEST.json','entries.jsonl','acts.jsonl'): z.writestr(n,(d/n).read_bytes())\n";
        let done = std::process::Command::new(python)
            .args(["-c", script])
            .arg(&dir)
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
        let time = (4u16 << 11) | (5u16 << 5) | 3;
        let date = (46u16 << 9) | (12u16 << 5) | 3;
        assert_eq!(
            zip_bytes_at(&members, time, date).unwrap(),
            fs::read(dir.join("python.zip")).unwrap()
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
