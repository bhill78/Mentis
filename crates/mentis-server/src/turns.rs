//! The Turn-writing core of the agent door (M3): `Conversations.say` (the contribution entry, its
//! `in-conversation` link, a `replies-to` link), `assign_topic`'s filing, `expect` and
//! `record_act`, the Conversation's version check, and `render_check.of_turn` of the written Turn,
//! all in one writer job, inside the op key's transaction (`opkeys::keyed`), as Python's keyed
//! transaction holds `_operate`'s whole answer. On it, the posting ops, each behind its own
//! `MENTIS_RUST_WRITES` family ([`family`]).
//!
//! **Authority is read from the record inside the job**, never from the mirror: what follow-up
//! permission the owner gave (`pursuit_permitted`) is walked up the request's own line by
//! `caused_by` at the writer's position. Every read is a point read by an indexed column
//! ([`STATEMENTS`], planned by `tests/door_query_plans.rs`); the presented-version, standing and
//! `heads` reads are `mentis-rules`' and `mentis-ops`'.
//!
//! **Forwarded before anything is written** (the job rolls back, so nothing of it stays): a
//! Conversation in Trash or deleted (the writer's guard refuses the row; Python words the 409), a
//! later version of a Conversation (`version_refusal`'s words), a Kind whose `fields` don't hold a
//! Turn's body, a Topic of the
//! request's Turn that isn't of this Conversation, a value Python would spell with `str()`, and
//! anything the render engine can't check that Python would word.

use mentis_ops::render_report;
use mentis_ops::window::Window;
use mentis_record::pyjson::{self, Py};
use mentis_record::write::opkeys::{self, Call, Keyed};
use mentis_record::write::{ActRecord, EntryRecord, Txn, WriteError};
use mentis_record::{Flow, Param};

use crate::artifacts::{
    Act, Grant, InTxn, R, Rec, Stop, fwd, is_finding, repr, spelled_arg, standings, text_arg, text_col,
    under_refused,
};
use crate::leases::{Answer, Forward, is_py_space, plain_refusal, structured};

/// The ops this module answers.
pub const MOVED: [&str; 34] = [
    "record_discovered_work",
    "respond",
    "request_decision",
    "withdraw_decision",
    "contribute",
    "record_material",
    "challenge",
    "withdraw_challenge",
    "record_request",
    "take_up",
    "request_input",
    "record_outcome",
    "propose_suitability",
    "propose_material",
    "request_adoption",
    "propose_revision",
    "open_conversation",
    "open_topic",
    "record_verdict",
    "summon_participant",
    "attach_follow_up",
    "change_workflow",
    "transfer_coordination",
    "coordinate_work",
    "anchor",
    "react",
    "deep_dive",
    "arm_detached",
    "submit_job",
    "await_work",
    "delegate",
    "resume_intake",
    "answer",
    "timer",
];

/// The writes of a Magnet's one exchange (`scope.EXCHANGE_WRITES`) this module answers for a
/// Magnet-scoped grant too, each confined first in its own job (`magnet_scope::decide`).
/// `return_artifact` is another module's (`artifacts::MAGNET_SERVED`).
pub const MAGNET_SERVED: [&str; 7] = [
    "answer",
    "respond",
    "request_decision",
    "request_input",
    "anchor",
    "react",
    "record_discovered_work",
];

/// The ops this module answers for a hand-started session (`manual-session`) too, with the
/// session's annotations on every act (`_session_annotations`).
/// The carried ops among them act under the request the session names in `under`
/// (`session_work::carried_grant`).
pub const SESSION_SERVED: [&str; 31] = [
    "respond",
    "request_decision",
    "request_input",
    "answer",
    "timer",
    "await_work",
    "record_verdict",
    "propose_revision",
    "record_discovered_work",
    "withdraw_decision",
    "contribute",
    "record_material",
    "challenge",
    "withdraw_challenge",
    "record_request",
    "take_up",
    "record_outcome",
    "propose_suitability",
    "propose_material",
    "request_adoption",
    "open_conversation",
    "open_topic",
    "summon_participant",
    "attach_follow_up",
    "change_workflow",
    "anchor",
    "react",
    "deep_dive",
    "delegate",
    "resume_intake",
    "submit_job",
];

/// The ops whose admission the owner's later word can change (`ORGANISES`): the door doesn't
/// refuse them from the mirror's operations; the job reads the authority in force and forwards
/// what it doesn't admit, so Python words the refusal.
pub fn admits_in_job(op: &str) -> bool {
    matches!(op, "respond" | "open_conversation" | "open_topic" | "summon_participant" | "propose_material" | "attach_follow_up" | "change_workflow" | "deep_dive" | "resume_intake" | "delegate" | "workspace_objects" | "initiate_release")
}

/// The `MENTIS_RUST_WRITES` family each op is opted into by.
pub fn family(op: &str) -> Option<&'static str> {
    match op {
        "record_discovered_work" => Some("discovered_work"),
        "respond" => Some("respond"),
        "request_decision" | "withdraw_decision" => Some("decisions"),
        "contribute" => Some("contribute"),
        "record_material"
        | "challenge"
        | "withdraw_challenge"
        | "propose_suitability"
        | "propose_material"
        | "request_adoption"
        | "propose_revision" => Some("ladder_writes"),
        "open_conversation" | "open_topic" => Some("conversation_writes"),
        "record_verdict" => Some("review_evidence"),
        "summon_participant" => Some("summon_participant"),
        "attach_follow_up" => Some("follow_ups"),
        "arm_detached" | "submit_job" => Some("detached"),
        "await_work" => Some("waits"),
        "delegate" => Some("delegation"),
        "resume_intake" => Some("resume_intake"),
        // Organising writes about a request: the Workflow governing it, and who coordinates it.
        "change_workflow" | "transfer_coordination" | "coordinate_work" => {
            Some("workflow_writes")
        }
        "anchor" | "react" | "deep_dive" => Some("conversation_interactions"),
        "record_request" => Some("record_request"),
        "take_up" => Some("take_up"),
        "request_input" => Some("request_input"),
        "record_outcome" => Some("record_outcome"),
        "answer" | "timer" => Some("fills"),
        _ => None,
    }
}

pub(crate) const CONTRIBUTION: &str = "contribution";
pub(crate) const CONVERSATION: &str = "conversation";
pub(crate) const IN_CONVERSATION: &str = "in-conversation";
const REPLIES_TO: &str = "replies-to";
const ABOUT_TOPIC: &str = "about-topic";
const TOPIC_OF: &str = "topic-of";
/// The relation carrying the superseding role in every Brain this reads (`guard.rs` holds it too).
pub(crate) const SUPERSEDES: &str = "supersedes";
pub(crate) const EXPECTATION: &str = "expectation-recorded";
const DISCOVERED: &str = "work-discovered";
const FOLLOW_UP_ATTACHED: &str = "follow-up-attached";
const DECISION_FORM_ATTACHED: &str = "decision-form-attached";

const MAY_PURSUE_NOTE: &str = "kept and unassigned. The owner's follow-up permission covers it: it \
     can be picked up with delegate(expectation=...) without asking; nothing starts unless it is";
const KEPT_NOTE: &str = "kept, and pursued by nobody: the owner is asked about it when the work \
     it was found under is finished, and only what they choose is pursued";

// -- the statements ------------------------------------------------------------------------------

/// `current_definition(name)`: its version and body, the highest version, the first of equals.
const DEFINITION: &str = "SELECT def_version, body FROM entry WHERE family = 'definition' \
     AND def_name = ?1 ORDER BY def_version DESC, seq LIMIT 1";
/// `corpus.links(relation=relation, frm=from)`: (link id, to), in append order.
const LINKS_FROM: &str =
    "SELECT id, link_to FROM entry WHERE link_from = ?1 AND link_relation = ?2 ORDER BY seq";
/// `_owner(cv)`: the first Participant row the baseline names the owner.
pub(crate) const OWNER: &str = "SELECT id FROM entry WHERE def_name = 'participant' AND +family = 'entry' \
     AND json_extract(body, '$.about') = 'the owner' ORDER BY seq LIMIT 1";

/// Every statement this module runs itself (the rest are `artifacts::STATEMENTS`, `mentis-rules`'
/// and `heads`).
/// `_write_order([id])`: an act's place in the record.
const SEQ_OF: &str = "SELECT seq FROM operational WHERE id = ?1";

pub const STATEMENTS: [&str; 4] = [DEFINITION, LINKS_FROM, OWNER, SEQ_OF];

/// `request_input`'s own (`inputs.rs`).
pub const INPUT_STATEMENTS: [&str; 1] = crate::inputs::STATEMENTS;

/// `record_outcome`'s own (`outcomes.rs`).
pub const OUTCOME_STATEMENTS: [&str; 5] = crate::outcomes::STATEMENTS;
/// Review-pass reconciliation uses the same indexed completion reads as `record_outcome`.
pub const REVIEW_STATEMENTS: [&str; 5] = crate::outcomes::STATEMENTS;
/// Material-ladder reads that run in the writer transaction.
pub const LADDER_STATEMENTS: [&str; 3] = crate::ladder_writes::STATEMENTS;
/// The fills' own (`fills.rs`: `fill` and `timers` inside the job).
pub const FILL_STATEMENTS: [&str; 5] = crate::fills::STATEMENTS;
/// Thread placement's own (`thread_placement.rs`).
pub const PLACEMENT_STATEMENTS: [&str; 1] = crate::thread_placement::STATEMENTS;

// -- the job's world -----------------------------------------------------------------------------

/// What the job needs from outside the record.
pub struct World<'a> {
    pub now: f64,
    pub new_id: &'a mut dyn FnMut(&str) -> String,
    /// The front's Window, for the render engine and its renderer identity.
    pub window: &'a Window,
    /// The render bundle, read before the job (a bundle that can't be read forwards first).
    pub bundle: &'a mentis_extract::Bundle,
    /// Where this server answers, as agents are told it: where a detached helper reports.
    pub report_at: Option<&'a str>,
    /// `secrets.token_urlsafe(32)`, or `None` where the OS gives no randomness.
    pub token: &'a dyn Fn() -> Option<String>,
    /// The nodes' catalogues, given to a second job only when the first forwarded
    /// [`NEEDS_OFFERS`] (a runtime to judge against what MARS reports: `delegate`).
    pub offers: Option<&'a [crate::mars::NodeOffer]>,
    /// What the render engine said of the exact addresses a reply's object references name, read
    /// before the job (`objectref::wanted`); `None` when it carries none.
    pub exact: Option<&'a crate::objectref::Readings>,
    /// The linked nodes' declared job capacities, given synchronously by the door for
    /// `submit_job` so it can tell an unplaceable job at submission.
    pub job_nodes: Option<&'a [crate::front::jobs::NodeJobs]>,
}

/// The forward that asks the door for the catalogues and a second job (nothing was written).
pub const NEEDS_OFFERS: &str = "a runtime to judge against the MARS catalogue";

pub(crate) fn definition(rec: &mut Rec<'_, '_>, name: &str) -> R<Option<(i64, Py)>> {
    let mut got = None;
    let mut odd = false;
    rec.tx.query(DEFINITION, &[Param::Text(name)], &mut |row| {
        let version = row.value(0)?.integer();
        let body = row.value(1)?.text().and_then(pyjson::loads);
        match (version, body) {
            (Some(v), Some(b)) => got = Some((v, b)),
            _ => odd = true,
        }
        Ok(Flow::Stop)
    })?;
    if odd {
        return fwd("a definition this can't read");
    }
    Ok(got)
}

pub(crate) fn links_from(rec: &mut Rec<'_, '_>, from: &str, relation: &str) -> R<Vec<(String, String)>> {
    let mut out = Vec::new();
    rec.tx.query(
        LINKS_FROM,
        &[Param::Text(from), Param::Text(relation)],
        &mut |row| {
            out.push((
                text_col(row, 0)?.unwrap_or_default(),
                text_col(row, 1)?.unwrap_or_default(),
            ));
            Ok(Flow::Continue)
        },
    )?;
    Ok(out)
}

pub(crate) fn owner(rec: &mut Rec<'_, '_>) -> R<Option<String>> {
    let mut got = None;
    rec.tx.query(OWNER, &[], &mut |row| {
        got = text_col(row, 0)?;
        Ok(Flow::Stop)
    })?;
    Ok(got)
}

fn relation(rec: &mut Rec<'_, '_>, name: &str) -> R<i64> {
    match rec.relation_version(name)? {
        Some(v) => Ok(v),
        None => fwd("a relation the record doesn't define"),
    }
}

/// `seam.write(link=...)`: one link, its Relation's current version.
#[allow(clippy::too_many_arguments, reason = "the link's own columns")]
pub(crate) fn link(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    from: &str,
    to: &str,
    rel: &str,
    reason: &str,
    author: &str,
    written_by: &Option<String>,
) -> R<String> {
    let (now, new_id) = (world.now, &mut *world.new_id);
    link_at(rec, now, new_id, from, to, rel, reason, author, written_by)
}

/// [`link`] for a writer that has a clock and fresh ids but no worker call's world.
#[allow(clippy::too_many_arguments, reason = "the link's own columns")]
pub(crate) fn link_at(
    rec: &mut Rec<'_, '_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    from: &str,
    to: &str,
    rel: &str,
    reason: &str,
    author: &str,
    written_by: &Option<String>,
) -> R<String> {
    let version = relation(rec, rel)?;
    let id = new_id("ent");
    rec.tx.append_entry(&EntryRecord {
        id: id.clone(),
        family: "entry".into(),
        def_name: Some(rel.into()),
        def_version: Some(version),
        body: pyjson::dict([("reason", Py::str(reason))]),
        attributed_to: author.into(),
        written_by: written_by.clone(),
        recorded_at: now,
        origin: None,
        link_from: Some(from.into()),
        link_to: Some(to.into()),
        link_relation: Some(rel.into()),
        link_relation_version: Some(version),
    })?;
    Ok(id)
}

/// What every act of one call by its actor also says (`act_annotations.annotating`): a
/// hand-started session's `host_claimed` and `authorized_by`, and its execution on an act of the
/// actor written with none (`session_of`).
#[derive(Clone, Debug)]
pub(crate) struct Annotation {
    pub(crate) actor: String,
    pub(crate) execution: Option<String>,
    pub(crate) runtime: Option<String>,
    pub(crate) extra: Vec<(String, Py)>,
}

impl Annotation {
    /// `annotate(actor, execution, detail)`: whether it applies to an act so written.
    pub(crate) fn applies(&self, actor: &str, execution: Option<&str>) -> bool {
        actor == self.actor
            && !matches!((self.execution.as_deref(), execution), (Some(w), Some(e)) if w != e)
    }

    /// `annotate` and `session_of` on an act a writer outside [`act_at`] is about to append.
    pub(crate) fn stamp(&self, record: &mut ActRecord) -> Result<(), WriteError> {
        if !self.applies(&record.actor, record.execution.as_deref()) {
            return Ok(());
        }
        let detail = record.detail.take().unwrap_or(Py::None);
        record.detail = Some(self.merged(detail).map_err(|_| WriteError::Unsure {
            detail: "an act's detail that isn't an object".into(),
        })?);
        if record.execution.is_none() && self.execution.is_some() {
            record.execution = self.execution.clone();
            record.runtime = record
                .runtime
                .take()
                .filter(|r| !r.is_empty())
                .or_else(|| self.runtime.clone());
        }
        Ok(())
    }

    /// `merged = dict(extra); merged.update(detail)`.
    fn merged(&self, detail: Py) -> R<Py> {
        let mut out = Py::Dict(self.extra.clone());
        match detail {
            Py::Dict(items) => {
                for (k, v) in items {
                    out.set(&k, v);
                }
            }
            Py::None => {}
            _ => return fwd("an act's detail that isn't an object"),
        }
        Ok(out)
    }
}

/// `record_operational`, with the call's annotation where it applies (`annotate`, `session_of`).
#[allow(clippy::too_many_arguments, reason = "the act's own columns")]
pub(crate) fn act(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    actor: &str,
    what: &str,
    conversation: Option<&str>,
    turn: Option<&str>,
    run: Option<(&Option<String>, &Option<String>)>,
    because: Py,
    caused_by: Option<&str>,
    about: Vec<Py>,
    detail: Py,
) -> R<String> {
    let (now, new_id) = (world.now, &mut *world.new_id);
    act_at(rec, now, new_id, actor, what, conversation, turn, run, because, caused_by, about, detail)
}

/// [`act`] for a writer that has a clock and fresh ids but no worker call's world.
#[allow(clippy::too_many_arguments, reason = "the act's own columns")]
pub(crate) fn act_at(
    rec: &mut Rec<'_, '_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    actor: &str,
    what: &str,
    conversation: Option<&str>,
    turn: Option<&str>,
    run: Option<(&Option<String>, &Option<String>)>,
    because: Py,
    caused_by: Option<&str>,
    about: Vec<Py>,
    detail: Py,
) -> R<String> {
    let because = match because {
        Py::None => None,
        Py::Str(s) => Some(s),
        _ => return fwd("a because that isn't text"),
    };
    let (mut execution, mut runtime) = (run.and_then(|r| r.0.clone()), run.and_then(|r| r.1.clone()));
    let mut detail = detail;
    if let Some(an) = rec.annotation.clone()
        && an.applies(actor, execution.as_deref())
    {
        detail = an.merged(detail)?;
        if execution.is_none() && an.execution.is_some() {
            execution = an.execution.clone();
            runtime = runtime.filter(|r| !r.is_empty()).or(an.runtime.clone());
        }
    }
    let id = new_id("opr");
    rec.tx.append_act(&ActRecord {
        id: id.clone(),
        at: now,
        actor: actor.into(),
        act: what.into(),
        conversation: conversation.map(str::to_owned),
        turn: turn.map(str::to_owned),
        execution,
        runtime,
        because,
        caused_by: caused_by.map(str::to_owned),
        about: Some(Py::List(about)),
        detail: Some(detail),
    })?;
    Ok(id)
}

// -- the core -------------------------------------------------------------------------------------

/// `cv.version_refusal(cid)`: a later version of a Conversation is no Conversation of its own.
/// Python refuses it in words this doesn't hold, so it forwards.
fn version_checked(rec: &mut Rec<'_, '_>, conversation: &str) -> R<()> {
    let Some(e) = rec.entry(conversation)? else {
        return Ok(());
    };
    if e.family.as_deref() != Some("entry") || e.def_name.as_deref() != Some(CONVERSATION) {
        return Ok(());
    }
    if links_from(rec, conversation, SUPERSEDES)?.is_empty() {
        Ok(())
    } else {
        fwd("a later version of a Conversation")
    }
}

/// `cv.say(conversation, author, parts, replies_to=..., written_by=...)`, for plain text parts.
/// `ensure_writable` is the writer's own row guard: a refusal there forwards ([`answer`]).
#[allow(clippy::too_many_arguments, reason = "`say`'s own arguments")]
pub(crate) fn say(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    conversation: &str,
    author: &str,
    parts: Vec<Py>,
    replies_to: Option<&str>,
    written_by: &Option<String>,
    addressed_to: Vec<Py>,
) -> R<String> {
    say_parts(
        rec,
        world,
        conversation,
        author,
        parts,
        replies_to,
        written_by,
        addressed_to,
        false,
    )
}

/// `say`, for a Turn that also carries parts the job itself made of held artifacts it checked
/// (`artifacts::handed_part`: a type and a ref). Never for parts a caller sent: those are read
/// by Python's rules.
#[allow(clippy::too_many_arguments, reason = "`say`'s own arguments")]
pub(crate) fn say_handing(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    conversation: &str,
    author: &str,
    parts: Vec<Py>,
    replies_to: Option<&str>,
    written_by: &Option<String>,
    addressed_to: Vec<Py>,
) -> R<String> {
    say_parts(
        rec,
        world,
        conversation,
        author,
        parts,
        replies_to,
        written_by,
        addressed_to,
        true,
    )
}

#[allow(clippy::too_many_arguments, reason = "`say`'s own arguments")]
fn say_parts(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    conversation: &str,
    author: &str,
    parts: Vec<Py>,
    replies_to: Option<&str>,
    written_by: &Option<String>,
    addressed_to: Vec<Py>,
    handing: bool,
) -> R<String> {
    let (now, new_id) = (world.now, &mut *world.new_id);
    say_at(
        rec,
        now,
        new_id,
        conversation,
        author,
        parts,
        replies_to,
        written_by,
        addressed_to,
        handing,
    )
}

/// [`say`] for a writer that has a clock and fresh ids but no worker call's world.
#[allow(clippy::too_many_arguments, reason = "`say`'s own arguments")]
pub(crate) fn say_at(
    rec: &mut Rec<'_, '_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    conversation: &str,
    author: &str,
    parts: Vec<Py>,
    replies_to: Option<&str>,
    written_by: &Option<String>,
    addressed_to: Vec<Py>,
    handing: bool,
) -> R<String> {
    say_written(
        rec,
        now,
        new_id,
        conversation,
        author,
        parts,
        replies_to,
        written_by,
        addressed_to,
        handing,
        false,
    )
}

/// [`say_at`]; `checked`: the parts may hold an anchor part its caller already checked by
/// `anchors.check_parts` (an anchored reply), which `say` asks again and finds the same, and a
/// Turn reference its caller found usable (`inert_refusal`).
#[allow(clippy::too_many_arguments, reason = "`say`'s own arguments")]
pub(crate) fn say_written(
    rec: &mut Rec<'_, '_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    conversation: &str,
    author: &str,
    parts: Vec<Py>,
    replies_to: Option<&str>,
    written_by: &Option<String>,
    addressed_to: Vec<Py>,
    handing: bool,
    checked: bool,
) -> R<String> {
    for p in &parts {
        match p.get("type") {
            Some(Py::Str(t)) if checked && !t.is_empty() => {}
            Some(Py::Str(t)) if t == "text" && matches!(p.get("text"), Some(Py::Str(_))) => {}
            Some(Py::Str(t))
                if handing
                    && matches!(t.as_str(), "file" | "image")
                    && matches!(p.get("ref"), Some(Py::Str(_))) => {}
            // An anchor part is `anchors.check_parts`', and every other part type is read by its
            // own rules when not already checked by the caller.
            _ => return fwd("a part that isn't plain text"),
        }
    }
    version_checked(rec, conversation)?;
    let Some((version, kind)) = definition(rec, CONTRIBUTION)? else {
        return fwd("no contribution Kind");
    };
    match kind.get("fields") {
        None | Some(Py::None) => {}
        Some(Py::List(fields)) => {
            for want in ["parts", "addressed_to"] {
                if !fields.iter().any(|f| f.as_str() == Some(want)) {
                    return fwd("a Kind whose fields don't hold a Turn");
                }
            }
        }
        Some(_) => return fwd("a Kind's fields this can't read"),
    }
    let turn = new_id("ent");
    rec.tx.append_entry(&EntryRecord {
        id: turn.clone(),
        family: "entry".into(),
        def_name: Some(CONTRIBUTION.into()),
        def_version: Some(version),
        body: pyjson::dict([("parts", Py::List(parts)), ("addressed_to", Py::List(addressed_to))]),
        attributed_to: author.into(),
        written_by: written_by.clone(),
        recorded_at: now,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    link_at(rec, now, new_id, &turn, conversation, IN_CONVERSATION, "said here", author, written_by)?;
    if let Some(r) = replies_to {
        link_at(rec, now, new_id, &turn, r, REPLIES_TO, "answers", author, written_by)?;
    }
    Ok(turn)
}

/// `cv.topics_of(turn)`: the Topics it is filed under now, oldest first.
fn topics_of(rec: &mut Rec<'_, '_>, turn: &str) -> R<Vec<String>> {
    let filed = links_from(rec, turn, ABOUT_TOPIC)?;
    if filed.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = filed.iter().map(|(id, _)| id.clone()).collect();
    let standing = standings(rec, &ids)?;
    Ok(filed
        .into_iter()
        .filter(|(id, _)| !standing.get(id).is_some_and(|s| s.1))
        .map(|(_, to)| to)
        .collect())
}

/// The record discovered work's filing is part of: the request's Topics, written where they are
/// this Conversation's (`assign_topic` on a Turn just said here, so nothing is filed yet and the
/// Turn is linked into nowhere).
fn file_with_package(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    turn: &str,
    parent: &str,
    here: &str,
    actor: &str,
    written_by: &Option<String>,
) -> R<()> {
    let Some(package) = rec.act(Some(parent))? else {
        return Ok(());
    };
    let Some(pturn) = package.turn.clone().filter(|t| !t.is_empty()) else {
        return Ok(());
    };
    for t in topics_of(rec, &pturn)? {
        let theirs = links_from(rec, &t, TOPIC_OF)?.into_iter().next().map(|(_, to)| to);
        if theirs.as_deref() != Some(here) {
            // Python asks the erasure guard of that Topic's home first, then skips it: whether it
            // refuses is the guard's walk over another Conversation, which this doesn't make.
            return fwd("a Topic of the request that isn't of this Conversation");
        }
        link(rec, world, turn, &t, ABOUT_TOPIC, "about this topic", actor, written_by)?;
    }
    Ok(())
}

/// `cv.assign_topic(turn, topic, ..)` for a Turn just said in `here`, as `delegate` files it:
/// filed where the Topic is this Conversation's, and skipped where it is no Topic at all (a
/// `ValueError` Python passes over). A Topic of another Conversation is not a silo either, but
/// Python asks the erasure guard of that Topic's home before skipping it: that forwards.
pub(crate) fn file_under(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    turn: &str,
    topic: &str,
    here: &str,
    actor: &str,
    written_by: &Option<String>,
) -> R<()> {
    let theirs = links_from(rec, topic, TOPIC_OF)?.into_iter().next().map(|(_, to)| to);
    match theirs.as_deref() {
        None => Ok(()),
        Some(home) if home == here => {
            link(rec, world, turn, topic, ABOUT_TOPIC, "about this topic", actor, written_by)?;
            Ok(())
        }
        Some(_) => fwd("a Topic of another Conversation, whose home Python asks first"),
    }
}

/// `_show_follow_ups`: show a run the owner's follow-ups it was not given, instead of what it was
/// about to do, and record that it was shown them (`follow-up-shown`), so they are not handed to
/// the same work again when the run ends. The answer's body; `then` says what was not done.
///
/// A follow-up asked as a managed request that may not be carried: Python's `request_words`
/// raises its `versions.Refused` out of `_show_follow_ups`, inside the op's transaction
/// (`respond`'s `corpus.atomic()`, `delegate`'s `opkeys.writing`), so nothing of the op is written
/// (its op key neither) and the route answers the generic raise: 400 `{error, kind: "Refused"}`.
/// That answer is `Err`, with the job marked refused so the door rolls it back.
pub(crate) fn show_follow_ups(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    grant: &Grant,
    actor: &str,
    parent: &str,
    unseen: &[String],
    then: &str,
) -> R<Result<Py, Answer>> {
    let mut shown = Vec::new();
    for attached in unseen {
        let request = match rec.act(Some(attached))? {
            Some(act) => act.detail_get("request")?.cloned().unwrap_or(Py::None),
            None => return fwd("a follow-up the record does not hold"),
        };
        // `dispatch.request_words`: nothing for no request.
        let words = match request.as_str().filter(|r| !r.is_empty()) {
            None => String::new(),
            Some(request) => match crate::message_context::request_words_or_raised(rec, request)? {
                Ok(words) => words,
                Err(raised) => {
                    rec.refused = true;
                    return Ok(Err(Answer {
                        status: 400,
                        body: pyjson::dict([
                            ("error", Py::str(raised.error)),
                            ("kind", Py::str(raised.kind)),
                        ]),
                    }));
                }
            },
        };
        shown.push(pyjson::dict([
            ("attached", Py::str(attached)),
            ("request", request),
            ("words", Py::str(words)),
        ]));
    }
    act(
        rec,
        world,
        actor,
        "follow-up-shown",
        None,
        None,
        Some((&grant.execution, &grant.runtime)),
        Py::None,
        Some(parent),
        unseen.iter().map(Py::str).collect(),
        pyjson::dict([("follow_ups", Py::List(unseen.iter().map(Py::str).collect()))]),
    )?;
    Ok(Ok(pyjson::dict([
        ("ok", Py::Bool(false)),
        (
            "why",
            Py::str(format!(
                "the owner gave a follow-up on this work after this run was given its \
                 instructions; it is their latest word on it. {then}"
            )),
        ),
        ("follow_ups", Py::List(shown)),
    ])))
}

// -- a claim made with a reply (`completion`) -------------------------------------------------------

/// The claim a reply makes: `{result, summary, evidence[], owner_wait?, extra?}`.
struct Claimed {
    result: &'static str,
    summary: String,
    evidence: Vec<String>,
    owner_wait: Option<String>,
    /// `decision_approval.normalize`d.
    approval: Option<Py>,
    extra: Vec<(String, String)>,
}

/// `completion.normalize_result`: `met` | `partly` | `not-met`, or `None` for anything else.
/// `Err` for a value Python would spell with `str()`, or words outside ASCII.
fn claimed_result(value: Option<&Py>) -> R<Option<&'static str>> {
    let said = match value {
        None => return Ok(None),
        Some(v) if !v.truthy() => return Ok(None),
        Some(Py::Str(said)) => said,
        Some(_) => return fwd("an outcome result `str()` would spell"),
    };
    if !said.is_ascii() {
        return fwd("an outcome result outside ASCII");
    }
    let head = said.split('#').next().unwrap_or_default();
    let lowered = head.trim_matches(is_py_space).to_ascii_lowercase();
    // `re.sub(r"[\s_]+", "-", text).strip("-.")`
    let mut word = String::new();
    let mut joined = false;
    for c in lowered.chars() {
        if c == '_' || is_py_space(c) {
            if !joined {
                word.push('-');
            }
            joined = true;
        } else {
            word.push(c);
            joined = false;
        }
    }
    Ok(match word.trim_matches(['-', '.']) {
        "met" | "done" | "complete" | "completed" | "yes" => Some("met"),
        "partly" | "partial" | "partially" | "partly-met" | "partially-met" => Some("partly"),
        "not-met" | "notmet" | "not" | "no" | "not-done" | "failed" | "blocked" | "abandoned"
        | "unmet" => Some("not-met"),
        _ => None,
    })
}

/// `completion.normalize(given, default_result=..)` of `respond`'s own `outcome`: the claim, or
/// `None` where it names no result. Unknown keys are kept apart under `extra`, as Python keeps
/// them. `Err` is an approval `decision_approval.normalize` refuses. A value Python would spell
/// with `str()` forwards.
fn claimed_by_argument(
    given: Option<&Py>,
    fulfils: bool,
) -> R<Result<Option<Claimed>, crate::decisions::Invalid>> {
    let empty = Py::Dict(Vec::new());
    let outcome = match given {
        Some(d) if d.is_dict() => d,
        _ => &empty,
    };
    let Py::Dict(fields) = outcome else {
        return fwd("an outcome that isn't an object");
    };
    // `{str(k)[:40]: one_line(v, 300) ...}`, then `outcome["extra"]`'s own, in insertion order (a
    // key met again keeps its place and takes the later value), then the first ten.
    let mut extra: Vec<(String, String)> = Vec::new();
    let mut keep = |key: &str, value: &Py| -> R<()> {
        let key: String = key.chars().take(40).collect();
        let said = match value {
            Py::None => String::new(),
            Py::Str(text) => crate::outcomes::claim_line(text, 300),
            Py::List(items) => {
                let mut words = Vec::new();
                for item in items {
                    match item {
                        Py::Str(text) => words.push(text.as_str()),
                        _ => return fwd("an outcome's extra words `str()` would spell"),
                    }
                }
                crate::outcomes::claim_line(&words.join("; "), 300)
            }
            _ => return fwd("an outcome's extra words `str()` would spell"),
        };
        match extra.iter_mut().find(|(k, _)| *k == key) {
            Some(held) => held.1 = said,
            None => extra.push((key, said)),
        }
        Ok(())
    };
    for (key, value) in fields {
        if !["result", "summary", "evidence", "extra", "approval", "owner_wait"]
            .contains(&key.as_str())
        {
            keep(key, value)?;
        }
    }
    if let Some(Py::Dict(more)) = outcome.get("extra") {
        for (key, value) in more {
            keep(key, value)?;
        }
    }
    extra.truncate(10);
    let result = match claimed_result(outcome.get("result"))? {
        Some(result) => result,
        None if fulfils => "met",
        None => return Ok(Ok(None)),
    };
    let approval = match outcome.get("approval") {
        None => None,
        Some(raw) => match crate::decisions::normalize_approval(raw)? {
            Ok(approval) => Some(approval),
            Err(invalid) => return Ok(Err(invalid)),
        },
    };
    let line = |value: Option<&Py>, limit: usize| -> R<String> {
        match value {
            None | Some(Py::None) => Ok(String::new()),
            Some(Py::Str(text)) => Ok(crate::outcomes::claim_line(text, limit)),
            Some(_) => fwd("an outcome's words `str()` would spell"),
        }
    };
    let mut evidence = Vec::new();
    match outcome.get("evidence") {
        None => {}
        Some(v) if !v.truthy() => {}
        Some(Py::Str(one)) => evidence.push(one.clone()),
        Some(Py::List(items)) => {
            for item in items {
                match item {
                    Py::Str(text) => evidence.push(text.clone()),
                    _ => return fwd("evidence `str()` would spell"),
                }
            }
        }
        Some(_) => return fwd("evidence that isn't a list"),
    }
    let evidence: Vec<String> = evidence
        .iter()
        .filter(|e| !e.trim_matches(is_py_space).is_empty())
        .map(|e| crate::outcomes::claim_line(e, 300))
        .take(50)
        .collect();
    let owner_wait = match outcome.get("owner_wait") {
        Some(v) if v.truthy() => Some(line(Some(v), 1000)?),
        _ => None,
    };
    Ok(Ok(Some(Claimed {
        result,
        summary: line(outcome.get("summary"), 1000)?,
        evidence,
        owner_wait,
        approval,
        extra,
    })))
}

/// What a reply's claim adds to its Turn and its `turn-said`, and the claim itself.
struct ReplyClaim {
    claimed: Option<Claimed>,
    /// `{kind, why}` of a block that is not a valid claim.
    unclaimed: Option<Py>,
    /// The text posted: the caller's, or theirs with the block's one-line rendering.
    text: String,
    /// `(said_span, appended)` where Mentis added its own rendering.
    spans: Option<(Py, Py)>,
}

const PENDING_ACT: &str = "outcome-pending";
const NO_CONTINUATION: &str = "stopped: nothing will resume it. Record delegate with \
    resume_on_return, await_work, request_decision/request_input, or arm_detached; or name the \
    future owner's action in owner_wait. A promise in prose does not schedule a check.";

/// The claim this response makes, if it makes one: `outcome` / `fulfils`, else an outcome block
/// ending its text (`completion.inspect`). `Ok(Err(refusal))` for a claim refused in words.
fn reply_claim(
    rec: &mut Rec<'_, '_>,
    args: &Py,
    text: &str,
    part: usize,
    actor: &str,
) -> R<Result<ReplyClaim, Answer>> {
    let fulfils = args.get("fulfils").is_some_and(Py::truthy);
    if args.get("outcome").is_some_and(|o| *o != Py::None) || fulfils {
        let claimed = match claimed_by_argument(args.get("outcome"), fulfils)? {
            Ok(Some(claimed)) => claimed,
            Ok(None) => {
                return Ok(Err(plain_refusal(
                    "`outcome.result` is met, partly or not-met".into(),
                )));
            }
            // The route's answer to the `ValueError` it raises, with nothing written.
            Err(invalid) => {
                return Ok(Err(Answer {
                    status: 400,
                    body: pyjson::dict([
                        ("error", Py::str(invalid.why)),
                        ("kind", Py::str("InvalidDecision")),
                    ]),
                }));
            }
        };
        if fulfils && claimed.result != "met" {
            return Ok(Err(plain_refusal(
                "`fulfils` claims the request met; say `outcome.result` partly or not-met \
                 without it"
                    .into(),
            )));
        }
        return Ok(Ok(ReplyClaim {
            claimed: Some(claimed),
            unclaimed: None,
            text: text.to_owned(),
            spans: None,
        }));
    }
    if !could_claim(text) {
        return Ok(Ok(ReplyClaim {
            claimed: None,
            unclaimed: None,
            text: text.to_owned(),
            spans: None,
        }));
    }
    let seen = crate::mars::outcome::inspect(text);
    if let Some(unclaimed) = seen.unclaimed {
        return Ok(Ok(ReplyClaim {
            claimed: None,
            unclaimed: Some(pyjson::dict([
                ("kind", Py::str(unclaimed.kind)),
                ("why", Py::str(unclaimed.why)),
            ])),
            text: text.to_owned(),
            spans: None,
        }));
    }
    let Some(got) = seen.claim else {
        return Ok(Ok(ReplyClaim {
            claimed: None,
            unclaimed: None,
            text: text.to_owned(),
            spans: None,
        }));
    };
    let result = match got.result.as_str() {
        "met" => "met",
        "partly" => "partly",
        "not-met" => "not-met",
        _ => return fwd("an outcome block's result this can't read"),
    };
    // `with_rendering(rest, got, alias)`: the run's text first, rstripped, then the line.
    let line = got.rendered(&crate::contribute::alias(rec, actor)?);
    let rest = seen.text;
    let run_said = if rest.trim_matches(is_py_space).is_empty() {
        String::new()
    } else {
        rest.trim_end_matches(is_py_space).to_owned()
    };
    let rendered = if run_said.is_empty() {
        line
    } else {
        format!("{run_said}\n\n{line}")
    };
    let start = run_said.chars().count() as i64;
    let end = rendered.chars().count() as i64;
    let spans = (
        pyjson::dict([
            ("part", Py::int(part)),
            ("start", Py::int(0)),
            ("end", Py::int(start)),
        ]),
        pyjson::dict([
            ("part", Py::int(part)),
            ("start", Py::int(start)),
            ("end", Py::int(end)),
            ("what", Py::str("outcome-claim")),
        ]),
    );
    Ok(Ok(ReplyClaim {
        claimed: Some(Claimed {
            result,
            summary: got.summary,
            evidence: got.evidence,
            owner_wait: got.owner_wait,
            approval: got.approval,
            extra: got.extra.into_iter().collect(),
        }),
        unclaimed: None,
        text: rendered,
        spans: Some(spans),
    }))
}

/// `completion.claim` then `completion.reconcile` for this run's reply: the `outcome-claimed`
/// act, and what the record makes of it. A claim of met by a run still going is pending (its run
/// has not ended), and is reconciled again when the run ends; `expectation-met` is never written
/// here. Sets `claim`, `reconciled`, `fulfilled_by` and `note` on the answer.
#[allow(clippy::too_many_arguments, reason = "the claim's own facts")]
fn claim_with_reply(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    grant: &Grant,
    args: &Py,
    claimed: &Claimed,
    results: &[String],
    request: &Act,
    actor: &str,
    execution: &str,
    here: &str,
    turn: &str,
    body: &mut Py,
) -> R<()> {
    let parent = request.id.as_str();
    // What the caller may say beside it, which reconciliation reads (`TRUSTED`).
    let said = |key: &str| -> R<Option<Py>> {
        match args.get(key) {
            None => Ok(None),
            Some(v) if !v.truthy() => Ok(None),
            Some(Py::Str(text)) => Ok(Some(Py::str(text))),
            Some(_) => fwd("a claim's `because` or `result_kind` that isn't text"),
        }
    };
    let (because, result_kind) = (said("because")?, said("result_kind")?);
    // `decision_approval.bind`, first in the claim's write. A refused one leaves the claim
    // standing, with why.
    let mut bound = None;
    let mut refused = None;
    if let Some(approval) = &claimed.approval {
        let asking = crate::decisions::Asking {
            request: parent,
            actor,
            execution: Some(execution),
            runtime: grant.runtime.as_deref(),
            reply_turn: Some(turn),
        };
        let (now, new_id) = (world.now, &mut *world.new_id);
        match crate::decisions::bind_approval(rec, approval, &asking, now, new_id)? {
            Ok(got) => bound = Some(got),
            Err(invalid) => refused = Some(invalid),
        }
    }
    rec.forget();
    let mut detail = pyjson::dict([("result", Py::str(claimed.result))]);
    let mut continuation = Py::None;
    let mut stopped = false;
    if claimed.result == "partly" {
        continuation = crate::resumption::continuation(
            rec,
            request,
            claimed.owner_wait.as_deref(),
            world.now,
        )?;
        stopped = !continuation.get("recorded").is_some_and(Py::truthy);
        detail.set("continuation", continuation.clone());
        detail.set("no_continuation", Py::Bool(stopped));
    }
    if let Some(wait) = &claimed.owner_wait {
        detail.set("owner_wait", Py::str(wait));
    }
    if let Some(bound) = &bound {
        bound.keep(&mut detail);
    }
    let diagnostic = refused.as_ref().map(|invalid| {
        pyjson::dict([
            ("kind", Py::str("bad-approval")),
            ("why", Py::str(&invalid.why)),
            ("problems", invalid.problems.clone()),
        ])
    });
    if let Some(diagnostic) = &diagnostic {
        detail.set("outcome_unclaimed", diagnostic.clone());
    }
    detail.set("summary", Py::str(&claimed.summary));
    detail.set("evidence", Py::List(claimed.evidence.iter().map(Py::str).collect()));
    if !claimed.extra.is_empty() {
        detail.set(
            "extra",
            Py::Dict(claimed.extra.iter().map(|(k, v)| (k.clone(), Py::str(v))).collect()),
        );
    }
    if let Some(because) = &because {
        detail.set("because", because.clone());
    }
    if let Some(kind) = &result_kind {
        detail.set("result_kind", kind.clone());
    }
    if !results.is_empty() {
        detail.set("results", Py::List(results.iter().map(Py::str).collect()));
    }
    detail.set("claimed_by", Py::str(execution));
    detail.set("runtime", Py::opt_str(grant.runtime.as_deref()));
    detail.set("participant", Py::str(actor));
    detail.set("via", Py::str("respond"));
    detail.set("reply_turn", Py::str(turn));
    // What keeps a claim of met pending, read before the claim is written: it is the newest
    // write, so nothing read here is after it.
    let met = claimed.result == "met";
    let mut already_met = false;
    let (mut reasons, mut notes) = (Vec::new(), Vec::new());
    if met {
        already_met = crate::outcomes::own_acts(rec, parent)?.iter().any(|a| a.is("expectation-met"));
        if !already_met {
            // A HAND-STARTED SESSION HAS NO RUN of the work it carries: `_rules` reads no run of
            // the claimant, so nothing of rule 1 holds it, and the claim is the newest write.
            let session = grant.scope == SESSION_SCOPE;
            (reasons, notes) = crate::outcomes::claim_reasons(
                rec,
                request,
                Some(actor),
                Some(execution),
                if session { Some(i64::MAX) } else { None },
                world.now,
            )?;
            if let Some(invalid) = &refused {
                reasons.insert(0, format!("approval refused: {}", invalid.why));
            }
        }
    }
    let summary_or = if claimed.summary.is_empty() {
        format!("claimed {}", claimed.result)
    } else {
        claimed.summary.clone()
    };
    let claim = act(
        rec,
        world,
        actor,
        "outcome-claimed",
        Some(here),
        Some(turn),
        Some((&grant.execution, &grant.runtime)),
        Py::str(crate::outcomes::claim_line(&summary_or, 400)),
        Some(parent),
        vec![Py::str(parent)],
        detail,
    )?;
    let strs = |items: &[String]| Py::List(items.iter().map(Py::str).collect());
    let mut fulfilled: Option<String> = None;
    let (reconciled, note) = if !met {
        let mut reconciled = pyjson::dict([
            ("recorded", Py::str(claimed.result)),
            ("reasons", Py::List(Vec::new())),
            (
                "notes",
                Py::List(if stopped { vec![Py::str(NO_CONTINUATION)] } else { Vec::new() }),
            ),
            ("act", Py::None),
        ]);
        if claimed.result == "partly" {
            reconciled.set("no_continuation", Py::Bool(stopped));
            reconciled.set("continuation", continuation);
        }
        let mut note = format!("recorded as {}; the request stays open", claimed.result);
        if stopped {
            note.push_str(". ");
            note.push_str(NO_CONTINUATION);
        }
        (reconciled, note)
    } else if already_met {
        // Met by another path already: the claim stands beside it.
        (
            pyjson::dict([
                ("recorded", Py::str("met")),
                ("reasons", Py::List(Vec::new())),
                ("notes", Py::List(Vec::new())),
                ("act", Py::None),
                ("already", Py::Bool(true)),
            ]),
            "the objective is recorded met".to_owned(),
        )
    } else if reasons.is_empty() {
        // NOTHING HOLDS IT (a hand-started session's claim: it has no run to end), so it is
        // reconciled met now, as `completion._reconcile_met` writes it.
        let mut about: Vec<Py> = std::iter::once(turn)
            .chain(results.iter().map(String::as_str))
            .filter(|x| !x.is_empty())
            .map(Py::str)
            .collect();
        if about.is_empty() {
            about.push(Py::str(&claim));
        }
        let why = match (&because, claimed.summary.is_empty()) {
            (Some(Py::Str(b)), _) => b.clone(),
            (_, false) => claimed.summary.clone(),
            _ => "claimed met and reconciled".to_owned(),
        };
        let mut met_detail = pyjson::dict([
            ("claimed_by", Py::str(execution)),
            ("reconciled_from", Py::str(&claim)),
            ("reconciled_by", Py::str("mentis")),
            ("via", Py::str("respond")),
            ("result_kind", result_kind.clone().unwrap_or(Py::None)),
        ]);
        if !notes.is_empty() {
            met_detail.set("notes", strs(&notes));
        }
        let met = act(
            rec,
            world,
            actor,
            "expectation-met",
            Some(here),
            Some(turn),
            Some((&grant.execution, &grant.runtime)),
            Py::str(crate::outcomes::one_line(&why, 400)),
            Some(parent),
            about,
            met_detail,
        )?;
        let mut note = "the objective is recorded met".to_owned();
        if !notes.is_empty() {
            note.push_str(". ");
            note.push_str(&notes.join("; "));
        }
        fulfilled = Some(met.clone());
        (
            pyjson::dict([
                ("recorded", Py::str("met")),
                ("reasons", Py::List(Vec::new())),
                ("notes", strs(&notes)),
                ("act", Py::str(met)),
            ]),
            note,
        )
    } else {
        let mut pending = pyjson::dict([
            ("claim", Py::str(&claim)),
            ("reasons", strs(&reasons)),
        ]);
        if !notes.is_empty() {
            pending.set("notes", strs(&notes));
        }
        let held = act(
            rec,
            world,
            "mentis",
            PENDING_ACT,
            Some(here),
            Some(turn),
            None,
            Py::str(format!("claimed met; pending: {}", reasons[0])),
            Some(parent),
            vec![Py::str(parent), Py::str(&claim)],
            pending,
        )?;
        let mut note = format!(
            "pending: {}. It is reconciled again when this run ends",
            reasons.join("; ")
        );
        if !notes.is_empty() {
            note.push_str(". ");
            note.push_str(&notes.join("; "));
        }
        (
            pyjson::dict([
                ("recorded", Py::str("pending")),
                ("reasons", strs(&reasons)),
                ("notes", strs(&notes)),
                ("act", Py::str(held)),
            ]),
            note,
        )
    };
    body.set("claim", Py::str(&claim));
    if let Some(diagnostic) = diagnostic {
        body.set("outcome_unclaimed", diagnostic);
    }
    body.set("reconciled", reconciled);
    // `expectation-met` is reconciliation's to write, when the run ends -- or now, when nothing
    // holds the claim.
    body.set("fulfilled_by", Py::opt_str(fulfilled.as_deref()));
    body.set(
        "note",
        Py::str(format!(
            "recorded as this execution's claim, not as verified work; {note}"
        )),
    );
    Ok(())
}

// -- follow-up permission, read from the record in the job -----------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum FollowUp {
    Ask,
    Unrestricted,
    Depth(i128),
}

impl FollowUp {
    /// `_breadth(value)`.
    pub(crate) fn breadth(self) -> f64 {
        match self {
            FollowUp::Ask => 0.0,
            FollowUp::Unrestricted => f64::INFINITY,
            FollowUp::Depth(d) => d as f64,
        }
    }

    /// The value as `follow_up_value` returns it.
    pub(crate) fn to_py(self) -> Py {
        match self {
            FollowUp::Ask => Py::str("ask"),
            FollowUp::Unrestricted => Py::str("unrestricted"),
            FollowUp::Depth(d) => pyjson::dict([("depth", Py::int(d))]),
        }
    }
}

/// `follow_up_value(raw)` as an argument is checked: the value, or its `ValueError`'s words. A
/// depth too large to hold forwards.
pub(crate) fn follow_up_checked(raw: Option<&Py>) -> R<Result<FollowUp, String>> {
    let bad = || {
        Ok(Err("follow_up is \"ask\", \"unrestricted\", or {\"depth\": N} with N a whole \
                number of 1 or more"
            .to_owned()))
    };
    match raw {
        None | Some(Py::None) => Ok(Ok(FollowUp::Ask)),
        Some(Py::Str(s)) if s == "ask" => Ok(Ok(FollowUp::Ask)),
        Some(Py::Str(s)) if s == "unrestricted" => Ok(Ok(FollowUp::Unrestricted)),
        Some(d @ Py::Dict(_)) => match d.get("depth") {
            Some(Py::Int(n)) => match n.parse::<i128>() {
                Ok(n) if n >= 1 => Ok(Ok(FollowUp::Depth(n))),
                Ok(_) => bad(),
                Err(_) if n.starts_with('-') => bad(),
                Err(_) => fwd("a follow-up depth too large to hold"),
            },
            _ => bad(),
        },
        Some(_) => bad(),
    }
}

/// `follow_up_value(raw)`, an invalid value read as `ask` (`value()`, `follow_up_of`).
fn follow_up_value(raw: Option<&Py>) -> FollowUp {
    match raw {
        None | Some(Py::None) => FollowUp::Ask,
        Some(Py::Str(s)) if s == "ask" => FollowUp::Ask,
        Some(Py::Str(s)) if s == "unrestricted" => FollowUp::Unrestricted,
        Some(d @ Py::Dict(_)) => match d.get("depth") {
            Some(Py::Int(n)) => match n.parse::<i128>() {
                Ok(n) if n >= 1 => FollowUp::Depth(n),
                _ => FollowUp::Ask,
            },
            _ => FollowUp::Ask,
        },
        Some(_) => FollowUp::Ask,
    }
}

/// `"follow_up" in (detail or {})`, and its value.
fn said_follow_up(a: &Act) -> R<Option<FollowUp>> {
    match &a.detail {
        Py::Dict(items) => Ok(items
            .iter()
            .find(|(k, _)| k == "follow_up")
            .map(|(_, v)| follow_up_value(Some(v)))),
        d if !d.truthy() => Ok(None),
        _ => fwd("an act whose `detail` isn't an object"),
    }
}

/// The expectations from `start` up its `caused_by` line, nearest first.
pub(crate) fn line_up(rec: &mut Rec<'_, '_>, start: &str) -> R<Vec<Act>> {
    let mut out: Vec<Act> = Vec::new();
    let mut cur = Some(start.to_owned());
    while let Some(id) = cur.filter(|c| !c.is_empty()) {
        if out.iter().any(|a| a.id == id) {
            break;
        }
        let Some(a) = rec.expectation(Some(&id))? else {
            break;
        };
        cur = a.caused_by.clone();
        out.push(a);
    }
    Ok(out)
}

/// `_owner_words(cv, level, owner, inherited, origin=...)`. The continuations and follow-ups are
/// both acts `caused_by` the level, so its children in write order are the order Python sorts.
fn owner_words(
    rec: &mut Rec<'_, '_>,
    level: &Act,
    owner: &str,
    inherited: FollowUp,
    origin: bool,
) -> R<FollowUp> {
    let mut eff = inherited;
    if !origin
        && level.actor.as_deref() == Some(owner)
        && let Some(v) = said_follow_up(level)?
    {
        eff = v;
    }
    // only the owner's requests and the follow-ups under the level: never its runs, nor the
    // requests its carrier delegates (`Rec::acts_under`; R2-F4, R3-F2)
    let tags = [
        format!("under:{}:expectation-recorded:{owner}", level.id),
        format!("under:{}:{FOLLOW_UP_ATTACHED}", level.id),
    ];
    let keep = |c: &Act| {
        (c.is(EXPECTATION) && c.actor.as_deref() == Some(owner)) || c.is(FOLLOW_UP_ATTACHED)
    };
    for c in rec.acts_under(&level.id, &tags, &keep)? {
        if c.is(EXPECTATION) && c.actor.as_deref() == Some(owner) {
            if let Some(v) = said_follow_up(&c)? {
                eff = v;
            }
        } else if c.is(FOLLOW_UP_ATTACHED) {
            let asked = match c.detail_get("request")? {
                None | Some(Py::None) => None,
                Some(Py::Str(s)) => Some(s.clone()),
                Some(_) => return fwd("a follow-up whose request isn't an id"),
            };
            let Some(req) = rec.act(asked.as_deref())? else {
                continue;
            };
            if req.actor.as_deref() == Some(owner)
                && let Some(v) = said_follow_up(&req)?
            {
                eff = v;
            }
        }
    }
    Ok(eff)
}

/// `follow_up_for`'s walk down a line (nearest first, as [`line_up`] gives it).
fn follow_up_along(rec: &mut Rec<'_, '_>, line: &[Act]) -> R<FollowUp> {
    let owner = owner(rec)?;
    let mut eff = FollowUp::Ask;
    for (i, level) in line.iter().rev().enumerate() {
        if i == 0 {
            eff = follow_up_value(level.detail_get("follow_up")?);
        }
        if let Some(owner) = owner.as_deref() {
            eff = owner_words(rec, level, owner, eff, i == 0)?;
        }
    }
    Ok(eff)
}

/// `follow_up_for(cv, expectation)`: the follow-up permission in force for this work, read down
/// its lineage from the original request, the owner's words only.
pub(crate) fn follow_up_for(rec: &mut Rec<'_, '_>, expectation: &str) -> R<FollowUp> {
    let line = line_up(rec, expectation)?;
    if line.is_empty() {
        return Ok(FollowUp::Ask);
    }
    follow_up_along(rec, &line)
}

/// `pursuit_permitted(cv, finding)` of a finding this job wrote. `owner_decided` reads acts that
/// name the finding (`work-dismissed` under it, a `reconsideration-offered` listing it): nothing
/// recorded before this job can name an id it made, so for it the owner has decided nothing.
fn pursuit_permitted(rec: &mut Rec<'_, '_>, finding: &str) -> R<bool> {
    let line = line_up(rec, finding)?;
    let Some(first) = line.first() else {
        return Ok(false);
    };
    if !is_finding(rec, first)? {
        return Ok(false);
    }
    let mut generation: i128 = 0;
    for a in &line {
        if is_finding(rec, a)? {
            generation += 1;
        }
    }
    let eff = follow_up_along(rec, &line)?;
    Ok(match eff {
        FollowUp::Unrestricted => true,
        FollowUp::Depth(d) => generation <= d,
        FollowUp::Ask => false,
    })
}

// -- the ops ---------------------------------------------------------------------------------------

/// What a Turn writer's identity comes to: `_operation`'s prologue, off the grant.
pub(crate) struct Who {
    pub(crate) actor: String,
    pub(crate) parent: Option<String>,
    pub(crate) here: Option<String>,
    pub(crate) wrote: Option<String>,
}

pub(crate) fn who(grant: &Grant) -> R<Who> {
    let Some(actor) = grant.participant.clone().filter(|p| !p.is_empty()) else {
        return fwd("a grant naming no participant");
    };
    let wrote = grant.runtime.as_ref().filter(|r| !r.is_empty()).map(|r| {
        let exe: String = grant.execution.as_deref().unwrap_or("").chars().take(8).collect();
        format!("{r}/{exe}")
    });
    Ok(Who {
        actor,
        parent: grant.expectation.clone().filter(|p| !p.is_empty()),
        here: grant.conversation.clone().filter(|c| !c.is_empty()),
        wrote,
    })
}

/// `render_check.of_turn` of the Turn just written, on the job's own transaction.
/// `render_check.of_turn` of a written Turn whose text parts are `texts` (`(part index, text)`).
pub(crate) fn rendering_of_parts(
    rec: &mut Rec<'_, '_>,
    world: &World<'_>,
    texts: &[(usize, &str)],
) -> R<Py> {
    let mut scope = InTxn {
        tx: &mut rec.tx,
        n: 0,
    };
    render_report::of_posted_texts(texts, world.window, world.bundle, &mut scope)
        .map_err(|_| Stop::Forward("a render check only Python's engine words"))
}

pub(crate) fn rendering(rec: &mut Rec<'_, '_>, world: &World<'_>, text: &str) -> R<Py> {
    let mut scope = InTxn {
        tx: &mut rec.tx,
        n: 0,
    };
    render_report::of_posted_text(text, world.window, world.bundle, &mut scope)
        .map_err(|_| Stop::Forward("a render check only Python's engine words"))
}

/// The `record_discovered_work` branch, and `_operate`'s `rendering` of its Turn.
fn record_discovered_work(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let mut w = who(grant)?;
    if grant.scope == SESSION_SCOPE {
        // A hand-started session carries nothing of its own: `under` names the request it
        // recorded (or carries), which supplies both parent and place.
        let under = "record_discovered_work";
        match crate::session_work::carried(rec, args, under, &w.actor)? {
            Err(refused) => return Ok(refused),
            Ok(Some((parent, conversation))) => {
                w.parent = Some(parent);
                w.here = conversation.filter(|c| !c.is_empty());
            }
            Ok(None) => {}
        }
    } else if let Some(refused) = under_refused(args, "record_discovered_work")? {
        return Ok(refused);
    }
    let work = text_arg(args, "work")?;
    if work.is_empty() {
        return Ok(plain_refusal("discovered work needs saying what it is".into()));
    }
    let Some(parent) = w.parent.clone() else {
        return Ok(structured(
            "record_discovered_work",
            "lineage",
            "this execution carries no request, so there is nothing for discovered work to have \
             been discovered under"
                .into(),
            vec![
                "contribute(kind=\"problem\" | \"finding\" | \"proposed-work\", text, evidence) \
                 -- needs no request, and the owner sees it in Contributions"
                    .into(),
                "record_request(conversation, text, authorized_by) for the work you were asked \
                 to do, then record_discovered_work(work, under=<its expectation>)"
                    .into(),
            ],
            Some("nobody needs to: both recoveries are open to this session now".into()),
        ));
    };
    let regarding = match crate::regarding::check_regarding(rec, args.get("regarding"))? {
        Ok(ids) => ids,
        Err(why) => return Ok(plain_refusal(why)),
    };
    let Some(here) = w.here.clone() else {
        return fwd("a grant naming no Conversation");
    };
    let because = match args.get("because") {
        Some(v) if v.truthy() => v.clone(),
        _ => Py::str(&work),
    };
    let parts = vec![pyjson::dict([("type", Py::str("text")), ("text", Py::str(&work))])];
    let turn = say(rec, world, &here, &w.actor, parts, None, &w.wrote, Vec::new())?;
    file_with_package(rec, world, &turn, &parent, &here, &w.actor, &w.wrote)?;
    let exp = act(
        rec,
        world,
        &w.actor,
        EXPECTATION,
        Some(&here),
        Some(&turn),
        None,
        because.clone(),
        Some(&parent),
        Vec::new(),
        pyjson::dict([("expects", Py::str("result"))]),
    )?;
    act(
        rec,
        world,
        &w.actor,
        DISCOVERED,
        Some(&here),
        Some(&turn),
        Some((&grant.execution, &grant.runtime)),
        because,
        Some(&parent),
        vec![Py::str(&exp)],
        Py::Dict(Vec::new()),
    )?;
    // LATER FINDINGS ABOUT EARLIER WORK: a neutral link from the finding's Turn.
    let regards =
        crate::regarding::link_regarding(rec, world, &turn, &regarding, &w.actor, &w.wrote)?;
    let allowed = pursuit_permitted(rec, &exp)?;
    let rendering = rendering(rec, world, &work)?;
    let mut body = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("turn", Py::str(&turn)),
        ("expectation", Py::str(&exp)),
        ("assigned", Py::None),
        ("may_pursue", Py::Bool(allowed)),
    ]);
    if !regards.is_empty() {
        body.set("regards", Py::List(regards.iter().map(Py::str).collect()));
    }
    body.set("note", Py::str(if allowed { MAY_PURSUE_NOTE } else { KEPT_NOTE }));
    body.set("rendering", rendering);
    Ok(Answer { status: 200, body })
}

// -- authority, read from the record in the job ----------------------------------------------------

const AUTHORITY_GRANTED: &str = "authority-granted";
const TURN_SAID: &str = "turn-said";
pub(crate) const DECISION_FORM: &str = "decision-form";
/// `Conversations.LEGACY_AUTHORITY`.
const LEGACY_AUTHORITY: [(&str, &str); 1] = [("delegate", "coordinate")];

fn seq_of(rec: &mut Rec<'_, '_>, id: &str) -> R<Option<i64>> {
    let mut got = None;
    rec.tx.query(SEQ_OF, &[Param::Text(id)], &mut |row| {
        got = row.value(0)?.integer();
        Ok(Flow::Stop)
    })?;
    Ok(got)
}

/// `authority_of(expectation)`: (operations, source).
pub(crate) fn authority_of(rec: &mut Rec<'_, '_>, expectation: &str) -> R<(Vec<String>, Option<String>)> {
    let Some(exp) = rec.act(Some(expectation))? else {
        return Ok((Vec::new(), None));
    };
    let acts: Vec<Act> = rec
        .children(expectation)?
        .into_iter()
        .filter(|a| a.is(AUTHORITY_GRANTED) && a.actor == exp.actor)
        .collect();
    let [a] = acts.as_slice() else {
        return Ok((Vec::new(), None));
    };
    let mut ops: Vec<String> = Vec::new();
    match a.detail_get("operations")? {
        None => {}
        Some(v) if !v.truthy() => {}
        Some(Py::List(items)) => {
            for o in items {
                let Some(o) = o.as_str() else {
                    return fwd("an authority naming an operation that isn't text");
                };
                let o = LEGACY_AUTHORITY
                    .iter()
                    .find(|(old, _)| *old == o)
                    .map_or(o, |(_, new)| *new);
                if !ops.iter().any(|x| x == o) {
                    ops.push(o.to_owned());
                }
            }
        }
        Some(_) => return fwd("an authority whose operations aren't a list"),
    }
    ops.sort();
    let source = match a.detail_get("source")? {
        None | Some(Py::None) => None,
        Some(Py::Str(s)) => Some(s.clone()),
        Some(_) => return fwd("an authority source that isn't text"),
    };
    Ok((ops, source))
}

/// `owner_word(request)` of `authority_in_force`: the owner's latest explicit grant on one of
/// their continuations of this request.
fn owner_word(rec: &mut Rec<'_, '_>, request: &str, owner: &str) -> R<Option<(String, Vec<String>)>> {
    let mut said = None;
    for c in rec.children(request)? {
        if c.is(EXPECTATION) && c.actor.as_deref() == Some(owner) {
            let (ops, source) = authority_of(rec, &c.id)?;
            if source.as_deref() == Some("explicit") {
                said = Some((c.id.clone(), ops));
            }
        }
    }
    Ok(said)
}

/// `Conversations.authority_in_force(expectation)["operations"]`: what the request may organise
/// at the writer's position, the owner's later word on it and on the work above it included.
pub(crate) fn authority_in_force(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
) -> R<Vec<String>> {
    Ok(in_force(rec, expectation)?.0)
}

/// `Conversations.authority_in_force(expectation)` whole, as `brief` answers it: `authority_of`'s
/// answer with the operations in force, `changed_by` and `narrowed_by`.
pub(crate) fn authority_in_force_answer(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Py> {
    let (ops, changed_by, narrowed_by) = in_force(rec, expectation)?;
    let mut out = authority_of_answer(rec, expectation)?;
    out.set("operations", Py::List(ops.iter().map(Py::str).collect()));
    out.set("changed_by", Py::opt_str(changed_by.as_deref()));
    out.set("narrowed_by", Py::opt_str(narrowed_by.as_deref()));
    Ok(out)
}

/// `Conversations.authority_of(expectation)`: the three answers, in Python's keys and order.
fn authority_of_answer(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Py> {
    let empty = |because: &str, unresolved: Option<Vec<String>>| {
        let mut out = pyjson::dict([
            ("operations", Py::List(Vec::new())),
            ("source", Py::None),
            ("origin", Py::None),
            ("act", Py::None),
        ]);
        if let Some(ids) = unresolved {
            out.set("unresolved", Py::List(ids.iter().map(Py::str).collect()));
        }
        out.set("because", Py::str(because));
        out
    };
    let exp = if expectation.is_empty() { None } else { rec.act(Some(expectation))? };
    let Some(exp) = exp else {
        return Ok(empty("this run carries no request", None));
    };
    let acts: Vec<Act> = rec
        .children(expectation)?
        .into_iter()
        .filter(|a| a.is(AUTHORITY_GRANTED) && a.actor == exp.actor)
        .collect();
    let a = match acts.as_slice() {
        [] => {
            return Ok(empty(
                "no organising authority was recorded for this request, so it is ordinary work",
                None,
            ));
        }
        [a] => a,
        many => {
            return Ok(empty(
                "several authority records for one request; which applies is a person's decision",
                Some(many.iter().map(|a| a.id.clone()).collect()),
            ));
        }
    };
    let (ops, source) = authority_of(rec, expectation)?;
    let origin = match a.detail_get("origin")? {
        None | Some(Py::None) => None,
        Some(Py::Str(value)) => Some(value.clone()),
        Some(_) => return fwd("an authority origin that isn't text"),
    };
    let mut legacy: Vec<&str> = Vec::new();
    if let Some(Py::List(items)) = a.detail_get("operations")? {
        for (old, _) in LEGACY_AUTHORITY {
            if items.iter().any(|o| o.as_str() == Some(old)) {
                legacy.push(old);
            }
        }
    }
    legacy.sort_unstable();
    let mut out = pyjson::dict([
        ("operations", Py::List(ops.iter().map(Py::str).collect())),
        ("source", Py::opt_str(source.as_deref())),
        ("origin", Py::opt_str(origin.as_deref())),
        ("act", Py::str(&a.id)),
        ("because", Py::opt_str(a.because.as_deref())),
    ]);
    if !legacy.is_empty() {
        let mut read_as = pyjson::dict([]);
        for old in legacy {
            let new = LEGACY_AUTHORITY.iter().find(|(o, _)| *o == old).map_or(old, |(_, n)| *n);
            read_as.set(old, Py::str(new));
        }
        out.set("read_as", read_as);
    }
    Ok(out)
}

/// What `authority_in_force` computes: the operations in force, and the owner's words that
/// changed (`changed_by`) and narrowed (`narrowed_by`) them.
fn in_force(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
) -> R<(Vec<String>, Option<String>, Option<String>)> {
    let (mut ops, _) = authority_of(rec, expectation)?;
    let mut narrowed_by: Option<String> = None;
    let Some(owner) = owner(rec)? else {
        return Ok((ops, None, None));
    };
    let mut changed_by: Option<String> = None;
    if let Some((id, said)) = owner_word(rec, expectation, &owner)?
        && said != ops
    {
        ops = said;
        changed_by = Some(id);
    }
    let mut seen = vec![expectation.to_owned()];
    let mut cur = rec.act(Some(expectation))?.and_then(|a| a.caused_by);
    while let Some(id) = cur.filter(|c| !c.is_empty() && !seen.contains(c)) {
        if ops.is_empty() {
            break;
        }
        let Some(a) = rec.expectation(Some(&id))? else {
            break;
        };
        seen.push(id.clone());
        let mut said = owner_word(rec, &id, &owner)?;
        let reference = changed_by.clone().unwrap_or_else(|| expectation.to_owned());
        if let Some((sid, _)) = &said {
            let (s, r) = (seq_of(rec, sid)?, seq_of(rec, &reference)?);
            if s.unwrap_or(-1) < r.unwrap_or(-1) {
                said = None;
            }
        }
        if let Some((sid, words)) = said {
            let kept: Vec<String> = ops.iter().filter(|o| words.contains(o)).cloned().collect();
            if kept != ops {
                ops = kept;
                narrowed_by = Some(sid);
            }
        }
        cur = a.caused_by;
    }
    Ok((ops, changed_by, narrowed_by))
}

/// `dispatch.authority_for`: the complete authority statement recorded on a native start.
pub(crate) fn authority_for_start(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Py> {
    let Some(exp) = rec.expectation(Some(expectation))? else {
        return fwd("a native start whose request is not an expectation");
    };
    let grants: Vec<Act> = rec.children(expectation)?.into_iter()
        .filter(|act| act.is(AUTHORITY_GRANTED) && act.actor == exp.actor).collect();
    let (_, source) = authority_of(rec, expectation)?;
    let (origin, granted_by, because, unresolved) = match grants.as_slice() {
        [] => (None, None,
            "no organising authority was recorded for this request, so it is ordinary work".to_owned(),
            Vec::new()),
        [grant] => {
            let origin = match grant.detail_get("origin")? {
                None | Some(Py::None) => None,
                Some(Py::Str(value)) => Some(value.clone()),
                Some(_) => return fwd("an authority origin that isn't text"),
            };
            (origin, Some(grant.id.clone()), grant.because.clone().unwrap_or_default(), Vec::new())
        }
        many => (None, None,
            "several authority records for one request; which applies is a person's decision".to_owned(),
            many.iter().map(|grant| grant.id.clone()).collect()),
    };
    const AUTHORITY: [&str; 9] = ["open_topic", "open_conversation", "summon_participant",
        "propose_material", "respond", "write_source", "coordinate", "initiate_release",
        "submit_job"];
    let current = authority_in_force(rec, expectation)?;
    let organising: Vec<String> = AUTHORITY.iter()
        .filter(|operation| current.iter().any(|held| held == **operation))
        .map(|operation| (*operation).to_owned()).collect();
    let scope = if organising.is_empty() { "worker" } else { "organising" };
    let permitted = mentis_ops::rules::permitted::permitted(Some(scope), Some(&organising));
    let mut out = pyjson::dict([
        ("scope", Py::str(scope)),
        ("permitted", Py::List(permitted.into_iter().map(Py::str).collect())),
        ("organising", Py::List(organising.iter().map(Py::str).collect())),
        ("source", Py::opt_str(source.as_deref())),
        ("origin", Py::opt_str(origin.as_deref())),
        ("granted_by_act", Py::opt_str(granted_by.as_deref())),
        ("because", Py::str(because)),
    ]);
    if !unresolved.is_empty() {
        out.set("unresolved", Py::List(unresolved.iter().map(Py::str).collect()));
    }
    Ok(out)
}

/// The door's admission as `_authority_now` leaves the grant: `permitted(scope, operations)` with
/// the operations the record holds now. Never from the mirror: the owner may have widened or
/// narrowed the work since the grant was minted.
pub(crate) fn admitted(rec: &mut Rec<'_, '_>, grant: &Grant, op: &str) -> R<bool> {
    let (_, held) = permitted_now(
        rec,
        &grant.scope,
        grant.operations.as_deref(),
        grant.expectation.as_deref(),
    )?;
    Ok(held.contains(&op))
}

/// The effective scope and everything [`admitted`] admits, in `permitted`'s order. The scope is
/// the one Python's `_authority_now` puts in a refusal after a later owner word narrows or widens
/// a dispatched request.
pub(crate) fn permitted_now(
    rec: &mut Rec<'_, '_>,
    scope: &str,
    operations: Option<&[String]>,
    expectation: Option<&str>,
) -> R<(String, Vec<&'static str>)> {
    use mentis_ops::rules::permitted::permitted;
    if let Some(exp) = expectation.filter(|e| !e.is_empty())
        && matches!(scope, "organising" | "worker")
    {
        let now = authority_in_force(rec, exp)?;
        if now.as_slice() != operations.unwrap_or_default() {
            let scope = if now.is_empty() { "worker" } else { "organising" };
            return Ok((scope.to_owned(), permitted(Some(scope), Some(&now))));
        }
    }
    Ok((scope.to_owned(), permitted(Some(scope), operations)))
}

/// Open one established Conversation, join its opener, and record where the work went.
fn open_conversation(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    if !admitted(rec, grant, "open_conversation")? {
        return fwd("open_conversation not admitted by the authority in force");
    }
    let w = who(grant)?;
    let Some(name) = args.get("name").and_then(Py::as_str) else {
        return fwd("a Conversation name Python diagnoses");
    };
    let name = name.trim_matches(crate::leases::is_py_space);
    if name.is_empty() {
        return fwd("a blank Conversation name Python diagnoses");
    }
    let about = match args.get("about") {
        None | Some(Py::None) => "",
        Some(Py::Str(about)) => about.as_str(),
        Some(_) => return fwd("a Conversation about value Python diagnoses"),
    };
    let Some((version, _)) = definition(rec, CONVERSATION)? else {
        return fwd("a Brain without the Conversation Kind");
    };
    let conversation = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: conversation.clone(), family: "entry".into(), def_name: Some(CONVERSATION.into()),
        def_version: Some(version), body: pyjson::dict([
            ("name", Py::str(name)), ("about", Py::str(about)),
        ]), attributed_to: w.actor.clone(), written_by: w.wrote.clone(),
        recorded_at: world.now, origin: Some("human".into()), link_from: None, link_to: None,
        link_relation: None, link_relation_version: None,
    })?;
    link(rec, world, &conversation, &conversation, "establishes", "created directly",
        &w.actor, &w.wrote)?;
    link(rec, world, &w.actor, &conversation, "participates-in", "takes part",
        &w.actor, &w.wrote)?;
    act(rec, world, &w.actor, "conversation-opened", Some(&conversation), None,
        Some((&grant.execution, &grant.runtime)), Py::None, w.parent.as_deref(),
        w.here.iter().map(Py::str).collect(), Py::Dict(Vec::new()))?;
    Ok(Answer { status: 200, body: pyjson::dict([
        ("ok", Py::Bool(true)), ("conversation", Py::str(&conversation)),
        ("opened_from", Py::opt_str(w.here.as_deref())),
    ]) })
}

/// Open one established Topic in the grant's Conversation, or in a Conversation this session
/// opened itself (read from the record, never taken from the argument on trust).
fn open_topic(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    if !admitted(rec, grant, "open_topic")? {
        return fwd("open_topic not admitted by the authority in force");
    }
    let w = who(grant)?;
    let conversation = if grant.scope == SESSION_SCOPE {
        let Some(asked) = args.get("conversation").and_then(Py::as_str)
            .map(|s| s.trim_matches(crate::leases::is_py_space))
            .filter(|s| !s.is_empty())
        else {
            return fwd("a session Topic with no Conversation");
        };
        if let Err(refused) = crate::conversation_interactions::check_where(
            rec, grant, Some(asked), true, &w, "open_topic",
        )? {
            return Ok(refused);
        }
        asked.to_owned()
    } else {
        let Some(here) = w.here.clone() else {
            return fwd("a carried Topic with no Conversation");
        };
        here
    };
    let Some(destination) = rec.entry(&conversation)? else {
        return fwd("a Topic destination Python diagnoses");
    };
    if destination.def_name.as_deref() != Some(CONVERSATION) {
        return fwd("a Topic destination Python diagnoses");
    }
    let Some(name) = args.get("name").and_then(Py::as_str) else {
        return fwd("a Topic name Python diagnoses");
    };
    let name = name.trim_matches(crate::leases::is_py_space);
    if name.is_empty() {
        return fwd("a blank Topic name Python diagnoses");
    }
    let about = match args.get("about") {
        None | Some(Py::None) => "",
        Some(Py::Str(about)) => about.as_str(),
        Some(_) => return fwd("a Topic about value Python diagnoses"),
    };
    let Some((version, _)) = definition(rec, "topic")? else {
        return fwd("a Brain without the Topic Kind");
    };
    let topic = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: topic.clone(), family: "entry".into(), def_name: Some("topic".into()),
        def_version: Some(version), body: pyjson::dict([
            ("name", Py::str(name)), ("about", Py::str(about)),
        ]), attributed_to: w.actor.clone(), written_by: w.wrote.clone(),
        recorded_at: world.now, origin: Some("human".into()), link_from: None, link_to: None,
        link_relation: None, link_relation_version: None,
    })?;
    link(rec, world, &topic, &topic, "establishes", "created directly", &w.actor, &w.wrote)?;
    link(rec, world, &topic, &conversation, TOPIC_OF, "organises this conversation",
        &w.actor, &w.wrote)?;
    act(rec, world, &w.actor, "topic-opened", Some(&conversation), None,
        Some((&grant.execution, &grant.runtime)), Py::None, w.parent.as_deref(),
        vec![Py::str(&topic)], Py::Dict(Vec::new()))?;
    Ok(Answer { status: 200, body: pyjson::dict([
        ("ok", Py::Bool(true)), ("topic", Py::str(&topic)),
        ("conversation", Py::str(&conversation)),
    ]) })
}

// -- respond ---------------------------------------------------------------------------------------

const RESPOND_NOTE: &str = "a reply; the expectation is left open because nothing claimed it was met";

/// Whether `text` could hold an outcome block (`completion.inspect`'s fences): it names `outcome`
/// beside a fence. Anything that could is a claim, or an unclaimed block, and Python's.
fn could_claim(text: &str) -> bool {
    (text.contains("```") || text.contains("~~~")) && text.to_lowercase().contains("outcome")
}

/// The `respond` branch, for a reply that claims nothing and writes no choice: the run's identity
/// checked against the record, one answer per run, the reply under the request's own post, its
/// `turn-said`, any decision form of the run waiting for this post attached to it, and
/// `_operate`'s rendering. A claim (`outcome`, `fulfils`, an outcome block) is completion's
/// reconciliation and can start work, so it forwards, decided before anything is written; so does
/// a written choice (`prose_decisions` raises a decision form from it).
fn respond(rec: &mut Rec<'_, '_>, grant: &Grant, args: &Py, world: &mut World<'_>) -> R<Answer> {
    // The door's admission comes first, as Python's door asks it before `_operate`.
    if !admitted(rec, grant, "respond")? {
        // Python words the refusal, with the grant as the owner's word leaves it.
        return fwd("respond, not admitted by the authority in force");
    }
    let w = who(grant)?;
    if let Some(refused) = under_refused(args, "respond")? {
        return Ok(refused);
    }
    // A HAND-STARTED SESSION NAMING NO REQUEST POSTS (D3b): a Turn in a Conversation it may write
    // in, answering nothing.
    let session = grant.scope == SESSION_SCOPE;
    if session && w.parent.is_none() {
        return session_post(rec, grant, args, world, &w);
    }
    // THE RUN COMES FROM THE CHECKED GRANT: its start, this execution's, of the request it
    // carries and that request's Turn, in this Conversation; otherwise Python's identity refusal,
    // nothing written. A SESSION'S IDENTITY IS ITS VERIFIED `under` (`session_work::
    // carried_grant`): the request it carries, with its Turn, in the Conversation the grant now
    // names; it has no run, so no start is asked and no one-answer-per-run rule applies.
    let execution = grant.execution.clone().filter(|e| !e.is_empty());
    let run = grant.run.clone().filter(|r| !r.is_empty());
    let parent = w.parent.clone().filter(|p| !p.is_empty());
    let start = match &run {
        Some(run) => rec.act(Some(run))?,
        None => None,
    };
    let request = match &parent {
        Some(parent) => rec.act(Some(parent))?,
        None => None,
    };
    let here = w.here.clone();
    let identified = match (&start, &execution, &request, &parent) {
        (_, Some(_), Some(request), Some(_)) if session => {
            request.is(EXPECTATION)
                && request.turn.as_deref().is_some_and(|t| !t.is_empty())
                && request.conversation == here
        }
        (Some(start), Some(execution), Some(request), Some(parent)) => {
            start.is("execution-started")
                && start.execution.as_deref() == Some(execution.as_str())
                && start.caused_by.as_deref() == Some(parent.as_str())
                && request.turn.as_deref().is_some_and(|t| !t.is_empty())
                && start.turn == request.turn
                && start.conversation == here
                && request.conversation == here
        }
        _ => false,
    };
    if !identified {
        return Ok(structured(
            "respond",
            "validation",
            "identity-validation: respond needs a server-bound committed execution-started act \
             matching this execution, carried request and request Turn; the grant's run identity \
             is missing or invalid"
                .into(),
            vec!["report this identity-validation failure to the carrier; no answer, claim or \
                  form was written"
                .into()],
            None,
        ));
    }
    let (Some(execution), Some(parent), Some(request)) = (execution, parent, request) else {
        unreachable!("identified above");
    };
    let _ = start;
    let own_turn = request.turn.clone().unwrap_or_default();
    // (A run of no Conversation whose start and request name none either is Python's to answer.)
    let Some(here) = here else {
        return fwd("a run identity in no Conversation");
    };
    // ONE ANSWER PER RUN: an answer of this run after its start, to this request and its Turn.
    let mut after_start = false;
    let runs = match &run {
        Some(_) if !session => rec.of_execution(&execution)?,
        _ => Vec::new(),
    };
    let run = run.unwrap_or_default();
    for a in runs {
        if a.id == run {
            after_start = true;
            continue;
        }
        let is = |k: &str, v: &str| -> R<bool> {
            Ok(matches!(a.detail_get(k)?, Some(Py::Str(s)) if s == v))
        };
        if after_start
            && a.is(TURN_SAID)
            && a.turn.as_deref().is_some_and(|t| !t.is_empty())
            && a.caused_by.as_deref() == Some(&parent)
            && is("run", &run)?
            && is("answers_request", &parent)?
            && is("answers_turn", &own_turn)?
        {
            return Ok(structured(
                "respond",
                "ownership",
                "this run already answered its carried request; a new key or an unkeyed resend \
                 cannot add another answer"
                    .into(),
                vec!["use the accepted answer; an exact keyed replay can return only its \
                      original receipt"
                    .into()],
                None,
            ));
        }
    }
    let parts: Vec<Py> = match args.get("parts") {
        Some(v) if v.truthy() => match v {
            Py::List(items) => items.clone(),
            _ => return fwd("parts that aren't a list"),
        },
        _ => {
            let said = text_arg(args, "text")?;
            if said.is_empty() {
                return Ok(plain_refusal("a response needs something to say".into()));
            }
            vec![pyjson::dict([("type", Py::str("text")), ("text", Py::str(said))])]
        }
    };
    // Every part must be an object naming a non-empty string `type` (`cv.say`). Any part carrying
    // an `adm-` ref is checked by `artifacts.reachable` (`worker.py:8428`); `turn` parts by
    // `inert_refusal`, `object` parts by `objectref.refusal`, `anchor` parts by
    // `anchors.check_parts`, and `text` parts feed claim/choice/rendering checks. Other valid part
    // kinds (`topic`, `conversation`, `acquired`, non-`adm-` `file`/`image`, ...) are stored as
    // given, matching `worker.py:8428-8486`.
    let mut texts: Vec<(usize, String)> = Vec::new();
    let mut anchor_refs: Vec<Py> = Vec::new();
    let mut artifact_refs: Vec<String> = Vec::new();
    let mut cited: Vec<String> = Vec::new();
    let mut objects = false;
    for (i, p) in parts.iter().enumerate() {
        if !p.is_dict() {
            return fwd("a part that isn't an object");
        }
        let named = p.get("ref").cloned().unwrap_or(Py::None);
        // `if ref and str(ref).startswith("adm-")`: an artifact named is reached by its own rule.
        match &named {
            Py::Str(r) if r.starts_with("adm-") => artifact_refs.push(r.clone()),
            v if !v.truthy() => {}
            Py::Str(_) => {}
            _ => return fwd("a part naming something `str()` spells"),
        }
        let Some(kind) = p.get("type").and_then(Py::as_str).filter(|t| !t.is_empty()) else {
            return fwd("a part naming no type");
        };
        match kind {
            "text" => match p.get("text") {
                Some(Py::Str(t)) => texts.push((i, t.clone())),
                _ => return fwd("a text part whose text isn't text"),
            },
            "anchor" => anchor_refs.push(named),
            "object" => objects = true,
            "turn" => match named {
                Py::Str(r) if !r.is_empty() => cited.push(r),
                _ => return fwd("a Turn reference naming nothing"),
            },
            _ => {}
        }
    }
    let Some(last) = parts.len().checked_sub(1) else {
        return fwd("parts that are an empty list");
    };
    // AN OUTCOME CLAIM, if this response makes one (`completion`): only ever about this run's own
    // request. Refused or read before anything is written. A block is read from the LAST part
    // only, where it is text, and where Mentis's own words begin is measured against it.
    let last_text = match texts.last() {
        Some((i, t)) if *i == last => t.clone(),
        _ => String::new(),
    };
    let said = match reply_claim(rec, args, &last_text, last, &w.actor)? {
        Ok(said) => said,
        Err(refused) => return Ok(refused),
    };
    // A SESSION CLAIMS ONLY ITS OWN WORK, by `record_outcome`'s rule: the request this Participant
    // recorded, work it carries, or work the owner granted it. Another session may post under it.
    if session
        && said.claimed.is_some()
        && !(request.actor.as_deref() == Some(w.actor.as_str())
            || crate::session_work::assigned_carrier(rec, &request)?.0.as_deref()
                == Some(w.actor.as_str())
            || crate::session_work::granted(rec, &parent, &w.actor)?)
    {
        return Ok(structured(
            "respond",
            "ownership",
            "a claim is made only by the session participant that recorded this request or took \
             it up"
                .into(),
            vec![
                "respond without `fulfils`/`outcome` to post under it".into(),
                "take_up(expectation) and then claim".into(),
            ],
            None,
        ));
    }
    if said.claimed.as_ref().is_some_and(|c| c.result == "met") {
        // A FOLLOW-UP THIS RUN WAS NOT GIVEN is shown before the work is claimed met, as before
        // a delegation: claimed met, nothing would ever hand it over. Shown once.
        let unseen = crate::mars::recovery::unseen_follow_ups(rec, &request, &execution)?;
        if !unseen.is_empty() {
            let body = show_follow_ups(
                rec,
                world,
                grant,
                &w.actor,
                &parent,
                &unseen,
                "Nothing was posted and the work is not claimed met. Read it, reconcile it, \
                 then respond again.",
            )?;
            return Ok(match body {
                Ok(body) => Answer { status: 200, body },
                Err(raised) => raised,
            });
        }
        // WORK WAITING ON AN UNANSWERED DECISION IS NOT ANSWERED WORK, nor is work waiting for
        // input the owner has not marked ready: marking it met is what makes it unanswerable.
        let (decisions, inputs) = crate::resumption::open_asks(rec, &parent)?;
        // (Work presented for approval asks the decision it waits on.)
        if !decisions.is_empty() && said.claimed.as_ref().is_none_or(|c| c.approval.is_none()) {
            return Ok(plain_refusal(format!(
                "this work is waiting on a decision you asked for and nobody has answered yet \
                 ({}), so it cannot be recorded as answered. Marking it met is what stops the \
                 answer continuing it: nothing withdraws that, and the paths that carry work on \
                 from an answer pass over work already claimed done. Respond WITHOUT `fulfils` \
                 to say where things stand and leave the request open.",
                decisions.join(", ")
            )));
        }
        if !inputs.is_empty() {
            return Ok(plain_refusal(format!(
                "this work is waiting for input you asked for and the owner has not marked it \
                 ready yet ({}), so it cannot be recorded as answered: marking it met is what \
                 stops their Done resuming it. Respond WITHOUT `fulfils` to say where things \
                 stand and leave the request open.",
                inputs.join(", ")
            )));
        }
    }
    // A REPLY IS NOT A WAY TO REACH BYTES: an artifact part names only what this execution may
    // read itself (`artifacts.reachable`), in Python's words.
    for r in &artifact_refs {
        let why = match crate::artifacts::reachable(rec, grant, r)? {
            Ok(why) => why,
            Err(why_not) => {
                return Ok(plain_refusal(format!(
                    "{} is not reachable by this execution ({why_not}), so a reply cannot carry it",
                    repr(r)?
                )));
            }
        };
        // Deleted material the Caretaker reads, marked, is not passed on unmarked.
        if let Some(gone) = crate::artifacts::deleted_handoff(rec, &why, r)? {
            return Ok(plain_refusal(format!(
                "{} cannot be carried by a reply: {gone}",
                repr(r)?
            )));
        }
    }
    // A Turn a part cites is new use of it: forwarded wherever `inert_refusal` might refuse it.
    for r in &cited {
        if !crate::delegate::usable(rec, r)? {
            return fwd("a cited Turn that is deleted or not material (inert_refusal)");
        }
    }
    // `results` name what answers the request, chosen by this caller, now, as support: nothing
    // new is built on deleted material (`inert_refusal`, whose words are Python's). Kept with a
    // claim, which reconciliation reads; a reply that claims nothing says nothing with them.
    let mut results: Vec<String> = Vec::new();
    match args.get("results") {
        None => {}
        Some(v) if !v.truthy() => {}
        Some(Py::List(items)) => {
            for item in items {
                match item {
                    Py::Str(result) if !result.is_empty() => results.push(result.clone()),
                    v if !v.truthy() => {}
                    _ => return fwd("a result `str()` would spell"),
                }
            }
        }
        Some(_) => return fwd("results that aren't a list"),
    }
    for result in &results {
        if !crate::delegate::usable(rec, result)? {
            return fwd("a result that is deleted, or is not held material (inert_refusal)");
        }
    }
    // `{**parts[-1], "text": rendered}`: the part as given, its text replaced where it stands.
    let mut parts = parts;
    if said.spans.is_some()
        && let Some((_, text)) = texts.last_mut()
    {
        parts[last].set("text", Py::str(&said.text));
        *text = said.text.clone();
    }
    // AN OBJECT REFERENCE, by the rule the owner's door asks (`objectref.refusal`): a post that
    // stands, the object at the version named, by the same key. It names; it reaches nothing.
    if objects
        && let Some(refused) = crate::objectref::refusal(rec, &parts, world.exact)?
    {
        let (Some(part), Some(error)) = (
            refused.get("part").and_then(|p| match p { Py::Int(n) => Some(n.clone()), _ => None }),
            refused.get("error").and_then(Py::as_str),
        ) else {
            return fwd("an object refusal without words");
        };
        return Ok(plain_refusal(format!(
            "this reply cannot carry that object reference (part {part}): {error}"
        )));
    }
    let indexed: Vec<(usize, &str)> = texts.iter().map(|(i, t)| (*i, t.as_str())).collect();
    if let Some(refused) = crate::thread_placement::refuse_answer_placement(
        rec,
        args,
        &parent,
        Some(&own_turn),
        &w.actor,
    )? {
        return Ok(refused);
    }
    // AN ANCHORED ANSWER answers a passage of the request's own Turn (`anchors.check_parts`).
    if !anchor_refs.is_empty() {
        let anchored: Vec<Py> = anchor_refs
            .iter()
            .map(|named| {
                pyjson::dict([("type", Py::str("anchor")), ("ref", named.clone())])
            })
            .collect();
        if let Some(refused) =
            crate::anchors::check_parts(rec, &here, &anchored, Some(&own_turn))?
        {
            // `NotPermitted` words a structured refusal as its error alone.
            let Some(why) = refused.get("error").and_then(Py::as_str) else {
                return fwd("an anchor refusal without words");
            };
            return Ok(plain_refusal(format!("this reply cannot carry that anchor: {why}")));
        }
    }
    // WHAT THE REPLY WRITES AS A CHOICE, OR ENDS ASKING LEAVE FOR (`prose_decisions`): read of
    // the Turn as posted (a claim's block is replaced by its line first), and before anything is
    // written, so a text the native reader can't read forwards whole.
    let written: Vec<&str> = texts.iter().map(|(_, t)| t.as_str()).collect();
    let Ok(questions) = mentis_ops::choices::questions_in(&written) else {
        return fwd("a reply whose written choices only Python reads (prose_decisions)");
    };
    let turn = {
        let (now, new_id) = (world.now, &mut *world.new_id);
        say_written(
            rec,
            now,
            new_id,
            &here,
            &w.actor,
            parts,
            Some(&own_turn),
            &w.wrote,
            Vec::new(),
            !artifact_refs.is_empty(),
            true,
        )?
    };
    let mut said_detail = pyjson::dict([
        ("run", if session { Py::None } else { Py::str(&run) }),
        ("answers_request", Py::str(&parent)),
        ("answers_turn", Py::str(&own_turn)),
    ]);
    if let Some(unclaimed) = &said.unclaimed {
        said_detail.set("outcome_unclaimed", unclaimed.clone());
    }
    // Which characters of this reply the caller wrote, where Mentis added its claim rendering.
    if let Some((said_span, appended)) = &said.spans {
        said_detail.set("said_span", said_span.clone());
        said_detail.set("appended", Py::List(vec![appended.clone()]));
    }
    let said_act = act(
        rec,
        world,
        &w.actor,
        TURN_SAID,
        Some(&here),
        Some(&turn),
        Some((&grant.execution, &None)),
        Py::str("this execution's answer to the request it carries"),
        Some(&parent),
        Vec::new(),
        said_detail,
    )?;
    // THIS IS THE RUN'S ANSWER POST, so a decision form it asked with no `on` goes on it now.
    let attached =
        attach_pending_forms(rec, world.now, &mut *world.new_id, &execution, &turn, &w.actor)?;
    let rendering = rendering_of_parts(rec, world, &indexed)?;
    let mut body = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("turn", Py::str(&turn)),
        ("expectation", Py::str(&parent)),
        ("said_act", Py::str(said_act)),
    ]);
    if !attached.is_empty() {
        body.set(
            "decision_forms",
            Py::List(attached.iter().map(Py::str).collect()),
        );
    }
    if let Some(claimed) = &said.claimed {
        claim_with_reply(
            rec, world, grant, args, claimed, &results, &request, &w.actor, &execution, &here,
            &turn, &mut body,
        )?;
    } else if let Some(unclaimed) = &said.unclaimed {
        let why = unclaimed.get("why").and_then(Py::as_str).unwrap_or_default().to_owned();
        body.set("outcome_unclaimed", unclaimed.clone());
        body.set(
            "note",
            Py::str(format!(
                "a reply, posted as written; it claims no outcome because {why}. The \
                 expectation is left open; to claim, end a reply with a valid outcome block or \
                 pass `outcome`"
            )),
        );
    } else {
        body.set("note", Py::str(RESPOND_NOTE));
    }
    // A CHOICE FOR THE OWNER IS ASKED, as a decision form on the reply, where the run has asked
    // none of its own (`raise_from_reply`), after the reply and its claim; the rendering says so,
    // or warns of a choice written and not asked (`render_check.with_choices`).
    let raised = crate::mars::run_reply::raised_decision(rec, &execution)?;
    let asked = if raised
        || questions.is_empty()
        || questions.len() > crate::mars::run_reply::QUESTIONS_MAX
    {
        None
    } else {
        let asking = ActRecord {
            actor: w.actor.clone(),
            caused_by: Some(parent.clone()),
            execution: grant.execution.clone(),
            runtime: grant.runtime.clone(),
            ..ActRecord::default()
        };
        let now = world.now;
        crate::mars::run_reply::write_form(
            rec,
            &asking,
            &turn,
            &questions,
            &mut || now,
            &mut *world.new_id,
        )?
    };
    let rendering =
        render_report::with_choices_of_parts(rendering, &indexed, raised, asked.as_deref());
    body.set("rendering", rendering);
    if let Some(form) = asked {
        body.set("asked_as_decision_form", Py::str(form));
    }
    Ok(Answer { status: 200, body })
}

/// `worker._carried_parts`: the content parts a session writes outside answering work (a post, a
/// recorded request), checked as `respond` checks a reply's before anything is written. The part
/// is written as given, naming the same `adm-` it was held as. `Err` the refusal, in Python's
/// words; a Turn part, or an object part where the engine's readings aren't here, forwards.
pub(crate) fn carried_parts(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    parts: &Py,
    what: &str,
    anchored: bool,
    exact: Option<&crate::objectref::Readings>,
) -> R<Result<Vec<Py>, Answer>> {
    let items = match parts {
        Py::List(items) if !items.is_empty() => items.clone(),
        _ => {
            return Ok(Err(plain_refusal(format!(
                "{what}'s `parts` is a list of content parts"
            ))));
        }
    };
    let mut cited: Vec<String> = Vec::new();
    for (i, p) in items.iter().enumerate() {
        let kind = match p.get("type") {
            Some(Py::Str(t)) if p.is_dict() && !t.is_empty() => t.clone(),
            _ => {
                return Ok(Err(plain_refusal(format!(
                    "every content part names its type (\"text\", \"file\", ...); part {i} does \
                     not"
                ))));
            }
        };
        if kind == "anchor" && !anchored {
            return Ok(Err(plain_refusal(format!(
                "{what} replies to no post, so it cannot carry an anchor (part {i})"
            ))));
        }
        match p.get("ref") {
            Some(Py::Str(r)) if r.starts_with("adm-") => {
                let why = match crate::artifacts::reachable(rec, grant, r)? {
                    Ok(why) => why,
                    Err(why_not) => {
                        return Ok(Err(plain_refusal(format!(
                            "{} is not reachable by this session ({why_not}), so {what} cannot \
                             carry it",
                            repr(r)?
                        ))));
                    }
                };
                if let Some(gone) = crate::artifacts::deleted_handoff(rec, &why, r)? {
                    return Ok(Err(plain_refusal(format!(
                        "{} cannot be carried by {what}: {gone}",
                        repr(r)?
                    ))));
                }
            }
            Some(Py::Str(r)) if kind == "turn" && !r.is_empty() => cited.push(r.clone()),
            Some(Py::Str(_)) | None => {}
            Some(v) if !v.truthy() => {}
            Some(_) => return fwd("a part naming something `str()` spells"),
        }
    }
    // A Turn a part cites is new use of it: forwarded wherever `inert_refusal` might refuse it.
    for r in &cited {
        if !crate::delegate::usable(rec, r)? {
            return fwd("a cited Turn that is deleted or not material (inert_refusal)");
        }
    }
    if items.iter().any(crate::objectref::is_object) {
        let Some(exact) = exact else {
            return fwd("an object reference the engine hasn't read for this call");
        };
        if let Some(refused) = crate::objectref::refusal(rec, &items, Some(exact))? {
            let (Some(part), Some(error)) = (
                refused.get("part").and_then(|p| match p { Py::Int(n) => Some(n.clone()), _ => None }),
                refused.get("error").and_then(Py::as_str),
            ) else {
                return fwd("an object refusal without words");
            };
            return Ok(Err(plain_refusal(format!(
                "{what} cannot carry that object reference (part {part}): {error}"
            ))));
        }
    }
    Ok(Ok(items))
}

/// `worker._post_as_session`: `respond` by a hand-started session naming no request -- a Turn in
/// `conversation` (a Conversation of this record, where `record_request` may write) as the
/// session's Participant, replying to `reply_to` when that names a post there. It answers nothing:
/// a claim is refused, and the act it records is the owner's post's `turn-said`, caused by nothing.
fn session_post(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
    w: &Who,
) -> R<Answer> {
    // `_named_conversation`.
    let asked = spelled_arg(args, "conversation")?;
    if asked.is_empty() || !crate::session_work::is_kind(rec, &asked, "conversation")? {
        return Ok(plain_refusal(format!(
            "{} is not a Conversation in this record",
            repr(&asked)?
        )));
    }
    let claims: Vec<&str> = ["fulfils", "outcome", "results", "result_kind"]
        .into_iter()
        .filter(|k| args.get(k).is_some_and(|v| v.truthy() || matches!(v, Py::Dict(_))))
        .collect();
    if !claims.is_empty() {
        return Ok(structured(
            "respond",
            "lineage",
            format!(
                "{} claim(s) an answer to a request, and this post names none in `under`; a post \
                 answers nothing",
                claims.join(", ")
            ),
            vec![
                "respond(conversation, text) without them to post".into(),
                "respond(..., under=<a request you carry>) to answer that request".into(),
                "record_outcome(expectation, ...) to close a request you recorded".into(),
            ],
            None,
        ));
    }
    let reply_to = Some(spelled_arg(args, "reply_to")?).filter(|r| !r.is_empty());
    if let Some(r) = &reply_to
        && crate::thread_placement::conversation_of(rec, r)?.as_deref() != Some(asked.as_str())
    {
        return Ok(plain_refusal(format!(
            "{} is not a post in {}, so this post cannot reply to it",
            repr(r)?,
            repr(&asked)?
        )));
    }
    let given = match args.get("parts") {
        Some(v) if v.truthy() => v.clone(),
        _ => {
            let said = text_arg(args, "text")?;
            if said.is_empty() {
                return Ok(plain_refusal("a post needs something to say".into()));
            }
            Py::List(vec![pyjson::dict([("type", Py::str("text")), ("text", Py::str(said))])])
        }
    };
    let parts = match carried_parts(rec, grant, &given, "a post", reply_to.is_some(), world.exact)? {
        Ok(parts) => parts,
        Err(refused) => return Ok(refused),
    };
    // `say`'s own anchor rule, asked before it writes (`anchors.check_parts`).
    if parts.iter().any(|p| p.get("type").and_then(Py::as_str) == Some("anchor"))
        && let Some(refused) = crate::anchors::check_parts(rec, &asked, &parts, reply_to.as_deref())?
    {
        let Some(why) = refused.get("error").and_then(Py::as_str) else {
            return fwd("an anchor refusal without words");
        };
        return Ok(plain_refusal(format!("this post cannot be written: {why}")));
    }
    let mut texts: Vec<(usize, String)> = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        if p.get("type").and_then(Py::as_str) == Some("text") {
            match p.get("text") {
                Some(Py::Str(t)) => texts.push((i, t.clone())),
                _ => return fwd("a text part whose text isn't text"),
            }
        }
    }
    // `say`'s own refusals, asked before it writes: the Conversation in Trash or deleted (409, as
    // `record_request` answers it), then a later version of one (`versions.Refused`, in this
    // post's words).
    if let Some(refused) = crate::session_work::not_writable(rec, &asked)? {
        return Ok(refused);
    }
    if let Some(refused) = crate::session_work::a_version(rec, &asked)? {
        let Some(why) = refused.body.get("error").and_then(Py::as_str) else {
            return fwd("a version refusal without words");
        };
        return Ok(plain_refusal(format!("this post cannot be written: {why}")));
    }
    let turn = {
        let (now, new_id) = (world.now, &mut *world.new_id);
        say_written(
            rec,
            now,
            new_id,
            &asked,
            &w.actor,
            parts,
            reply_to.as_deref(),
            &w.wrote,
            Vec::new(),
            false,
            true,
        )?
    };
    let said_act = act(
        rec,
        world,
        &w.actor,
        TURN_SAID,
        Some(&asked),
        Some(&turn),
        Some((&grant.execution, &None)),
        Py::str("a hand-started session's post; it answers nothing"),
        None,
        Vec::new(),
        Py::None,
    )?;
    let indexed: Vec<(usize, &str)> = texts.iter().map(|(i, t)| (*i, t.as_str())).collect();
    let rendering = rendering_of_parts(rec, world, &indexed)?;
    let raised = grant
        .execution
        .as_deref()
        .map(|e| crate::mars::run_reply::raised_decision(rec, e))
        .transpose()?
        .unwrap_or(false);
    let rendering = render_report::with_choices_of_parts(rendering, &indexed, raised, None);
    let mut body = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("turn", Py::str(&turn)),
        ("conversation", Py::str(&asked)),
        ("said_act", Py::str(said_act)),
    ]);
    if let Some(r) = &reply_to {
        body.set("reply_to", Py::str(r));
    }
    body.set(
        "note",
        Py::str("posted as your Participant; it answers no request and claims nothing"),
    );
    body.set("rendering", rendering);
    Ok(Answer { status: 200, body })
}

/// `attach_pending_forms`: every decision form this execution asked with no `on`, and that is on
/// no post yet, goes on `turn`, once: a form already on a post is never moved.
pub(crate) fn attach_pending_forms(
    rec: &mut Rec<'_, '_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    execution: &str,
    turn: &str,
    actor: &str,
) -> R<Vec<String>> {
    let mut made = Vec::new();
    for a in rec.of_execution(execution)? {
        if !a.is(DECISION_FORM) || a.turn.as_deref().is_some_and(|t| !t.is_empty()) {
            continue;
        }
        let already = rec.children(&a.id)?.into_iter().any(|c| {
            c.is(DECISION_FORM_ATTACHED) && c.turn.as_deref().is_some_and(|t| !t.is_empty())
        });
        if already {
            continue;
        }
        let conversation = crate::thread_placement::conversation_of(rec, turn)?;
        act_at(
            rec,
            now,
            new_id,
            actor,
            DECISION_FORM_ATTACHED,
            conversation.as_deref(),
            Some(turn),
            Some((&Some(execution.to_owned()), &None)),
            Py::str("the run that asked it wrote its answer post"),
            Some(&a.id),
            Vec::new(),
            pyjson::dict([("form", Py::str(&a.id)), ("post", Py::str(turn))]),
        )?;
        made.push(a.id);
    }
    Ok(made)
}

/// `worker.SESSION_UNDER`: what a hand-started session may call with `under` (and the carried ops,
/// `session_work::SESSION_CARRIED_UNDER`).
const SESSION_UNDER: [&str; 9] = [
    "delegate",
    "summon_participant",
    "attach_follow_up",
    "change_workflow",
    "resume_intake",
    "write_source",
    "record_discovered_work",
    "take_up",
    "contribute",
];

/// `_operation`'s `under` check, before any op's branch: it names carried work only for a
/// hand-started session, and only for the ops that take it. `None` where the op goes on (and
/// reads `under` itself). An organising op the authority doesn't admit goes on too: it forwards,
/// and Python's door words that refusal first.
fn under_misused(rec: &mut Rec<'_, '_>, op: &str, grant: &Grant, args: &Py) -> R<Option<Answer>> {
    if text_arg(args, "under")?.is_empty() {
        return Ok(None);
    }
    let session = grant.scope == SESSION_SCOPE;
    if session
        && (SESSION_UNDER.contains(&op) || crate::session_work::SESSION_CARRIED_UNDER.contains(&op))
    {
        return Ok(None);
    }
    who(grant)?;
    if admits_in_job(op) && !admitted(rec, grant, op)? {
        return Ok(None);
    }
    if !session {
        return under_refused(args, op);
    }
    Ok(Some(structured(
        op,
        "lineage",
        format!("`under` is not taken by {op}"),
        vec![format!("call {op} without `under`")],
        None,
    )))
}

fn run(rec: &mut Rec<'_, '_>, op: &str, grant: &Grant, args: &Py, world: &mut World<'_>) -> R<Answer> {
    if let Some(refused) = under_misused(rec, op, grant, args)? {
        return Ok(refused);
    }
    // A SESSION'S CARRIED CALL READS AS A RUN'S (D3a): its `under`, once verified, is the grant's
    // carried request for everything below (`session_work::carried_grant`).
    let carrying = match crate::session_work::carried_grant(rec, grant, op, args)? {
        Ok(carrying) => carrying,
        Err(refused) => return Ok(refused),
    };
    let (grant, args) = match &carrying {
        Some((g, a)) => (g, a),
        None => (grant, args),
    };
    match op {
        "record_discovered_work" => record_discovered_work(rec, grant, args, world),
        "respond" => respond(rec, grant, args, world),
        "request_decision" => crate::decisions::request_decision(rec, grant, args, world),
        "withdraw_decision" => crate::withdraw_decision::withdraw_decision(rec, grant, args, world),
        "contribute" => crate::contribute::contribute(rec, grant, args, world),
        "record_material" => crate::ladder_writes::record_material(rec, grant, args, world),
        "challenge" => crate::ladder_writes::challenge(rec, grant, args, world),
        "withdraw_challenge" => crate::ladder_writes::withdraw(rec, grant, args, world),
        "record_request" => crate::session_work::record_request(rec, grant, args, world),
        "take_up" => crate::session_work::take_up(rec, grant, args, world),
        "request_input" => crate::inputs::request_input(rec, grant, args, world),
        "record_outcome" => crate::outcomes::record_outcome(rec, grant, args, world),
        "propose_suitability" => {
            crate::suitability_writes::propose_suitability(rec, grant, args, world)
        }
        "propose_material" => crate::ladder_writes::propose_material(rec, grant, args, world),
        "request_adoption" => crate::ladder_writes::request_adoption(rec, grant, args, world),
        "propose_revision" => crate::ladder_writes::request_adoption(rec, grant, args, world),
        "open_conversation" => open_conversation(rec, grant, args, world),
        "open_topic" => open_topic(rec, grant, args, world),
        "record_verdict" => crate::review_writes::record_verdict(rec, grant, args, world),
        "summon_participant" => crate::summon_participant::summon_participant(rec, grant, args, world),
        "attach_follow_up" => crate::follow_ups::attach_follow_up(rec, grant, args, world),
        "change_workflow" => crate::change_workflow::change_workflow(rec, grant, args, world),
        "transfer_coordination" => {
            crate::coordination::transfer_coordination(rec, grant, args, world)
        }
        "coordinate_work" => crate::dependency::coordinate_work(rec, grant, args, world),
        "anchor" => crate::conversation_interactions::anchor(rec, grant, args, world),
        "react" => crate::conversation_interactions::react(rec, grant, args, world),
        "deep_dive" => crate::conversation_interactions::deep_dive(rec, grant, args, world),
        "arm_detached" => crate::detached::arm_detached(rec, grant, args, world),
        "submit_job" => crate::jobs::submit_job(rec, grant, args, world),
        "await_work" => crate::waits::await_work(rec, grant, args, world),
        "delegate" => crate::delegate::delegate(rec, grant, args, world),
        "resume_intake" => crate::resume_intake::resume_intake(rec, grant, args, world),
        "answer" => crate::fills::answer(rec, grant, args, world),
        "timer" => crate::fills::timer(rec, grant, args, world),
        _ => fwd("not a Turn op this answers"),
    }
}

/// One Turn op, decided inside one writer job and the op key's transaction
/// (`opkeys::keyed`: the key's look, the op, its render check and the key's act). A forward leaves
/// nothing written: the job rolls back, whatever it had appended.
fn decide(
    tx: &mut Txn<'_>,
    op: &str,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> Result<Result<Answer, Forward>, WriteError> {
    if !args.is_dict() || !MOVED.contains(&op) {
        return Ok(Err(Forward("not a Turn op this answers")));
    }
    let session = grant.scope == SESSION_SCOPE;
    let magnet = crate::magnet_scope::parsed(&grant.scope).is_some();
    if !matches!(grant.scope.as_str(), "worker" | "organising")
        && !(session && SESSION_SERVED.contains(&op))
        && !(magnet && MAGNET_SERVED.contains(&op))
    {
        return Ok(Err(Forward("a scope whose reach is Python's")));
    }
    // A HAND-STARTED SESSION'S CALL says its claimed host and who authorized it on every act it
    // writes, the key's own included, and is refused for a malformed `authorized_by` before the
    // key is asked (the route's `_session_annotations` around `keyed`).
    let annotation = if session {
        match session_annotation(grant, args, op) {
            Ok(Ok(an)) => an,
            Ok(Err(refused)) => return Ok(Ok(refused)),
            Err(Stop::Forward(f)) => return Ok(Err(Forward(f))),
            Err(Stop::Write(e)) => return Err(e),
        }
    } else {
        None
    };
    let key_extra = annotation
        .as_ref()
        .filter(|an| {
            let owner = grant.participant.as_deref().or(grant.execution.as_deref());
            owner.is_some_and(|o| an.applies(o, grant.execution.as_deref()))
        })
        .map(|an| Py::Dict(an.extra.clone()));
    let now = world.now;
    let (window, bundle) = (world.window, world.bundle);
    let (report_at, token, offers, exact, job_nodes) =
        (world.report_at, world.token, world.offers, world.exact, world.job_nodes);
    let ids = std::cell::RefCell::new(&mut *world.new_id);
    let mut forwarded: Option<Forward> = None;
    let mut status = 200;
    let owner = grant
        .participant
        .clone()
        .or_else(|| grant.execution.clone())
        .unwrap_or_default();
    let call = Call {
        owner: &owner,
        op,
        args,
        execution: grant.execution.as_deref(),
        runtime: grant.runtime.as_deref(),
        at: now,
        extra: key_extra.as_ref(),
    };
    // The Brain, for what an op reads beside the record (a held artifact's bytes).
    let root = window.root();
    let mut after: Option<(String, String)> = None;
    let mut rendered_after: Option<String> = None;
    let mut unwritten: Option<Answer> = None;
    let got = opkeys::keyed(tx, &call, &mut || (ids.borrow_mut())("opr"), |tx, plain| {
        let mut next = |p: &str| (ids.borrow_mut())(p);
        let mut inner = World {
            now,
            new_id: &mut next,
            window,
            bundle,
            report_at,
            token,
            offers,
            exact,
            job_nodes,
        };
        // A MAGNET-SCOPED CALL IS CONFINED FIRST, inside the key's transaction and after its look
        // (`_operation`'s `_magnet_confined`, run by `keyed`): a resend of a recorded write replays
        // whatever the confinement would now say, and a refusal records nothing.
        if magnet {
            let granted = crate::magnet_scope::Granted {
                scope: &grant.scope,
                expectation: grant.expectation.as_deref(),
                run: grant.run.as_deref(),
                participant: grant.participant.as_deref(),
                execution: grant.execution.as_deref(),
                runtime: grant.runtime.as_deref(),
            };
            let mut stamp = crate::magnet_scope::Stamp {
                now,
                new_id: &mut *inner.new_id,
            };
            match crate::magnet_scope::decide(tx, root, &granted, &mut stamp, op, plain)? {
                crate::magnet_scope::Decision::Allowed => {}
                crate::magnet_scope::Decision::Refused(why) => {
                    let refused = crate::leases::structured_with_message(
                        op,
                        "place",
                        why.clone(),
                        crate::magnet_scope::RECOVERY.iter().map(|r| (*r).to_owned()).collect(),
                        Some(crate::magnet_scope::WHO.to_owned()),
                        why,
                    );
                    status = refused.status;
                    return Ok(Err(refused.body));
                }
                crate::magnet_scope::Decision::Python(why) => {
                    forwarded = Some(Forward(why));
                    return Err(WriteError::Refused {
                        detail: "forwarded to Python".into(),
                    });
                }
            }
        }
        let mut rec = Rec::new(tx, root);
        rec.annotation = annotation.clone();
        rec.objects = inner.exact.cloned();
        let ran = run(&mut rec, op, grant, plain, &mut inner);
        after = rec.after.take();
        rendered_after = rec.rendered_after.take();
        // A raise outside the op's own transaction rolls back only inside a keyed one.
        let refused = rec.refused
            || (rec.raised && matches!(opkeys::key_of(args), Ok(Some(_))));
        match ran {
            Err(Stop::Forward(f)) => {
                forwarded = Some(Forward(f));
                Err(WriteError::Refused {
                    detail: "forwarded to Python".into(),
                })
            }
            // The erasure guard's refusal: Python says it in its own 409 words.
            Err(Stop::Write(WriteError::NotWritable { .. })) => {
                forwarded = Some(Forward("a Conversation in Trash or deleted"));
                Err(WriteError::Refused {
                    detail: "forwarded to Python".into(),
                })
            }
            Err(Stop::Write(e)) => Err(e),
            Ok(a) if refused => {
                unwritten = Some(a);
                Err(WriteError::Refused {
                    detail: "refused after writing".into(),
                })
            }
            Ok(a) if a.status == 200 => Ok(Ok(a.body)),
            Ok(a) => {
                status = a.status;
                Ok(Err(a.body))
            }
        }
    });
    if let Some(f) = forwarded {
        return Ok(Err(f));
    }
    if let Some(answer) = unwritten {
        return Err(crate::leases::refused_unwritten(&answer));
    }
    let got = got?;
    // WHAT AN OP ANSWERS AFTER ITS KEY (`record_outcome`): the learning hook and the Turn's
    // rendering, read in the same transaction, never part of what a resend is answered with.
    if let (Keyed::Ran(body), Some((expectation, text))) = (&got, after) {
        let mut body = body.clone();
        let mut rec = Rec::new(tx, root);
        // The evaluation's acts carry the session's annotation, as everything `_operation` writes.
        rec.annotation = annotation.clone();
        let mut next = |p: &str| (ids.borrow_mut())(p);
        let learned = crate::learning::after_outcome(
            &mut rec,
            &expectation,
            grant.execution.as_deref(),
            now,
            &mut next,
        );
        // Python's hook owns a separate transaction, so a failure in it cannot undo the outcome.
        // This one shares the outcome's: a write the evaluation could not make is therefore not
        // allowed to fail the outcome here -- nothing is written and Python records both.
        let learned = match learned {
            Err(Stop::Write(e)) => {
                eprintln!("the learning hook after record_outcome could not write ({e}); Python's");
                return Ok(Err(Forward("the learning hook's write failed")));
            }
            other => other,
        };
        let tail = learned.and_then(|mut learned| {
            // `{k: v for k, v in learned.items() if k != "dispatches"}`, and the dispatches beside.
            let dispatches = crate::turns::take_dispatches_raw(&mut learned);
            body.set("learning", learned);
            // What the route hands the native dispatcher (`dispatch_soon`): the request, no
            // `work-resumed` hand-off, and what the hook says of it (`_handoff_body`).
            if let Some(Py::List(d)) = dispatches.as_ref().filter(|d| d.truthy()) {
                let handed = d.iter().map(handoff_body).collect();
                body.set("dispatches", Py::List(handed));
            }
            rendering(&mut rec, world, &text)
        });
        return match tail {
            Ok(r) => {
                body.set("rendering", r);
                Ok(Ok(Answer { status: 200, body }))
            }
            Err(Stop::Forward(f)) => Ok(Err(Forward(f))),
            Err(Stop::Write(e)) => Err(e),
        };
    }
    // THE RENDER CHECK OF A TURN WRITTEN BY AN OP THAT KEYS ITS OWN WRITE (`delegate`): read in
    // the same transaction, after the key, and never part of what a resend is answered with.
    if let (Keyed::Ran(body), Some(text)) = (&got, rendered_after) {
        let mut body = body.clone();
        let mut rec = Rec::new(tx, root);
        return match rendering(&mut rec, world, &text) {
            Ok(r) => {
                body.set("rendering", r);
                Ok(Ok(Answer { status: 200, body }))
            }
            Err(Stop::Forward(f)) => Ok(Err(Forward(f))),
            Err(Stop::Write(e)) => Err(e),
        };
    }
    match got {
        Keyed::Ran(body) | Keyed::Replayed(body) => Ok(Ok(Answer { status: 200, body })),
        Keyed::OpRefused(body) => Ok(Ok(Answer { status, body })),
        Keyed::Refused(r) => Ok(Ok(structured(
            r.op.as_deref().unwrap_or(op),
            "validation",
            r.why,
            r.recovery,
            None,
        ))),
    }
}

/// One Turn op as the door answers it: the writer job. **A forward is the job's error**
/// (`leases::rolled_back`), so the transaction rolls back whatever the op had appended before it
/// found the reason (a render check only Python words is found after the Turn is written).
pub fn job(
    tx: &mut Txn<'_>,
    op: &str,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> Result<Answer, WriteError> {
    crate::leases::rolled_back(decide(tx, op, grant, args, world))
}

pub use crate::leases::{forwarded, unwritten};

/// One start an op asked the door for once its write is durable.
#[derive(Clone, Debug, PartialEq)]
pub struct Dispatch {
    /// The request to run.
    pub expectation: String,
    /// Its `work-resumed` hand-off, when the op resumed work rather than made it.
    pub resumed_from: Option<String>,
    /// The request of the run that made it, for a delegated child: child work of a run this
    /// server carries starts while it drains.
    pub child_of: Option<String>,
    /// Why it is started and in whose words, where the op says either.
    pub said: crate::mars::handoff::CallerSaid,
}

/// What the door starts after an op's write is durable (`web._routes`: `out.pop("dispatches")`
/// and `out.pop("dispatch")`), taken out of the answer. Never part of what the caller is
/// answered, and never kept for a resend (`opkeys`' `NOT_REPLAYED`).
pub fn take_dispatches(body: &mut Py) -> Vec<Dispatch> {
    let Py::Dict(items) = body else {
        return Vec::new();
    };
    let Some(at) = items.iter().position(|(key, _)| key == "dispatches") else {
        return Vec::new();
    };
    let (_, asked) = items.remove(at);
    let text = |one: &Py, name: &str| one.get(name).and_then(Py::as_str).map(str::to_owned);
    asked
        .as_list()
        .unwrap_or(&[])
        .iter()
        .filter_map(|one| {
            Some(Dispatch {
                expectation: text(one, "expectation")?,
                resumed_from: text(one, "resumed_from"),
                child_of: text(one, "child_of"),
                said: crate::mars::handoff::CallerSaid {
                    because: text(one, "because"),
                    work: text(one, "work"),
                    question: text(one, "question"),
                    deadline_s: one.get("deadline_s").filter(|said| **said != Py::None).cloned(),
                },
            })
        })
        .collect()
}

/// `dispatch._HANDOFF_MOST`: the most the native hand-off takes.
const HANDOFF_MOST: usize = 1024 * 1024;

/// `dispatch._handoff_body(expectation, None, said)` of one `dispatch_soon(**kw)`: the request,
/// no `work-resumed` hand-off, the caller's `because`/`work`/`question` where each is a
/// non-empty string and its `deadline_s` where it said one; past the hand-off's bound the words
/// are left to the record's.
fn handoff_body(kw: &Py) -> Py {
    let mut body = vec![
        ("expectation".to_owned(), kw.get("expectation").cloned().unwrap_or(Py::None)),
        ("resumed_from".to_owned(), Py::None),
    ];
    for key in ["because", "work", "question"] {
        if let Some(v) = kw.get(key).and_then(Py::as_str).filter(|v| !v.is_empty()) {
            body.push((key.to_owned(), Py::str(v)));
        }
    }
    if let Some(deadline) = kw.get("deadline_s").filter(|said| **said != Py::None) {
        body.push(("deadline_s".to_owned(), deadline.clone()));
    }
    let mut body = Py::Dict(body);
    if body.dumps().len() > HANDOFF_MOST
        && let Py::Dict(items) = &mut body {
            items.retain(|(k, _)| k != "work" && k != "question");
        }
    body
}

/// A dict's `dispatches`, taken out as it is (`learned.pop("dispatches")`).
pub(crate) fn take_dispatches_raw(body: &mut Py) -> Option<Py> {
    let Py::Dict(items) = body else {
        return None;
    };
    let at = items.iter().position(|(key, _)| key == "dispatches")?;
    Some(items.remove(at).1)
}

/// `worker.SESSION_SCOPE`.
const SESSION_SCOPE: &str = "manual-session";

/// `_session_annotations(grant, args)`: the annotation a session's call writes with, or its
/// refusal (`authorization`'s words).
pub(crate) fn session_annotation(
    grant: &Grant,
    args: &Py,
    op: &str,
) -> R<Result<Option<Annotation>, Answer>> {
    let under = text_arg(args, "under")?;
    let said = match crate::contribute::authorization(
        args.get("authorized_by"),
        Some(under.as_str()).filter(|u| !u.is_empty()),
    )? {
        Ok(said) => said,
        Err(why) => {
            return Ok(Err(structured(
                op,
                "validation",
                why,
                vec![crate::contribute::AUTHORIZED_BY_SHAPE.into()],
                None,
            )));
        }
    };
    let mut extra = Vec::new();
    if let Some(h) = grant.host.clone().filter(|h| !h.is_empty()) {
        extra.push(("host_claimed".to_owned(), Py::Str(h)));
    }
    if let Some(s) = said {
        extra.push(("authorized_by".to_owned(), s));
    }
    // `annotating`: nothing for no actor, or for nothing to say and no execution.
    let Some(actor) = grant.participant.clone().filter(|p| !p.is_empty()) else {
        return Ok(Ok(None));
    };
    let execution = grant.execution.clone().filter(|e| !e.is_empty());
    if extra.is_empty() && execution.is_none() {
        return Ok(Ok(None));
    }
    Ok(Ok(Some(Annotation {
        actor,
        execution,
        runtime: grant.runtime.clone(),
        extra,
    })))
}
