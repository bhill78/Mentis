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
//! **Forwarded, with nothing written** (Python words or does them): a proposal (`row`,
//! `new_field`, or any answer on a block in a post addressed to the owner: P2b's interpretation,
//! `_propose_on_owner_form`); an inner conversation key (`op`); a mark (`timer` with `action`);
//! arguments of a shape Python's `str()`/`list()` would spell its own way; and whatever
//! `fill`/`timers` leave to Python ([`fill::Stop::Unowned`]).

use mentis_ops::fill::{self, ANSWER, Checker, IN_RESPONSE_SET, RESPONDS_TO, RESPONSE_SET};
use mentis_ops::timers::{self, Asked, Zone};
use mentis_record::pyjson::{self, Py};
use mentis_record::write::EntryRecord;

use crate::artifacts::{Grant, InTxn, R, Rec, fwd, repr, text_arg};
use crate::conversation_interactions::check_where;
use crate::leases::{Answer, is_py_space, plain_refusal};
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
        tx: &mut *rec.tx,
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
    grant: &'g Grant,
    parent: String,
    actor: String,
    wrote: Option<String>,
}

impl Run<'_> {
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
        act(
            rec,
            world,
            &self.actor,
            what,
            conversation,
            Some(turn),
            Some((&self.grant.execution, &self.grant.runtime)),
            Py::None,
            Some(&self.parent),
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
    if row.is_some() || new_field.is_some() {
        return fwd("a proposal (_propose_on_owner_form)");
    }
    let field = match args.get("field") {
        Some(Py::Str(f)) if !f.is_empty() => f.clone(),
        _ => {
            return Ok(plain_refusal(
                "name the `field` to answer, as `resolve` on the post or its response set lists \
                 it, or propose a `row` or a `new_field`"
                    .into(),
            ));
        }
    };
    let Some(value) = args.get("value").cloned() else {
        return Ok(plain_refusal("an answer needs a `value`".into()));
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
    if let Err(refused) = check_where(rec, grant, Some(&conversation), false, &w, "answer")? {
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
    if addressed {
        return fwd("an answer on a block addressed to the owner (_propose_on_owner_form)");
    }
    let run = Run {
        grant,
        parent,
        actor: w.actor.clone(),
        wrote: w.wrote.clone(),
    };
    let path = world.window.bundle_text();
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
    if let Err(refused) = check_where(rec, grant, Some(&conversation), false, &w, "timer")? {
        return Ok(refused);
    }
    if action.is_some() {
        return fwd("a timer mark");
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
