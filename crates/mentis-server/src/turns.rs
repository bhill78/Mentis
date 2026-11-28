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
//! Turn's body, `regarding` (`completion.check_regarding` and `link_regarding`), a Topic of the
//! request's Turn that isn't of this Conversation, a value Python would spell with `str()`, and
//! anything the render engine can't check that Python would word.

use mentis_ops::render_report;
use mentis_ops::window::Window;
use mentis_record::pyjson::{self, Py};
use mentis_record::write::opkeys::{self, Call, Keyed};
use mentis_record::write::{ActRecord, EntryRecord, Txn, WriteError};
use mentis_record::{Flow, Param};

use crate::artifacts::{
    Act, Grant, InTxn, R, Rec, Stop, fwd, is_finding, standings, text_arg, text_col, under_refused,
};
use crate::leases::{Answer, Forward, plain_refusal, structured};

/// The ops this module answers.
pub const MOVED: [&str; 1] = ["record_discovered_work"];

/// The `MENTIS_RUST_WRITES` family each op is opted into by.
pub fn family(op: &str) -> Option<&'static str> {
    match op {
        "record_discovered_work" => Some("discovered_work"),
        _ => None,
    }
}

const CONTRIBUTION: &str = "contribution";
const CONVERSATION: &str = "conversation";
const IN_CONVERSATION: &str = "in-conversation";
const REPLIES_TO: &str = "replies-to";
const ABOUT_TOPIC: &str = "about-topic";
const TOPIC_OF: &str = "topic-of";
/// The relation carrying the superseding role in every Brain this reads (`guard.rs` holds it too).
const SUPERSEDES: &str = "supersedes";
const EXPECTATION: &str = "expectation-recorded";
const DISCOVERED: &str = "work-discovered";
const FOLLOW_UP_ATTACHED: &str = "follow-up-attached";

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
const OWNER: &str = "SELECT id FROM entry WHERE def_name = 'participant' AND family = 'entry' \
     AND json_extract(body, '$.about') = 'the owner' ORDER BY seq LIMIT 1";

/// Every statement this module runs itself (the rest are `artifacts::STATEMENTS`, `mentis-rules`'
/// and `heads`).
pub const STATEMENTS: [&str; 3] = [DEFINITION, LINKS_FROM, OWNER];

// -- the job's world -----------------------------------------------------------------------------

/// What the job needs from outside the record.
pub struct World<'a> {
    pub now: f64,
    pub new_id: &'a mut dyn FnMut(&str) -> String,
    /// The front's Window, for the render engine and its renderer identity.
    pub window: &'a Window,
    /// The render bundle, read before the job (a bundle that can't be read forwards first).
    pub bundle: &'a mentis_extract::Bundle,
}

fn definition(rec: &mut Rec<'_, '_>, name: &str) -> R<Option<(i64, Py)>> {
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

fn links_from(rec: &mut Rec<'_, '_>, from: &str, relation: &str) -> R<Vec<(String, String)>> {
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

fn owner(rec: &mut Rec<'_, '_>) -> R<Option<String>> {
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
fn link(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    from: &str,
    to: &str,
    rel: &str,
    reason: &str,
    author: &str,
    written_by: &Option<String>,
) -> R<String> {
    let version = relation(rec, rel)?;
    let id = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: id.clone(),
        family: "entry".into(),
        def_name: Some(rel.into()),
        def_version: Some(version),
        body: pyjson::dict([("reason", Py::str(reason))]),
        attributed_to: author.into(),
        written_by: written_by.clone(),
        recorded_at: world.now,
        origin: None,
        link_from: Some(from.into()),
        link_to: Some(to.into()),
        link_relation: Some(rel.into()),
        link_relation_version: Some(version),
    })?;
    Ok(id)
}

/// `record_operational`, for a grant with no session annotation.
#[allow(clippy::too_many_arguments, reason = "the act's own columns")]
fn act(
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
    let because = match because {
        Py::None => None,
        Py::Str(s) => Some(s),
        _ => return fwd("a because that isn't text"),
    };
    let id = (world.new_id)("opr");
    rec.tx.append_act(&ActRecord {
        id: id.clone(),
        at: world.now,
        actor: actor.into(),
        act: what.into(),
        conversation: conversation.map(str::to_owned),
        turn: turn.map(str::to_owned),
        execution: run.and_then(|r| r.0.clone()),
        runtime: run.and_then(|r| r.1.clone()),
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
pub(crate) fn say(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    conversation: &str,
    author: &str,
    parts: Vec<Py>,
    replies_to: Option<&str>,
    written_by: &Option<String>,
) -> R<String> {
    for p in &parts {
        match p.get("type") {
            Some(Py::Str(t)) if t == "text" && matches!(p.get("text"), Some(Py::Str(_))) => {}
            // An anchor part is `anchors.check_parts`', and every other part type is read by its
            // own rules: Python's.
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
    let turn = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: turn.clone(),
        family: "entry".into(),
        def_name: Some(CONTRIBUTION.into()),
        def_version: Some(version),
        body: pyjson::dict([("parts", Py::List(parts)), ("addressed_to", Py::List(Vec::new()))]),
        attributed_to: author.into(),
        written_by: written_by.clone(),
        recorded_at: world.now,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    link(rec, world, &turn, conversation, IN_CONVERSATION, "said here", author, written_by)?;
    if let Some(r) = replies_to {
        link(rec, world, &turn, r, REPLIES_TO, "answers", author, written_by)?;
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

// -- follow-up permission, read from the record in the job -----------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum FollowUp {
    Ask,
    Unrestricted,
    Depth(i128),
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
fn line_up(rec: &mut Rec<'_, '_>, start: &str) -> R<Vec<Act>> {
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
    for c in rec.children(&level.id)? {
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
    Ok(match eff {
        FollowUp::Unrestricted => true,
        FollowUp::Depth(d) => generation <= d,
        FollowUp::Ask => false,
    })
}

// -- the ops ---------------------------------------------------------------------------------------

/// What a Turn writer's identity comes to: `_operation`'s prologue, off the grant.
struct Who {
    actor: String,
    parent: Option<String>,
    here: Option<String>,
    wrote: Option<String>,
}

fn who(grant: &Grant) -> R<Who> {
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
fn rendering(rec: &mut Rec<'_, '_>, world: &World<'_>, text: &str) -> R<Py> {
    let mut scope = InTxn {
        tx: &mut *rec.tx,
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
    let w = who(grant)?;
    if let Some(refused) = under_refused(args, "record_discovered_work")? {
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
    if args.get("regarding").is_some_and(|r| *r != Py::None) {
        return fwd("`regarding` (completion's checks and links)");
    }
    let Some(here) = w.here.clone() else {
        return fwd("a grant naming no Conversation");
    };
    let because = match args.get("because") {
        Some(v) if v.truthy() => v.clone(),
        _ => Py::str(&work),
    };
    let parts = vec![pyjson::dict([("type", Py::str("text")), ("text", Py::str(&work))])];
    let turn = say(rec, world, &here, &w.actor, parts, None, &w.wrote)?;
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
    let allowed = pursuit_permitted(rec, &exp)?;
    let rendering = rendering(rec, world, &work)?;
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("turn", Py::str(&turn)),
            ("expectation", Py::str(&exp)),
            ("assigned", Py::None),
            ("may_pursue", Py::Bool(allowed)),
            ("note", Py::str(if allowed { MAY_PURSUE_NOTE } else { KEPT_NOTE })),
            ("rendering", rendering),
        ]),
    })
}

fn run(rec: &mut Rec<'_, '_>, op: &str, grant: &Grant, args: &Py, world: &mut World<'_>) -> R<Answer> {
    match op {
        "record_discovered_work" => record_discovered_work(rec, grant, args, world),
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
    if !matches!(grant.scope.as_str(), "worker" | "organising") {
        return Ok(Err(Forward("a scope whose reach is Python's")));
    }
    let now = world.now;
    let (window, bundle) = (world.window, world.bundle);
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
    };
    let root = std::path::Path::new("");
    let got = opkeys::keyed(tx, &call, &mut || (ids.borrow_mut())("opr"), |tx, plain| {
        let mut next = |p: &str| (ids.borrow_mut())(p);
        let mut inner = World {
            now,
            new_id: &mut next,
            window,
            bundle,
        };
        let mut rec = Rec::new(tx, root);
        match run(&mut rec, op, grant, plain, &mut inner) {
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
    match got? {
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

/// What a forwarded job's error says first: [`forwarded`] reads it back.
const FORWARDED: &str = "forwarded to Python: ";

/// One Turn op as the door answers it: the writer job. **A forward is the job's error,** so the
/// transaction rolls back whatever the op had appended before it found the reason (a render check
/// only Python words is found after the Turn is written); [`forwarded`] tells it from a failure.
pub fn job(
    tx: &mut Txn<'_>,
    op: &str,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> Result<Answer, WriteError> {
    match decide(tx, op, grant, args, world)? {
        Ok(answer) => Ok(answer),
        Err(Forward(why)) => Err(WriteError::Refused {
            detail: format!("{FORWARDED}{why}"),
        }),
    }
}

/// Why a [`job`] forwarded, or `None` for any other error.
pub fn forwarded(e: &WriteError) -> Option<&str> {
    match e {
        WriteError::Refused { detail } => detail.strip_prefix(FORWARDED),
        _ => None,
    }
}
