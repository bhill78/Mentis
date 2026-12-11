//! The agent door's fills (M3/M5 forms family): `answer`, one field's value of a fillable block
//! recorded as the run's Participant's answer, and `timer`, a timer block or the time spent read,
//! on the Turn-writing core's job. `worker.py`'s `answer` and `timer`, over
//! `responses.open_set`/`answer` and `timers.timer_state`/`time_spent`, which `mentis-ops`' `fill`
//! and `timers` read here through the writer's own transaction ([`InTxn`]).
//!
//! **One transaction**, as Python's: a refused answer (an unknown field, a value of the wrong
//! shape) rolls back the set it would have opened, and the job rolls back whatever a forward had
//! appended.
//!
//! A proposal (`row`, `new_field`, or any answer on a block in a post addressed to the owner) is
//! P2b's interpretation (`_propose_on_owner_form`, `responses.interpret`), quoting a passage of
//! somebody's own words on grapheme boundaries (UAX #29, `unicode-segmentation`). A mark (`timer`
//! with `action`) is `timers.mark` on the owner's direction (R1a-d).
//!
//! **Forwarded, with nothing written** (Python words or does them): an inner conversation key
//! (`op`); arguments of a shape Python's `str()`/`list()` would spell its own way; and whatever
//! `fill`/`timers` leave to Python ([`fill::Stop::Unowned`]).

use mentis_ops::fill::{self, ANSWER, Checker, IN_RESPONSE_SET, RESPONDS_TO, RESPONSE_SET};
use mentis_ops::timers::{self, Asked, Zone};
use mentis_record::pyjson::{self, Py};
use mentis_ops::expectation_states::{ExpectationStates, ExpectationStatesArgs};
use mentis_ops::{ReadOp, ReadRequest};
use mentis_record::write::EntryRecord;

use crate::artifacts::{Grant, InTxn, R, Rec, fwd, repr, text_arg};
use crate::conversation_interactions::check_where;
use crate::leases::{Answer, is_py_space, plain_refusal, structured};
use crate::turns::{SUPERSEDES, World, act, definition, link, owner, who};

/// `fill`'s and `timers`' own statements, run inside the job.
pub(crate) const STATEMENTS: [&str; 5] = [
    fill::STATEMENTS[0],
    fill::STATEMENTS[1],
    fill::STATEMENTS[2],
    fill::STATEMENTS[3],
    timers::STATEMENTS[0],
];

/// The record, read through the job's transaction.
fn scope<'a, 'b>(rec: &'a mut Rec<'_, 'b>) -> InTxn<'a, 'b> {
    InTxn {
        tx: &mut rec.tx,
        n: 0,
    }
}

/// What a `fill` reading came to: its value, or the refusal an op answers (`NotPermitted(error)`,
/// as the worker raises it on `Refused`), or a forward.
fn got<T>(g: fill::Got<T>) -> R<Result<T, Answer>> {
    match g {
        Ok(v) => Ok(Ok(v)),
        Err(fill::Stop::Refused(d)) => Ok(Err(says(&d))),
        Err(fill::Stop::Unowned(why)) => fwd(why),
        Err(fill::Stop::Op(_)) => fwd("a read inside the job that failed"),
    }
}

/// `NotPermitted(refused.refusal.get("error") or "refused")`.
fn says(refusal: &Py) -> Answer {
    let error = match refusal.get("error") {
        Some(Py::Str(e)) if !e.is_empty() => e.clone(),
        _ => "refused".to_owned(),
    };
    plain_refusal(error)
}

/// A refused mark: what the agent's op answers (its words), and Python's `Refused` dictionary,
/// which the owner's door answers whole.
struct Denied {
    op: Answer,
    refusal: Py,
}

fn denied(refusal: Py) -> Denied {
    Denied {
        op: says(&refusal),
        refusal,
    }
}

/// `Refused({"error": error, ...})`.
fn deny<const N: usize>(error: String, more: [(&str, Py); N]) -> Denied {
    let mut refusal = pyjson::dict([("error", Py::Str(error))]);
    for (key, value) in more {
        refusal.set(key, value);
    }
    denied(refusal)
}

/// [`got`] for a step of a mark, keeping the refusal whole.
fn got_whole<T>(g: fill::Got<T>) -> R<Result<T, Denied>> {
    match g {
        Err(fill::Stop::Refused(d)) => Ok(Err(denied(d))),
        other => Ok(got(other)?.map_err(|op| Denied {
            refusal: op.body.clone(),
            op,
        })),
    }
}

macro_rules! held {
    ($e:expr) => {
        match got_whole($e)? {
            Ok(v) => v,
            Err(refused) => return Ok(Err(refused)),
        }
    };
}

/// What a refusal is answered as, by an op ([`Answer`]) or by a step of one (`Err`).
trait Refusal {
    fn of(refused: Answer) -> Self;
}

impl Refusal for Answer {
    fn of(refused: Answer) -> Self {
        refused
    }
}

impl<T> Refusal for Result<T, Answer> {
    fn of(refused: Answer) -> Self {
        Err(refused)
    }
}

macro_rules! take {
    ($e:expr) => {
        match got($e)? {
            Ok(v) => v,
            Err(refused) => return Ok(Refusal::of(refused)),
        }
    };
}

fn checker<'a>(world: &'a World<'_>, path: &'a str) -> Checker<'a> {
    Checker {
        engines: world.window.engines(),
        bundle: world.bundle,
        path,
    }
}

/// `args.get("part") or 0`: a whole number, else Python's own equality and `str()` decide.
fn part_arg(args: &Py) -> R<Py> {
    match args.get("part") {
        None => Ok(Py::int(0)),
        Some(p) if !p.truthy() => Ok(Py::int(0)),
        Some(p @ Py::Int(_)) => Ok(p.clone()),
        Some(_) => fwd("a part that isn't a whole number"),
    }
}

/// `responses.post_root(corpus, post) if corpus.read([post]) else post`.
fn root_of(rec: &mut Rec<'_, '_>, post: &str) -> R<Result<String, Answer>> {
    if rec.entry(post)?.is_none() {
        return Ok(Ok(post.to_owned()));
    }
    got(fill::post_root(&mut scope(rec), post))
}

/// `args.get("replaces") or []`, a single reference as a list of one.
fn replaces_arg(args: &Py) -> R<Vec<String>> {
    match args.get("replaces") {
        None => Ok(Vec::new()),
        Some(v) if !v.truthy() => Ok(Vec::new()),
        Some(Py::Str(s)) => Ok(vec![s.clone()]),
        Some(Py::List(items)) => items
            .iter()
            .map(|i| match i {
                Py::Str(s) => Ok(s.clone()),
                _ => fwd("a replaced answer named by something other than its id"),
            })
            .collect(),
        Some(_) => fwd("replaces that `list()` would spell its own way"),
    }
}

/// The run's act keywords: `execution`, `runtime`, `caused_by` the carried request.
struct Run<'g> {
    grant: Option<&'g Grant>,
    parent: Option<String>,
    actor: String,
    wrote: Option<String>,
}

impl Run<'_> {
    #[allow(clippy::too_many_arguments, reason = "the act's own columns")]
    fn act(
        &self,
        rec: &mut Rec<'_, '_>,
        world: &mut World<'_>,
        what: &str,
        conversation: Option<&str>,
        turn: &str,
        about: Vec<Py>,
        detail: Py,
    ) -> R<String> {
        let execution = self
            .grant
            .map(|grant| (&grant.execution, &grant.runtime));
        act(
            rec,
            world,
            &self.actor,
            what,
            conversation,
            Some(turn),
            execution,
            Py::None,
            self.parent.as_deref(),
            about,
            detail,
        )
    }

    fn entry(
        &self,
        rec: &mut Rec<'_, '_>,
        world: &mut World<'_>,
        kind: &str,
        body: Py,
    ) -> R<String> {
        let Some((version, _)) = definition(rec, kind)? else {
            return fwd("a Kind the record doesn't define");
        };
        let id = (world.new_id)("ent");
        rec.tx.append_entry(&EntryRecord {
            id: id.clone(),
            family: "entry".into(),
            def_name: Some(kind.into()),
            def_version: Some(version),
            body,
            attributed_to: self.actor.clone(),
            written_by: self.wrote.clone(),
            recorded_at: world.now,
            origin: None,
            link_from: None,
            link_to: None,
            link_relation: None,
            link_relation_version: None,
        })?;
        Ok(id)
    }
}

/// `b.get("part") == part` of a stored set and an asked whole number.
fn same_part(stored: Option<&Py>, asked: &Py) -> R<bool> {
    match stored {
        Some(Py::Int(d)) => Ok(Some(d) == asked.as_int_digits()),
        Some(Py::Bool(_) | Py::Float(_)) => fwd("a set's part Python compares its own way"),
        _ => Ok(false),
    }
}

trait Digits {
    fn as_int_digits(&self) -> Option<&String>;
}

impl Digits for Py {
    fn as_int_digits(&self) -> Option<&String> {
        match self {
            Py::Int(d) => Some(d),
            _ => None,
        }
    }
}

/// `responses.open_set(cv, root, block=, part=, by=actor)` of a shared set: the one there is, or a
/// new one once the block's rules are checked.
fn open_set(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    run: &Run<'_>,
    root: &str,
    block: &str,
    part: &Py,
    path: &str,
) -> R<Result<String, Answer>> {
    take!(fill::one(&mut scope(rec), &run.actor, "participant", "participant"));
    take!(fill::one(&mut scope(rec), root, fill::CONTRIBUTION, "Turn"));
    let root = take!(fill::post_root(&mut scope(rec), root));
    take!(fill::inert(&mut scope(rec), &root));
    for s in take!(fill::sets_on(&mut scope(rec), &root)) {
        let b = &s.body;
        if same_part(b.get("part"), part)?
            && b.get("block").and_then(Py::as_str) == Some(block)
            && b.get("mode").and_then(Py::as_str) == Some("shared")
            && matches!(b.get("holder"), None | Some(Py::None))
            && !b.get("started_from").is_some_and(Py::truthy)
        {
            return Ok(Ok(s.id));
        }
    }
    let (check, version) = take!(fill::block_check(
        &mut scope(rec),
        checker(world, path),
        &root,
        part,
        block,
        Py::Dict(Vec::new()),
    ));
    take!(fill::refuse_unsaveable(&check, block));
    let conv = take!(fill::conversation_of(&mut scope(rec), &root));
    let sid = run.entry(
        rec,
        world,
        RESPONSE_SET,
        pyjson::dict([
            ("post", Py::str(&root)),
            ("version", Py::str(&version)),
            ("part", part.clone()),
            ("block", Py::str(block)),
            ("type", check.get("type").cloned().unwrap_or(Py::None)),
            ("mode", Py::str("shared")),
            ("holder", Py::None),
        ]),
    )?;
    link(rec, world, &sid, &root, RESPONDS_TO, "responds to this post", &run.actor, &run.wrote)?;
    run.act(
        rec,
        world,
        "response-set-opened",
        conv.as_deref(),
        &root,
        vec![Py::str(&sid), Py::str(&root)],
        pyjson::dict([
            ("block", Py::str(block)),
            ("part", part.clone()),
            ("mode", Py::str("shared")),
        ]),
    )?;
    Ok(Ok(sid))
}

/// `responses.answer(cv, sid, field=, value=, replaces=, note=, by=actor, owner=)`, on a post not
/// addressed to the owner (the worker sends the rest to `_propose_on_owner_form`).
#[allow(clippy::too_many_arguments, reason = "the answer's own arguments")]
fn record_answer(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    run: &Run<'_>,
    sid: &str,
    field: &str,
    value: &Py,
    replaces: &[String],
    note: &Py,
    path: &str,
) -> R<Result<Py, Answer>> {
    take!(fill::one(&mut scope(rec), &run.actor, "participant", "participant"));
    let set = take!(fill::read_set(&mut scope(rec), sid));
    let root = set.root.clone();
    take!(fill::inert(&mut scope(rec), &root));
    if set.mode() == Some("each") && set.holder() != Some(run.actor.as_str()) {
        return Ok(Err(plain_refusal(
            "this response set is its holder's own; only they answer in it".into(),
        )));
    }
    // `_only_owner_here` can't refuse here: the worker sent a post addressed to the owner to
    // `_propose_on_owner_form` already, and the set's post is the post it read.
    // `_where(cv, sid, root, None)`: the post's home.
    let given_in = take!(fill::conversation_of(&mut scope(rec), &root));
    let mine = take!(fill::members(&mut scope(rec), sid, ANSWER));
    for r in replaces {
        let Some(old) = mine.iter().find(|m| &m.id == r) else {
            return Ok(Err(plain_refusal(
                "an answer replaces only answers in the same response set".into(),
            )));
        };
        if old.body.get("field").and_then(Py::as_str) != Some(field) {
            if !matches!(old.body.get("field"), Some(Py::Str(_))) {
                return fwd("a replaced answer whose field isn't a name");
            }
            return Ok(Err(plain_refusal(
                "an answer replaces only answers to the same field".into(),
            )));
        }
    }
    let block = match fill::Set::block(&set) {
        Ok(b) => b.to_owned(),
        Err(e) => return got(Err(e)),
    };
    let (check, version) = take!(fill::block_check(
        &mut scope(rec),
        checker(world, path),
        &root,
        &set.part(),
        &block,
        pyjson::dict([(field, value.clone())]),
    ));
    take!(fill::refuse_unsaveable(&check, &block));
    let kept = take!(fill::recorded_check(&check, field));
    let note = match note {
        Py::Str(n) if !n.trim_matches(is_py_space).is_empty() => note.clone(),
        _ => Py::None,
    };
    let aid = run.entry(
        rec,
        world,
        ANSWER,
        pyjson::dict([
            ("set", Py::str(sid)),
            ("field", Py::str(field)),
            ("value", value.clone()),
            ("note", note),
            ("replaces", Py::List(replaces.iter().map(Py::str).collect())),
            ("version", Py::str(&version)),
            ("check", kept.clone()),
            ("conversation", Py::opt_str(given_in.as_deref())),
        ]),
    )?;
    link(rec, world, &aid, sid, IN_RESPONSE_SET, "answers in this set", &run.actor, &run.wrote)?;
    for r in replaces {
        link(
            rec,
            world,
            &aid,
            r,
            SUPERSEDES,
            "a later answer to the same field",
            &run.actor,
            &run.wrote,
        )?;
    }
    let mut about = vec![Py::str(&aid), Py::str(sid)];
    about.extend(replaces.iter().map(Py::str));
    run.act(
        rec,
        world,
        "answer-recorded",
        given_in.as_deref(),
        &root,
        about,
        pyjson::dict([("field", Py::str(field)), ("set", Py::str(sid))]),
    )?;
    let now = take!(fill::members(&mut scope(rec), sid, ANSWER));
    let refs: Vec<&fill::Member> = now.iter().collect();
    let heads = take!(fill::heads(&refs));
    let mut others: Vec<String> = heads
        .into_iter()
        .find(|(f, _)| f == field)
        .map(|(_, xs)| xs.into_iter().map(|m| m.id.clone()).filter(|id| *id != aid).collect())
        .unwrap_or_default();
    let mut out = pyjson::dict([
        ("answer", Py::str(&aid)),
        ("set", Py::str(sid)),
        ("field", Py::str(field)),
        ("checked", Py::Bool(true)),
        ("problems", kept.get("problems").cloned().unwrap_or(Py::None)),
    ]);
    if !others.is_empty() {
        others.push(aid.clone());
        others.sort();
        out.set("conflict", Py::List(others.iter().map(Py::str).collect()));
    }
    Ok(Ok(out))
}

/// `worker._operate`'s `answer`.
pub(crate) fn answer(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let w = who(grant)?;
    let Some(parent) = w.parent.clone() else {
        return Ok(plain_refusal(
            "this execution carries no expectation, so an answer would be given under no work"
                .into(),
        ));
    };
    let row = args.get("row").filter(|v| !matches!(v, Py::None));
    let new_field = args.get("new_field").filter(|v| !matches!(v, Py::None));
    if row.is_some() && new_field.is_some() {
        return Ok(plain_refusal(
            "propose one thing at a time: a `row` or a `new_field`, not both".into(),
        ));
    }
    let proposes = if let Some(row) = row {
        Proposes::AddRow(row.clone())
    } else if let Some(spec) = new_field {
        Proposes::AddField(spec.clone())
    } else {
        let field = match args.get("field") {
            Some(Py::Str(f)) if !f.is_empty() => f.clone(),
            _ => {
                return Ok(plain_refusal(
                    "name the `field` to answer, as `resolve` on the post or its response set \
                     lists it, or propose a `row` or a `new_field`"
                        .into(),
                ));
            }
        };
        let Some(value) = args.get("value").cloned() else {
            return Ok(plain_refusal("an answer needs a `value`".into()));
        };
        Proposes::SetField { field, value }
    };
    let replaces = replaces_arg(args)?;
    let mut sid = text_arg(args, "set")?;
    let part = part_arg(args)?;
    if args.get("op").is_some_and(|op| !matches!(op, Py::None) && op != &Py::str("")) {
        return fwd("an answer under its own conversation key (anchors.keyed)");
    }
    let mut block = String::new();
    let root = if !sid.is_empty() {
        let set = match got(fill::read_set(&mut scope(rec), &sid))? {
            Ok(s) => s,
            Err(refused) => return Ok(refused),
        };
        set.root
    } else {
        let post = text_arg(args, "post")?;
        block = text_arg(args, "block")?;
        if post.is_empty() || block.is_empty() {
            return Ok(plain_refusal(
                "name the block: its response set, or its post and its name=".into(),
            ));
        }
        match root_of(rec, &post)? {
            Ok(r) => r,
            Err(refused) => return Ok(refused),
        }
    };
    let Some(conversation) = take!(fill::conversation_of(&mut scope(rec), &root)) else {
        return Ok(plain_refusal(format!("{} is not a post in a Conversation", repr(&root)?)));
    };
    let session = grant.scope == "manual-session";
    if let Err(refused) = check_where(rec, grant, Some(&conversation), session, &w, "answer")? {
        return Ok(refused);
    }
    let owner = owner(rec)?;
    let addressed = match (&owner, rec.entry(&root)?) {
        (Some(o), Some(e)) if *o != w.actor => match e.body.get("addressed_to") {
            None | Some(Py::None) => false,
            Some(Py::List(items)) => items.iter().any(|i| i.as_str() == Some(o)),
            Some(v) if !v.truthy() => false,
            Some(_) => return fwd("addressees that aren't a list"),
        },
        _ => false,
    };
    let run = Run {
        grant: Some(grant),
        parent: Some(parent),
        actor: w.actor.clone(),
        wrote: w.wrote.clone(),
    };
    let path = world.window.bundle_text();
    let (field, value) = match &proposes {
        Proposes::SetField { field, value } if !addressed => (field.clone(), value.clone()),
        _ => {
            let owner = owner.as_deref().filter(|_| addressed);
            return propose(
                rec, world, &run, args, &root, &sid, &block, &part, owner, &proposes, &path,
            );
        }
    };
    if sid.is_empty() {
        sid = match open_set(rec, world, &run, &root, &block, &part, &path)? {
            Ok(s) => s,
            Err(refused) => return Ok(refused),
        };
    }
    let note = args.get("note").cloned().unwrap_or(Py::None);
    let got = match record_answer(rec, world, &run, &sid, &field, &value, &replaces, &note, &path)? {
        Ok(g) => g,
        Err(refused) => return Ok(refused),
    };
    let aid = got.get("answer").cloned().unwrap_or(Py::None);
    let mut out = pyjson::dict([("ok", Py::Bool(true))]);
    if let Py::Dict(items) = &got {
        for (k, v) in items {
            out.set(k, v.clone());
        }
    }
    out.set("revision", aid);
    if got.get("conflict").is_some() {
        let now = take!(fill::members(&mut scope(rec), &sid, ANSWER));
        let refs: Vec<&fill::Member> = now.iter().collect();
        let heads = take!(fill::heads(&refs));
        let mut rows = Vec::new();
        for a in heads.into_iter().find(|(f, _)| *f == field).map(|(_, xs)| xs).unwrap_or_default() {
            let by = a.by.clone();
            let by_alias = match &by {
                Some(b) => Py::Str(crate::contribute::alias(rec, b)?),
                None => Py::None,
            };
            let at = match &a.at {
                Py::Float(x) => *x,
                _ => return fwd("an answer whose recorded_at isn't a number"),
            };
            rows.push(pyjson::dict([
                ("answer", Py::str(&a.id)),
                ("value", a.get("value")),
                ("by", Py::opt_str(by.as_deref())),
                ("by_alias", by_alias),
                ("when", Py::Str(utc_second(at)?)),
            ]));
        }
        out.set(
            "conflict",
            pyjson::dict([
                ("answers", got.get("conflict").cloned().unwrap_or(Py::None)),
                ("heads", Py::List(rows)),
            ]),
        );
        out.set(
            "note",
            Py::str(
                "CONFLICT: somebody else changed this field after the answer you replaced. Both \
                 answers are kept and the field reads as a conflict until an answer names every \
                 one of them in `replaces`",
            ),
        );
    } else {
        out.set(
            "note",
            Py::str("recorded as your answer; it marks nothing ready and wakes nobody"),
        );
    }
    Ok(Answer {
        status: 200,
        body: out,
    })
}

/// `worker._when(at)`: UTC, to the second.
fn utc_second(at: f64) -> R<String> {
    match timers::iso(at) {
        Ok(s) => Ok(s),
        Err(_) => fwd("a moment Python spells its own way"),
    }
}

/// `{"tz": args.get("tz"), "utc_offset": args.get("utc_offset") or 0}`.
fn zone_arg(args: &Py) -> Zone {
    Zone {
        tz: args.get("tz").cloned().unwrap_or(Py::None),
        midnight: Py::None,
        utc_offset: match args.get("utc_offset") {
            Some(v) if v.truthy() => v.clone(),
            _ => Py::int(0),
        },
    }
}

/// `{"ok": True, **got}`.
fn ok_with(got: Py) -> Answer {
    let mut out = pyjson::dict([("ok", Py::Bool(true))]);
    if let Py::Dict(items) = got {
        for (k, v) in items {
            out.set(&k, v);
        }
    }
    Answer {
        status: 200,
        body: out,
    }
}

/// `worker._operate`'s `timer`: a timer block or the time spent read. A mark forwards.
pub(crate) fn timer(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let w = who(grant)?;
    let owner = owner(rec)?;
    let zone = zone_arg(args);
    let post = text_arg(args, "post")?;
    let block = text_arg(args, "block")?;
    let path = world.window.bundle_text();
    let action = args.get("action").filter(|a| a.truthy()).cloned();
    let holder_of = |args: &Py| -> R<Option<String>> {
        let named = text_arg(args, "holder")?;
        Ok(if named.is_empty() { owner.clone() } else { Some(named) })
    };
    if args.get("about").is_some_and(Py::truthy) && post.is_empty() {
        if action.is_some() {
            return Ok(plain_refusal(
                "time spent is read only; to mark, name the timer's post and block".into(),
            ));
        }
        let Some(holder) = holder_of(args)? else {
            return Ok(plain_refusal(
                "this record names no owner: name whose time to add up in `holder`".into(),
            ));
        };
        let Some(Py::Str(about)) = args.get("about") else {
            return fwd("an about that `str()` would spell");
        };
        let spent = take!(timers::time_spent(
            &mut scope(rec),
            checker(world, &path),
            about,
            &holder,
            world.now,
            &zone,
        ));
        return Ok(ok_with(spent));
    }
    if post.is_empty() || block.is_empty() {
        return Ok(plain_refusal(
            "name the timer: the post (ent-...) it is in and its name=; or, to read time spent, \
             `about` alone"
                .into(),
        ));
    }
    let part = part_arg(args)?;
    let root = match root_of(rec, &post)? {
        Ok(r) => r,
        Err(refused) => return Ok(refused),
    };
    let Some(conversation) = take!(fill::conversation_of(&mut scope(rec), &root)) else {
        return Ok(plain_refusal(format!("{} is not a post in a Conversation", repr(&root)?)));
    };
    let session = grant.scope == "manual-session";
    if let Err(refused) = check_where(rec, grant, Some(&conversation), session, &w, "timer")? {
        return Ok(refused);
    }
    if let Some(action) = action {
        let marked = mark(
            rec,
            Some(grant),
            &w,
            args,
            world,
            &root,
            &block,
            &part,
            &action,
            owner,
            &path,
        )?;
        return Ok(marked.unwrap_or_else(|refused| refused.op));
    }
    let Some(holder) = holder_of(args)? else {
        return Ok(plain_refusal(
            "this record names no owner: name whose timer to read in `holder`".into(),
        ));
    };
    let state = take!(timers::timer_state(
        &mut scope(rec),
        checker(world, &path),
        &Asked {
            post: &root,
            block: &block,
            holder: &holder,
            part: &part,
        },
        world.now,
        &zone,
    ));
    Ok(ok_with(state))
}

// -- a mark ---------------------------------------------------------------------------------------

/// `timers.TIMER_MARK`.
const TIMER_MARK: &str = "timer-mark";
/// `RUN_ENDS`.
const RUN_ENDS: [&str; 3] = ["result-returned", "delivery-failed", "result-recovered"];
/// What the worker adds to a mark.
const MARKED_NOTE: &str = "marked on the owner's timer, under your name, with the owner's direction \
     (this run's request) on it";

fn is_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

/// `TIMER_REF.findall(text)`: `(ent-<hex>{6,})#([a-z][a-z0-9-]{0,39})`, neither end touching a
/// letter, digit or hyphen.
fn timer_refs(text: &str) -> Vec<(&str, &str)> {
    let b = text.as_bytes();
    let at = |i: usize| -> Option<(usize, usize, usize)> {
        if &b[i..i + 4] != b"ent-" || (i > 0 && is_name_char(b[i - 1])) {
            return None;
        }
        let mut j = i + 4;
        while j < b.len() && matches!(b[j], b'0'..=b'9' | b'a'..=b'f') {
            j += 1;
        }
        if j - (i + 4) < 6 || j >= b.len() || b[j] != b'#' {
            return None;
        }
        let name = j + 1;
        if name >= b.len() || !b[name].is_ascii_lowercase() {
            return None;
        }
        let mut k = name + 1;
        while k < b.len() && (b[k].is_ascii_lowercase() || b[k].is_ascii_digit() || b[k] == b'-') {
            k += 1;
        }
        // Greedy, then backtracking: a shorter name ends before a name character too.
        if k - name > 40 || (k < b.len() && is_name_char(b[k])) {
            return None;
        }
        Some((j, name, k))
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i + 4 <= b.len() {
        match at(i) {
            Some((j, name, k)) => {
                out.push((&text[i..j], &text[name..k]));
                i = k;
            }
            None => i += 1,
        }
    }
    out
}

/// `names_timer(corpus, turn, root, block)`: a part of the Turn says `ent-<post>#<block>` of this
/// post (any version of it).
fn names_timer(rec: &mut Rec<'_, '_>, turn: &Py, root: &str, block: &str) -> R<bool> {
    let parts = match turn.get("parts") {
        Some(Py::List(items)) => items.clone(),
        None | Some(Py::None) => Vec::new(),
        Some(v) if !v.truthy() => Vec::new(),
        Some(_) => return fwd("a Turn whose parts aren't a list"),
    };
    for p in parts.iter().filter(|p| p.is_dict()) {
        for key in ["text", "ref", "id", "reference"] {
            let Some(Py::Str(said)) = p.get(key) else { continue };
            for (post, name) in timer_refs(said) {
                if name != block || rec.entry(post)?.is_none() {
                    continue;
                }
                match fill::post_root(&mut scope(rec), post) {
                    Ok(r) if r == root => return Ok(true),
                    Ok(_) | Err(fill::Stop::Refused(_)) => {}
                    Err(_) => return fwd("a timer reference whose line Python walks"),
                }
            }
        }
    }
    Ok(false)
}

/// `_directed(cv, direction, by=, owner=, root=, block=, execution=)`: the owner's direction, or
/// the refusal saying which condition (R1a-d) did not hold.
#[allow(clippy::too_many_arguments, reason = "the direction's own conditions")]
fn directed(
    rec: &mut Rec<'_, '_>,
    direction: &str,
    by: &str,
    owner: &str,
    root: &str,
    block: &str,
    execution: &str,
) -> R<Result<Py, Answer>> {
    let no = |why: &str| -> R<Result<Py, Answer>> {
        Ok(Err(plain_refusal(format!(
            "an agent starts or stops a timer only when the owner explicitly asked for it, and \
             never by itself: {why}. Nothing was marked"
        ))))
    };
    if rec.act(Some(direction))?.is_none_or(|a| !a.is(crate::turns::EXPECTATION)) {
        return no(&format!("{direction} is not a request anybody made"));
    }
    let asked = ReadRequest {
        args: ExpectationStatesArgs {
            ids: vec![direction.to_owned()],
        },
        cursor: None,
        limit: None,
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(5),
    };
    let Ok(read) = ExpectationStates.read(&mut scope(rec), &asked) else {
        return fwd("an expectation state Python words");
    };
    let Some(st) = read.rows.into_iter().next() else {
        return fwd("an expectation state Python words");
    };
    if st.requested_by.as_deref() != Some(owner) {
        return no("the request this run carries was not made by the owner");
    }
    if st.expected_of.as_deref() != Some(by) {
        return no("the request this run carries was not made of you");
    }
    if st.response_present || !st.satisfied_by.is_empty() || st.withdrawn.is_some() {
        return no(
            "the request this run carries is no longer open: it was answered, met or withdrawn",
        );
    }
    let turn = match &st.turn {
        Some(t) => rec.entry(t)?,
        None => None,
    };
    let Some(turn) = turn.filter(|t| t.attributed_to.as_deref() == Some(owner)) else {
        return no("the request is not in a Turn the owner wrote");
    };
    if !names_timer(rec, &turn.body, root, block)? {
        return no(&format!(
            "the owner's request does not name this timer exactly; it must say {root}#{block} \
             (the post and the timer's name)"
        ));
    }
    let acts = crate::outcomes::own_acts(rec, direction)?;
    if acts.iter().any(|a| RUN_ENDS.contains(&a.act.as_str())) {
        return no(
            "a run of that request has already ended, and the owner's direction ended with it; a \
             later run needs a new direction",
        );
    }
    if acts.iter().any(|a| {
        a.is("timer-marked") && a.execution.as_deref().is_some_and(|e| !e.is_empty() && e != execution)
    }) {
        return no(
            "another run already marked a timer under that request, and the owner's direction \
             ended with that run; a later run needs a new direction",
        );
    }
    Ok(Ok(pyjson::dict([
        ("expectation", Py::str(direction)),
        ("turn", Py::opt_str(st.turn.as_deref())),
        ("execution", Py::str(execution)),
    ])))
}

/// `timers._timer(corpus, root, part, block)`: the block is a timer that can be saved.
fn the_timer(
    rec: &mut Rec<'_, '_>,
    world: &World<'_>,
    root: &str,
    part: &Py,
    block: &str,
    path: &str,
) -> R<Result<(), Denied>> {
    let (check, _) = held!(fill::block_check(
        &mut scope(rec),
        checker(world, path),
        root,
        part,
        block,
        Py::Dict(Vec::new()),
    ));
    held!(fill::refuse_unsaveable(&check, block));
    let wrong = |said: &str, kind: Py| {
        Ok(Err(deny(
            format!("name={block} is a {said}, not a timer"),
            [("block", Py::str(block)), ("type", kind)],
        )))
    };
    match check.get("type") {
        Some(Py::Str(t)) if t == "timer" => Ok(Ok(())),
        Some(Py::Str(t)) => wrong(t, Py::str(t)),
        None | Some(Py::None) => wrong("None", Py::None),
        Some(_) => fwd("a block type Python spells its own way"),
    }
}

/// `responses.open_set(cv, root, block=, part=, mode="each", by=, holder=)` where the holder has
/// none yet (`ledger` found none).
#[allow(clippy::too_many_arguments, reason = "the set's own arguments")]
fn open_ledger(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    run: &Run<'_>,
    root: &str,
    block: &str,
    part: &Py,
    holder: &str,
    path: &str,
) -> R<Result<String, Denied>> {
    held!(fill::one(&mut scope(rec), &run.actor, "participant", "participant"));
    held!(fill::one(&mut scope(rec), root, fill::CONTRIBUTION, "Turn"));
    if holder != run.actor {
        held!(fill::one(&mut scope(rec), holder, "participant", "participant"));
    }
    held!(fill::inert(&mut scope(rec), root));
    let (check, version) = held!(fill::block_check(
        &mut scope(rec),
        checker(world, path),
        root,
        part,
        block,
        Py::Dict(Vec::new()),
    ));
    held!(fill::refuse_unsaveable(&check, block));
    let conv = held!(fill::conversation_of(&mut scope(rec), root));
    let sid = run.entry(
        rec,
        world,
        RESPONSE_SET,
        pyjson::dict([
            ("post", Py::str(root)),
            ("version", Py::str(&version)),
            ("part", part.clone()),
            ("block", Py::str(block)),
            ("type", check.get("type").cloned().unwrap_or(Py::None)),
            ("mode", Py::str("each")),
            ("holder", Py::str(holder)),
        ]),
    )?;
    link(rec, world, &sid, root, RESPONDS_TO, "responds to this post", &run.actor, &run.wrote)?;
    run.act(
        rec,
        world,
        "response-set-opened",
        conv.as_deref(),
        root,
        vec![Py::str(&sid), Py::str(root)],
        pyjson::dict([
            ("block", Py::str(block)),
            ("part", part.clone()),
            ("mode", Py::str("each")),
        ]),
    )?;
    Ok(Ok(sid))
}

/// A run's start as Python's f-string says it.
fn start_said(r: &timers::Run) -> R<String> {
    match &r.start_text {
        Py::Str(s) => Ok(s.clone()),
        _ => fwd("a start time Python formats its own way"),
    }
}

fn iso_of(at: f64) -> R<String> {
    timers::iso(at).or_else(|_| fwd("a moment Python spells its own way"))
}

/// `timers._stop(marks, runs, going, run, replaces, at, now)`: (the run, when it ended).
fn stop_of(
    marks: &[fill::Member],
    runs: &[timers::Run],
    going: Option<&timers::Run>,
    run: &Py,
    replaces: &[String],
    at: &Py,
    now: f64,
) -> R<Result<(String, f64), Denied>> {
    let mark_of = |id: &str| marks.iter().find(|m| m.id == id);
    let run: Py = if matches!(run, Py::None) {
        if let Some(first) = replaces.first() {
            mark_of(first).map_or(Py::None, |m| m.get("run"))
        } else if let Some(g) = going {
            Py::str(&g.run)
        } else {
            return Ok(Err(deny(
                "nothing is running, so there is nothing to stop".into(),
                [],
            )));
        }
    } else {
        run.clone()
    };
    let Some(i) = runs.iter().position(|r| run.as_str() == Some(r.run.as_str())) else {
        return Ok(Err(deny(
            "no run of this timer started with that mark".into(),
            [("run", run)],
        )));
    };
    let found = &runs[i];
    for r in replaces {
        let ok = mark_of(r).is_some_and(|old| {
            old.body.get("action").and_then(Py::as_str) == Some("stop") && old.get("run") == run
        });
        if !ok {
            return Ok(Err(deny(
                "a stop replaces only a stop of the same run, in the same timer".into(),
                [("replaces", Py::str(r))],
            )));
        }
    }
    if !found.stops.is_empty() && replaces.is_empty() {
        let mut stops = found.stops.clone();
        stops.sort();
        stops.dedup();
        return Ok(Err(deny(
            "this run is already stopped; to correct when it ended, name its stop in `replaces` \
             and give the real time in `at`"
                .into(),
            [
                ("stops", Py::List(stops.iter().map(Py::str).collect())),
                ("run", run),
            ],
        )));
    }
    let later = runs.get(i + 1);
    if matches!(at, Py::None) {
        if !replaces.is_empty() || later.is_some() {
            return Ok(Err(deny(
                "say when this run really ended (`at`): it is not the run going now".into(),
                [("run", run)],
            )));
        }
        if found.state == timers::State::Forgotten {
            return Ok(Ok((found.run.clone(), found.check_in)));
        }
        return Ok(Ok((found.run.clone(), now)));
    }
    let when = held!(timers::epoch(at));
    if when <= found.start || when > now {
        let (start, said_now) = (start_said(found)?, iso_of(now)?);
        return Ok(Err(deny(
            format!(
                "when a run ended lies between its start ({start}) and now ({said_now}): after \
                 the start, and no later than now"
            ),
            [
                ("at", at.clone()),
                ("start", found.start_text.clone()),
                ("now", Py::Str(said_now)),
            ],
        )));
    }
    if let Some(next) = later
        && when > next.start
    {
        return Ok(Err(deny(
            format!(
                "this run cannot end after the next run started ({})",
                start_said(next)?
            ),
            [("at", at.clone()), ("next_start", next.start_text.clone())],
        )));
    }
    Ok(Ok((found.run.clone(), when)))
}

/// `worker._operate`'s `timer` with an `action`: `timers.mark` of the owner's timer, by this run on
/// the owner's direction (the request it carries).
#[allow(clippy::too_many_arguments, reason = "the mark's own arguments")]
fn mark(
    rec: &mut Rec<'_, '_>,
    grant: Option<&Grant>,
    w: &crate::turns::Who,
    args: &Py,
    world: &mut World<'_>,
    root: &str,
    block: &str,
    part: &Py,
    action: &Py,
    owner: Option<String>,
    path: &str,
) -> R<Result<Answer, Denied>> {
    let agent = grant.is_some();
    let (parent, execution) = match grant {
        Some(grant) => {
            let execution = grant.execution.clone().filter(|e| !e.is_empty());
            let (Some(parent), Some(execution)) = (w.parent.clone(), execution) else {
                return Ok(Ok(structured(
                    "timer",
                    "lineage",
                    "this execution carries no request, so there is no owner's direction to mark a \
                     timer on; you start or stop a timer only when the owner asked you to"
                        .into(),
                    vec![
                        "leave the timer to the owner".into(),
                        "say in your answer that it should be marked".into(),
                    ],
                    Some("the owner, who marks their own timers".into()),
                )));
            };
            (Some(parent), Some(execution))
        }
        None => (None, None),
    };
    let replaces = replaces_arg(args)?;
    if agent
        && args
            .get("op")
            .is_some_and(|op| !matches!(op, Py::None) && op != &Py::str(""))
    {
        return fwd("a mark under its own conversation key (anchors.keyed)");
    }
    let at = args.get("at").cloned().unwrap_or(Py::None);
    let asked_run = args.get("run").cloned().unwrap_or(Py::None);
    let reason = args.get("reason").cloned().unwrap_or(Py::None);
    let by = w.actor.clone();
    held!(fill::one(&mut scope(rec), &by, "participant", "participant"));
    let Some(owner) = owner else {
        return Ok(Err(deny(
            if agent {
                "this record names no owner, so no owner's direction can be checked; nothing was \
                 marked"
            } else {
                "this record names no owner, so whose timer this is cannot be told"
            }
            .into(),
            [],
        )));
    };
    held!(fill::one(&mut scope(rec), root, fill::CONTRIBUTION, "Turn"));
    let root = held!(fill::post_root(&mut scope(rec), root));
    held!(fill::inert_saying(
        &mut scope(rec),
        &root,
        "the post this timer is in was deleted, so it takes no new marks; what was already \
         marked is kept as history",
    ));
    let action = match action {
        Py::Str(a) if timers::ACTIONS.contains(&a.as_str()) => a.clone(),
        _ => {
            return Ok(Err(deny(
                format!("a timer mark is one of: {}", timers::ACTIONS.join(", ")),
                [("action", action.clone())],
            )));
        }
    };
    if let Err(refused) = the_timer(rec, world, &root, part, block, path)? {
        return Ok(Err(refused));
    }
    let direction = match (&parent, &execution) {
        (Some(parent), Some(execution)) => {
            match directed(rec, parent, &by, &owner, &root, block, execution)? {
                Ok(d) => d,
                Err(refused) => return Ok(Ok(refused)),
            }
        }
        _ => Py::None,
    };
    let holder = if agent { owner.clone() } else { by.clone() };
    let now = world.now;
    let mut sid = held!(timers::ledger(&mut scope(rec), &root, block, &holder, part));
    let marks = match &sid {
        Some(s) => held!(timers::marks_in(&mut scope(rec), s)),
        None => Vec::new(),
    };
    let (runs, _) = held!(timers::runs_of(&marks, now));
    let going = runs.last().filter(|r| r.state != timers::State::Stopped);
    if !matches!(at, Py::None) && action != "stop" {
        return Ok(Err(deny(
            format!(
                "a {action} is marked when it happens; only a stop says another time (when a run \
                 really ended)"
            ),
            [("action", Py::str(&action))],
        )));
    }
    if !replaces.is_empty() && action != "stop" {
        return Ok(Err(deny(
            "only a stop replaces a mark: a corrected stop".into(),
            [("action", Py::str(&action))],
        )));
    }
    let mut problems: Vec<Py> = Vec::new();
    let mut target: Option<String> = None;
    let mut written = action.clone();
    let mut why = reason;
    let mut fresh: Option<String> = None;
    let mut when = now;
    match action.as_str() {
        "start" => {
            if !matches!(asked_run, Py::None) {
                return Ok(Err(deny("a start begins a run of its own".into(), [])));
            }
            if let Some(g) = going.filter(|g| g.state == timers::State::Running) {
                target = Some(g.run.clone());
                problems.push(Py::Str(format!(
                    "the timer was already running, since {}; this start is kept, and the run \
                     goes on from its first start",
                    start_said(g)?
                )));
            }
        }
        "stop" => {
            let (run, at) = match stop_of(&marks, &runs, going, &asked_run, &replaces, &at, now)? {
                Ok(got) => got,
                Err(refused) => return Ok(Err(refused)),
            };
            target = Some(run);
            when = at;
        }
        _ => {
            if !matches!(asked_run, Py::None)
                && going.is_none_or(|g| asked_run.as_str() != Some(g.run.as_str()))
            {
                return Ok(Err(deny(
                    format!("a {action} belongs to the run going now"),
                    [("run", asked_run.clone())],
                )));
            }
            let Some(g) = going else {
                return Ok(Err(deny(
                    format!("nothing is running, so there is nothing to {action}"),
                    [("action", Py::str(&action))],
                )));
            };
            if g.state == timers::State::Forgotten {
                if action != "continue" {
                    return Ok(Err(deny(
                        "this run was forgotten at its check-in, so it has no box going".into(),
                        [("action", Py::str(&action))],
                    )));
                }
                fresh = Some(g.run.clone());
                written = "start".into();
                why = Py::Str(format!(
                    "started fresh: the run before was forgotten at its check-in ({})",
                    iso_of(g.check_in)?
                ));
            } else {
                target = Some(g.run.clone());
            }
        }
    }
    let run = Run {
        grant,
        parent,
        actor: by.clone(),
        wrote: w.wrote.clone(),
    };
    let sid = match sid.take() {
        Some(s) => s,
        None => match open_ledger(rec, world, &run, &root, block, part, &holder, path)? {
            Ok(s) => s,
            Err(refused) => return Ok(Err(refused)),
        },
    };
    let at_text = iso_of(when)?;
    let why = match why {
        Py::Str(t) if !t.trim_matches(is_py_space).is_empty() => Py::Str(t),
        _ => Py::None,
    };
    let mid = run.entry(
        rec,
        world,
        TIMER_MARK,
        pyjson::dict([
            ("set", Py::str(&sid)),
            ("action", Py::str(&written)),
            ("at", Py::str(&at_text)),
            ("run", Py::opt_str(target.as_deref())),
            ("replaces", Py::List(replaces.iter().map(Py::str).collect())),
            ("reason", why),
            ("problems", Py::List(problems.clone())),
            ("direction", direction.clone()),
        ]),
    )?;
    link(rec, world, &mid, &sid, IN_RESPONSE_SET, "a mark on this timer", &run.actor, &run.wrote)?;
    for r in &replaces {
        link(rec, world, &mid, r, SUPERSEDES, "a corrected stop", &run.actor, &run.wrote)?;
    }
    let conv = held!(fill::conversation_of(&mut scope(rec), &root));
    let mut about = vec![Py::str(&mid), Py::str(&sid)];
    about.extend(replaces.iter().map(Py::str));
    let mut detail = pyjson::dict([
        ("set", Py::str(&sid)),
        ("block", Py::str(block)),
        ("action", Py::str(&written)),
        ("holder", Py::str(&holder)),
    ]);
    if written != action {
        detail.set("asked", Py::str(&action));
    }
    if direction.truthy() {
        detail.set("direction", direction);
    }
    run.act(rec, world, "timer-marked", conv.as_deref(), &root, about, detail)?;
    let mut out = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("mark", Py::str(&mid)),
        ("set", Py::str(&sid)),
        ("action", Py::str(&written)),
        ("at", Py::str(&at_text)),
        ("run", Py::str(target.as_deref().unwrap_or(&mid))),
        ("holder", Py::str(&holder)),
        ("problems", Py::List(problems)),
    ]);
    if let Some(forgotten) = fresh {
        out.set("asked", Py::str(&action));
        out.set("started_fresh", Py::Bool(true));
        out.set("forgotten", Py::str(&forgotten));
    }
    if action == "stop" {
        let now_marks = held!(timers::marks_in(&mut scope(rec), &sid));
        let heads = held!(timers::mark_heads(&now_marks));
        let mut torn: Vec<String> = heads
            .into_iter()
            .filter(|m| {
                m.body.get("action").and_then(Py::as_str) == Some("stop")
                    && m.body.get("run").and_then(Py::as_str) == target.as_deref()
                    && m.id != mid
            })
            .map(|m| m.id.clone())
            .collect();
        if !torn.is_empty() {
            torn.push(mid.clone());
            torn.sort();
            out.set("conflict", Py::List(torn.iter().map(Py::str).collect()));
        }
    }
    if agent {
        out.set("note", Py::str(MARKED_NOTE));
    }
    Ok(Ok(Answer {
        status: 200,
        body: out,
    }))
}

/// The owner's HTTP timer door, over the same mark writer as the agent tool.  The caller has
/// already checked the route body and operation key; this adds Python's owner-door result shape.
#[allow(clippy::too_many_arguments, reason = "the timer mark's own arguments")]
pub(crate) fn owner_mark(
    rec: &mut Rec<'_, '_>,
    args: &Py,
    world: &mut World<'_>,
    root: &str,
    block: &str,
    part: &Py,
    action: &Py,
    path: &str,
) -> R<Answer> {
    let Some(by) = owner(rec)? else {
        return Ok(Answer {
            status: 400,
            body: pyjson::dict([
                (
                    "error",
                    Py::str("this record names no owner, so whose timer this is cannot be told"),
                ),
                ("kind", Py::str("_BadRequest")),
            ]),
        });
    };
    let who = crate::turns::Who {
        actor: by.clone(),
        parent: None,
        here: None,
        wrote: Some(crate::versions::UNATTRIBUTED.into()),
    };
    let marked = mark(
        rec,
        None,
        &who,
        args,
        world,
        root,
        block,
        part,
        action,
        Some(by.clone()),
        path,
    )?;
    let mut answer = match marked {
        Ok(answer) => answer,
        Err(Denied { mut refusal, .. }) => {
            refusal.set("refused", Py::Bool(true));
            return Ok(Answer {
                status: 422,
                body: refusal,
            });
        }
    };
    if let Py::Dict(items) = &mut answer.body {
        items.retain(|(key, _)| key != "ok" && key != "note");
    }
    Ok(answer)
}

pub(crate) fn owner_timer_state(
    rec: &mut Rec<'_, '_>,
    world: &World<'_>,
    root: &str,
    block: &str,
    holder: &str,
    part: &Py,
    zone: &Zone,
    path: &str,
) -> R<Result<Py, Py>> {
    let root = match got_whole(fill::post_root(&mut scope(rec), root))? {
        Ok(root) => root,
        Err(refused) => return Ok(Err(refused.refusal)),
    };
    Ok(got_whole(timers::timer_state(
        &mut scope(rec),
        checker(world, path),
        &Asked {
            post: &root,
            block,
            holder,
            part,
        },
        world.now,
        zone,
    ))?
    .map_err(|refused| refused.refusal))
}

// -- a proposal (P2b's interpretation) -------------------------------------------------------------

/// `responses.OWN_WORDS`.
const OWN_WORDS: &str = "own-words";
/// `responses.INTERPRETATION`.
const INTERPRETATION: &str = "interpretation";

/// A whole number of a passage, as far as Rust holds it.
fn whole(v: Option<&Py>) -> R<Option<i64>> {
    match v {
        Some(Py::Int(d)) => match d.parse::<i64>() {
            Ok(n) => Ok(Some(n)),
            Err(_) => fwd("a passage offset beyond what Rust counts"),
        },
        _ => Ok(None),
    }
}

/// `graphemes.boundaries(text)`, as code-point offsets: every extended grapheme cluster's end.
fn boundaries(text: &str) -> std::collections::HashSet<usize> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut out = std::collections::HashSet::from([0]);
    let mut at = 0;
    for g in text.graphemes(true) {
        at += g.chars().count();
        out.insert(at);
    }
    out
}

/// `graphemes.utf16_to_codepoint(text, offset)`.
fn utf16_to_codepoint(text: &str, offset: i64) -> Result<i64, String> {
    if offset < 0 {
        return Err("a UTF-16 offset is not negative".into());
    }
    let mut units: i64 = 0;
    let mut count: i64 = 0;
    for (i, ch) in text.chars().enumerate() {
        if units == offset {
            return Ok(i as i64);
        }
        units += ch.len_utf16() as i64;
        if units > offset {
            return Err(format!(
                "UTF-16 offset {offset} falls inside a surrogate pair (code point {i})"
            ));
        }
        count += 1;
    }
    if units == offset {
        return Ok(count);
    }
    Err(format!("UTF-16 offset {offset} is past the end of the text"))
}

/// `responses._passage(text, passage)`: the cited passage as stored, or the refusal's words.
fn passage_of(text: &str, passage: &Py) -> R<Result<Py, String>> {
    if !passage.is_dict() {
        return Ok(Err(
            "an interpretation cites the passage it came from: {start, end, unit, expected_excerpt}"
                .into(),
        ));
    }
    let (Some(mut start), Some(mut end)) = (whole(passage.get("start"))?, whole(passage.get("end"))?)
    else {
        return Ok(Err("a passage's start and end are integers".into()));
    };
    let unit = passage.get("unit").cloned().unwrap_or_else(|| Py::str("codepoint"));
    match unit.as_str() {
        Some("codepoint") => {}
        Some("utf16") => {
            start = match utf16_to_codepoint(text, start) {
                Ok(n) => n,
                Err(e) => return Ok(Err(e)),
            };
            end = match utf16_to_codepoint(text, end) {
                Ok(n) => n,
                Err(e) => return Ok(Err(e)),
            };
        }
        _ => return Ok(Err("unit is 'codepoint', or 'utf16' as a browser counts".into())),
    }
    let length = text.chars().count() as i64;
    if !(0 <= start && start < end && end <= length) {
        return Ok(Err("the passage is not inside these words (a passage is non-empty)".into()));
    }
    let edges = boundaries(text);
    for edge in [start, end] {
        if !edges.contains(&(edge as usize)) {
            return Ok(Err("the passage edge splits a user-perceived character".into()));
        }
    }
    let excerpt: String = text.chars().skip(start as usize).take((end - start) as usize).collect();
    if passage.get("expected_excerpt").and_then(Py::as_str) != Some(excerpt.as_str()) {
        return Ok(Err(
            "the excerpt you saw does not match these words at that passage; nothing was proposed"
                .into(),
        ));
    }
    Ok(Ok(pyjson::dict([
        ("start", Py::int(start)),
        ("end", Py::int(end)),
        ("unit", Py::str("codepoint")),
    ])))
}

/// What a proposal says it proposes, as `answer`'s arguments give it.
enum Proposes {
    SetField { field: String, value: Py },
    AddRow(Py),
    AddField(Py),
}

/// `responses._proposal(corpus, sb, root, proposes)`: (what is kept, the field it maps to, the
/// check of a proposed value).
#[allow(clippy::type_complexity)]
fn proposal(
    rec: &mut Rec<'_, '_>,
    world: &World<'_>,
    set: &fill::Set,
    proposes: &Proposes,
    path: &str,
) -> R<Result<(Py, Py, Option<Py>), Answer>> {
    let part = set.part();
    let block = match set.block() {
        Ok(b) => b.to_owned(),
        Err(e) => return got(Err(e)),
    };
    match proposes {
        Proposes::SetField { field, value } => {
            let (check, _) = take!(fill::block_check(
                &mut scope(rec),
                checker(world, path),
                &set.root,
                &part,
                &block,
                pyjson::dict([(field.as_str(), value.clone())]),
            ));
            take!(fill::refuse_unsaveable(&check, &block));
            let mapped = check
                .get("fields")
                .and_then(Py::as_list)
                .and_then(|fs| fs.iter().find(|f| f.get("id").and_then(Py::as_str) == Some(field)))
                .cloned()
                .unwrap_or(Py::None);
            let kept = take!(fill::recorded_check(&check, field));
            Ok(Ok((
                pyjson::dict([
                    ("type", Py::str("set-field")),
                    ("field", Py::str(field)),
                    ("value", value.clone()),
                ]),
                mapped,
                Some(kept),
            )))
        }
        Proposes::AddRow(row) => {
            let fine = match row {
                Py::Dict(items) => {
                    !items.is_empty()
                        && items.iter().all(|(k, v)| !k.is_empty() && matches!(v, Py::Str(_)))
                }
                _ => false,
            };
            if !fine {
                return Ok(Err(plain_refusal(
                    "a proposed row is an object of column names to text, with at least one".into(),
                )));
            }
            Ok(Ok((
                pyjson::dict([("type", Py::str("add-row")), ("row", row.clone())]),
                Py::None,
                None,
            )))
        }
        Proposes::AddField(spec) => {
            let said = |k: &str| match spec.get(k) {
                Some(Py::Str(t)) => !t.trim_matches(is_py_space).is_empty(),
                _ => false,
            };
            if !spec.is_dict() || !said("id") || !said("kind") {
                return Ok(Err(plain_refusal(
                    "a proposed field says at least its id and its kind: {id, kind, label?}".into(),
                )));
            }
            let id = spec.get("id").and_then(Py::as_str).unwrap_or_default().to_owned();
            let now = take!(fill::fields_now(
                &mut scope(rec),
                checker(world, path),
                &set.root,
                &part,
                &block
            ));
            if now
                .as_ref()
                .is_some_and(|fields| fields.iter().any(|(f, _)| *f == id))
            {
                return Ok(Err(plain_refusal("the form already has a field with that id".into())));
            }
            Ok(Ok((
                pyjson::dict([("type", Py::str("add-field")), ("field", spec.clone())]),
                Py::None,
                None,
            )))
        }
    }
}

/// `worker._propose_on_owner_form` and `responses.interpret`: a proposal quoting somebody's own
/// words in the block's shared set, pending until they confirm it.
#[allow(clippy::too_many_arguments, reason = "the proposal's own arguments")]
fn propose(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    run: &Run<'_>,
    args: &Py,
    root: &str,
    sid: &str,
    block: &str,
    part: &Py,
    owner: Option<&str>,
    proposes: &Proposes,
    path: &str,
) -> R<Answer> {
    let actor = run.actor.as_str();
    let sid = if sid.is_empty() {
        let mut found = None;
        for s in take!(fill::sets_on(&mut scope(rec), root)) {
            let b = &s.body;
            let stored_part = match b.get("part") {
                None => Py::int(0),
                Some(p) if !p.truthy() => Py::int(0),
                Some(p @ Py::Int(_)) => p.clone(),
                Some(_) => return fwd("a set's part Python compares its own way"),
            };
            if stored_part == *part
                && b.get("block").and_then(Py::as_str) == Some(block)
                && b.get("mode").and_then(Py::as_str) == Some("shared")
                && matches!(b.get("started_from"), None | Some(Py::None))
            {
                found = Some(s.id);
                break;
            }
        }
        found
    } else {
        Some(sid.to_owned())
    };
    let heads: Vec<fill::Member> = match &sid {
        Some(sid) => {
            let every = take!(fill::members(&mut scope(rec), sid, OWN_WORDS));
            let refs: Vec<&fill::Member> = every.iter().collect();
            take!(fill::words_heads(&refs))
                .into_iter()
                .filter(|w| match owner {
                    Some(o) => w.by.as_deref() == Some(o),
                    None => w.by.as_deref() != Some(actor),
                })
                .cloned()
                .collect()
        }
        None => Vec::new(),
    };
    let whose = if owner.is_some() { "the owner's" } else { "somebody else's" };
    let lead = if owner.is_some() {
        format!(
            "the block is in a post addressed to the owner ({root}), so only the owner answers it; \
             you may propose an answer for them to confirm, quoting the passage of their own words \
             it comes from. "
        )
    } else {
        "a new row or a new field is proposed, never written into the post, and a proposal \
         quotes the passage of somebody else's own words in the block it comes from. "
            .to_owned()
    };
    let (Some(sid), false) = (sid, heads.is_empty()) else {
        let who = if owner.is_some() {
            "They have written no own words"
        } else {
            "Nobody else has written own words"
        };
        return Ok(plain_refusal(format!(
            "{lead}{who} in this block yet, so there is nothing to quote and nothing was \
             recorded. Say what you would propose in your reply instead"
        )));
    };
    let words = text_arg(args, "words")?;
    let passage = args.get("passage").cloned().unwrap_or(Py::None);
    let mut offered = Vec::new();
    for w in &heads {
        let Some(Py::Str(t)) = w.body.get("text") else {
            return fwd("own words Python counts its own way");
        };
        offered.push(format!("{} ({} code points)", w.id, t.chars().count()));
    }
    let offered = offered.join("; ");
    if words.is_empty() || !passage.is_dict() {
        return Ok(plain_refusal(format!(
            "{lead}Name `words` ({whose} own words: {offered}) and `passage` {{start, end, \
             expected_excerpt}}, as `resolve` on the response set shows them. Nothing was recorded"
        )));
    }
    let named = rec.entry(&words)?;
    let theirs = named.as_ref().is_some_and(|e| match owner {
        Some(o) => e.attributed_to.as_deref() == Some(o),
        None => e.attributed_to.as_deref() != Some(actor),
    });
    if !theirs {
        return Ok(plain_refusal(format!(
            "{lead}{} is not {whose} own words in this block ({offered}). Nothing was recorded",
            repr(&words)?
        )));
    }
    // `responses.interpret`.
    take!(fill::one(&mut scope(rec), actor, "participant", "participant"));
    let set = take!(fill::read_set(&mut scope(rec), &sid));
    let root = set.root.clone();
    take!(fill::inert(&mut scope(rec), &root));
    let w = take!(fill::one(&mut scope(rec), &words, OWN_WORDS, "own words"));
    if w.body.get("set").and_then(Py::as_str) != Some(sid.as_str()) {
        return Ok(plain_refusal("those own words are in another response set".into()));
    }
    if w.by.as_deref() == Some(actor) {
        return Ok(plain_refusal(
            "these are your own words: an interpretation is somebody else's reading of them, for \
             you to confirm. Answer the field yourself instead"
                .into(),
        ));
    }
    let Some(Py::Str(text)) = w.body.get("text") else {
        return fwd("own words Python reads its own way");
    };
    let cited = match passage_of(text, &passage)? {
        Ok(c) => c,
        Err(e) => return Ok(plain_refusal(e)),
    };
    let (kept, mapped, check) = match proposal(rec, world, &set, proposes, path)? {
        Ok(p) => p,
        Err(refused) => return Ok(refused),
    };
    let (version, _) = take!(fill::current_version(&mut scope(rec), &root));
    let mut body = pyjson::dict([
        ("set", Py::str(&sid)),
        ("words", Py::str(&words)),
        ("passage", cited.clone()),
        ("proposes", kept.clone()),
        ("version", Py::str(&version)),
        ("mapped", mapped),
    ]);
    if let Some(c) = &check {
        body.set("check", c.clone());
    }
    let iid = run.entry(rec, world, INTERPRETATION, body)?;
    link(rec, world, &iid, &sid, IN_RESPONSE_SET, "an interpretation in this set", &run.actor, &run.wrote)?;
    let conv = take!(fill::conversation_of(&mut scope(rec), &root));
    let kind = kept.get("type").cloned().unwrap_or(Py::None);
    run.act(
        rec,
        world,
        "interpretation-proposed",
        conv.as_deref(),
        &root,
        vec![Py::str(&iid), Py::str(&sid), Py::str(&words)],
        pyjson::dict([
            ("set", Py::str(&sid)),
            ("proposes", kind),
            ("for", Py::opt_str(w.by.as_deref())),
        ]),
    )?;
    let (s, e) = (
        whole(cited.get("start"))?.unwrap_or(0) as usize,
        whole(cited.get("end"))?.unwrap_or(0) as usize,
    );
    let excerpt: String = text.chars().skip(s).take(e.saturating_sub(s)).collect();
    let mut out = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("proposed", Py::Bool(true)),
        ("interpretation", Py::str(&iid)),
        ("set", Py::str(&sid)),
        ("words", Py::str(&words)),
        ("excerpt", Py::Str(excerpt)),
        ("for", Py::opt_str(w.by.as_deref())),
        ("version", Py::str(&version)),
    ]);
    if let Some(c) = check {
        out.set("checked", Py::Bool(true));
        out.set("problems", c.get("problems").cloned().unwrap_or(Py::None));
    }
    out.set("revision", Py::str(&iid));
    out.set(
        "note",
        Py::Str(format!(
            "recorded as YOUR PROPOSAL, quoting {whose} words, not as an answer: it is pending \
             until the owner confirms, changes or declines it, and it marks nothing ready and \
             wakes nobody. `resolve` the response set to see its state"
        )),
    );
    Ok(Answer {
        status: 200,
        body: out,
    })
}
