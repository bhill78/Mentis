//! `request_input` on the Turn-writing core's job (M3): the carried work waits for the owner's
//! input on a block. One `kind="input"` expectation of the owner (or, with no owner recorded, of
//! the requester) on the block's post, caused by the carried request and naming the response set
//! and the marked-ready entries it already holds, and the `input-requested` act. No Turn.
//!
//! A block with no set yet has one opened (`responses.open_set`): its rules checked first with the
//! UI's own fill check (`checkAnswers`, the render engine's `mentisAnswers`), every refusal in
//! Python's words, then the set, its `responds-to` link and `response-set-opened`. An earlier wait
//! of the request on the same set that is not answered yet (`_input_given`: a marked-ready since it,
//! by the person it is owed by, or their withdrawal) is answered as Python answers it, with nothing
//! written.
//!
//! **Forwarded before anything is written** (the job rolls back regardless): a post with versions
//! or a deletion on its line (`post_root`, `inert_refusal`), a post whose block part the set's
//! `state` could not read, a fill check the engine could not run (Python words its exception), a
//! `part` given as `True` or `False`, a carried request that isn't an expectation, and a `because`
//! that is neither text nor a whole number (Python stores a number as its text; a list or an object
//! fails in its store).

use mentis_record::pyjson::{self, Py};
use mentis_record::write::EntryRecord;
use mentis_record::{Flow, Param};

use crate::artifacts::{Act, Grant, R, Rec, fwd, repr, text_arg};
use crate::leases::{Answer, plain_refusal, structured};
use crate::turns::{
    EXPECTATION, IN_CONVERSATION, SUPERSEDES, World, act, definition, link, links_from, owner, who,
};

const RESPONSE_SET: &str = "response-set";
const ANSWER: &str = "answer";
const MARKED_READY: &str = "marked-ready";
const RESPONDS_TO: &str = "responds-to";
const IN_RESPONSE_SET: &str = "in-response-set";
const INPUT: &str = "input";
const CONVERSATION_OPENED: &str = "conversation-opened";

/// An entry's `recorded_at`, for `_members`' order.
const RECORDED_AT: &str = "SELECT recorded_at FROM entry WHERE id = ?1";

pub const STATEMENTS: [&str; 1] = [RECORDED_AT];

fn recorded_at(rec: &mut Rec<'_, '_>, id: &str) -> R<f64> {
    let mut at = f64::NAN;
    rec.tx.query(RECORDED_AT, &[Param::Text(id)], &mut |row| {
        at = match row.value(0)? {
            mentis_record::Value::Real(x) => x,
            mentis_record::Value::Integer(n) => n as f64,
            _ => f64::NAN,
        };
        Ok(Flow::Stop)
    })?;
    if at.is_nan() {
        return fwd("an entry whose recorded_at isn't a number");
    }
    Ok(at)
}

/// `cv.conversation_of(turn)`.
fn conversation_of(rec: &mut Rec<'_, '_>, turn: &str) -> R<Option<String>> {
    Ok(links_from(rec, turn, IN_CONVERSATION)?.into_iter().next().map(|(_, to)| to))
}

/// Whether a post stands alone on its line: no version and no deletion of it, so it is its own
/// root (`post_root`) and nothing makes it inert (`inert_refusal`).
fn alone(rec: &mut Rec<'_, '_>, post: &str) -> R<bool> {
    Ok(links_from(rec, post, SUPERSEDES)?.is_empty() && rec.links_to(post, SUPERSEDES)?.is_empty())
}

/// `responses._members(corpus, sid, kind)`: (id, body, by, at), by `recorded_at`, then link order.
/// A member of a set: (id, body, attributed_to, recorded_at).
pub(crate) type Member = (String, Py, Option<String>, f64);

pub(crate) fn members(rec: &mut Rec<'_, '_>, sid: &str, kind: &str) -> R<Vec<Member>> {
    let mut out = Vec::new();
    for (i, (_, from)) in rec.links_to(sid, IN_RESPONSE_SET)?.into_iter().enumerate() {
        let Some(from) = from else { continue };
        let Some(e) = rec.entry(&from)? else { continue };
        if e.family.as_deref() != Some("entry") || e.def_name.as_deref() != Some(kind) {
            continue;
        }
        let at = recorded_at(rec, &from)?;
        out.push((i, (from, e.body, e.attributed_to, at)));
    }
    out.sort_by(|a, b| a.1.3.total_cmp(&b.1.3).then(a.0.cmp(&b.0)));
    Ok(out.into_iter().map(|(_, m)| m).collect())
}

fn strings(v: Option<&Py>) -> R<Vec<String>> {
    match v {
        None | Some(Py::None) => Ok(Vec::new()),
        Some(Py::List(items)) => items
            .iter()
            .map(|i| match i {
                Py::Str(s) => Ok(s.clone()),
                _ => fwd("a list of references holding something else"),
            })
            .collect(),
        Some(v) if !v.truthy() => Ok(Vec::new()),
        Some(_) => fwd("references that aren't a list"),
    }
}

/// `responses.state(cv, sid)`, as far as `ready` and `marked_ready` read it.
fn ready_now(rec: &mut Rec<'_, '_>, sid: &str) -> R<Option<Py>> {
    let answers = members(rec, sid, ANSWER)?;
    let mut replaced: Vec<String> = Vec::new();
    for (_, body, _, _) in &answers {
        replaced.extend(strings(body.get("replaces"))?);
    }
    // `heads`: per field, in first-seen order, the answers nothing replaces.
    let mut heads: Vec<(Py, Vec<String>)> = Vec::new();
    for (id, body, _, _) in &answers {
        if replaced.contains(id) {
            continue;
        }
        let field = match body.get("field") {
            Some(f @ (Py::Str(_) | Py::None)) => f.clone(),
            _ => return fwd("an answer whose field this can't key"),
        };
        match heads.iter_mut().find(|(f, _)| *f == field) {
            Some((_, xs)) => xs.push(id.clone()),
            None => heads.push((field, vec![id.clone()])),
        }
    }
    let readies = members(rec, sid, MARKED_READY)?;
    let Some((last, body, by, at)) = readies.last().cloned() else {
        return Ok(None);
    };
    let mut covers: Vec<String> = heads
        .iter()
        .filter(|(_, xs)| xs.len() == 1)
        .map(|(_, xs)| xs[0].clone())
        .collect();
    covers.sort();
    let listed = body.get("answers").cloned().unwrap_or(Py::None);
    let mut said = match &listed {
        Py::List(_) => strings(Some(&listed))?,
        _ => return fwd("a marked-ready whose answers aren't a list"),
    };
    said.sort();
    let conflict = heads.iter().any(|(_, xs)| xs.len() > 1);
    if said != covers || conflict {
        return Ok(None);
    }
    Ok(Some(pyjson::dict([
        ("entry", Py::str(last)),
        ("by", Py::opt_str(by.as_deref())),
        ("at", Py::Float(at)),
        ("answers", listed),
    ])))
}

/// `_where(asked)`: its own Conversation, or one opened under its request -- for a hand-started
/// session carrying a request (`session_work::carried_grant`), one its own execution opened.
fn where_refused(
    rec: &mut Rec<'_, '_>,
    asked: &str,
    here: Option<&str>,
    parent: &str,
    session: Option<&str>,
) -> R<Option<Answer>> {
    if here == Some(asked) {
        return Ok(None);
    }
    let is = rec.entry(asked)?.is_some_and(|e| {
        e.family.as_deref() == Some("entry") && e.def_name.as_deref() == Some("conversation")
    });
    if !is {
        return Ok(Some(plain_refusal(format!(
            "{} is not a Conversation in this record",
            repr(asked)?
        ))));
    }
    let opened = match session {
        Some(execution) => rec.of_execution(execution)?,
        None => rec.children(parent)?,
    };
    let mine = opened
        .iter()
        .any(|a| a.is(CONVERSATION_OPENED) && a.conversation.as_deref() == Some(asked));
    if mine {
        return Ok(None);
    }
    // Python says this one in its own sentence beside the structured words.
    fwd("a Conversation this run may not act in (its place refusal)")
}

/// `cv.expectation_state(a)["response_present"]` of an input wait: its set marked ready since the
/// wait was declared, by the person it is owed by, or their withdrawal of it (`_input_given`).
fn input_given(rec: &mut Rec<'_, '_>, a: &Act) -> R<bool> {
    let responder = crate::session_work::assigned_carrier(rec, a)?.0;
    let Some(responder) = responder.filter(|r| !r.is_empty()) else {
        return Ok(false);
    };
    for m in crate::outcomes::own_acts(rec, &a.id)? {
        if m.is("expectation-met")
            && m.actor.as_deref() == Some(responder.as_str())
            && m.detail_get("withdrawn")?.is_some_and(Py::truthy)
        {
            return Ok(true);
        }
    }
    let sid = match a.detail_get("response_set")? {
        None => return Ok(false),
        Some(v) if !v.truthy() => return Ok(false),
        Some(Py::Str(s)) => s.clone(),
        Some(_) => return fwd("a wait naming its set by something odd"),
    };
    let before = strings(a.detail_get("ready_before")?)?;
    for (id, _, by, _) in members(rec, &sid, MARKED_READY)? {
        if !before.contains(&id) && by.as_deref() == Some(responder.as_str()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `stored == asked` of a set's `part` and the one asked for (Python's `==`: a whole number, or a
/// float equal to one). `True` and `False` compare as numbers there, so they forward.
fn same_part(stored: Option<&Py>, asked: &Py) -> R<bool> {
    let stored = stored.unwrap_or(&Py::None);
    Ok(match (stored, asked) {
        (Py::Int(a), Py::Int(b)) => match (a.parse::<i128>(), b.parse::<i128>()) {
            (Ok(a), Ok(b)) => a == b,
            _ => return fwd("a part too large to compare"),
        },
        (Py::Int(a), Py::Float(b)) | (Py::Float(b), Py::Int(a)) => match a.parse::<i64>() {
            Ok(a) => (a as f64) == *b && (a as f64) as i64 == a,
            Err(_) => return fwd("a part too large to compare"),
        },
        (Py::Float(a), Py::Float(b)) => a == b,
        (Py::Bool(_), _) | (_, Py::Bool(_)) => return fwd("a part Python compares as a number"),
        (a, b) => a == b,
    })
}

/// `responses.open_set(cv, post, block=block, part=part, by=actor)` of a post that stands alone:
/// the shared set for the block if one is open, else one opened, the block's rules checked first.
/// A refusal is Python's (`Refused`'s `error`, which the op says as `NotPermitted`).
fn open_set(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    by: &str,
    post: &str,
    block: &str,
    part: &Py,
    wrote: &Option<String>,
) -> R<Result<String, Answer>> {
    let participant = rec.entry(by)?.is_some_and(|e| {
        e.family.as_deref() == Some("entry") && e.def_name.as_deref() == Some("participant")
    });
    if !participant {
        return fwd("a run whose Participant the record doesn't hold as one");
    }
    let turn = rec.entry(post)?;
    match &turn {
        Some(e) if e.family.as_deref() == Some("entry") && e.def_name.as_deref() == Some("contribution") => {}
        Some(e) if e.family.as_deref() == Some("entry") => {
            return Ok(Err(plain_refusal(format!("{post} is not a Turn"))));
        }
        _ => return Ok(Err(plain_refusal("the record holds no such Turn".into()))),
    }
    for (_, from) in rec.links_to(post, RESPONDS_TO)? {
        let Some(from) = from else { continue };
        let Some(e) = rec.entry(&from)? else { continue };
        if e.def_name.as_deref() != Some(RESPONSE_SET) {
            continue;
        }
        let b = &e.body;
        if same_part(b.get("part"), part)?
            && b.get("block").and_then(Py::as_str) == Some(block)
            && b.get("mode").and_then(Py::as_str) == Some("shared")
            && matches!(b.get("holder"), None | Some(Py::None))
            && !b.get("started_from").is_some_and(Py::truthy)
        {
            return Ok(Ok(from));
        }
    }
    // `_block_check`: the part's text on the post's current version (the post itself: it stands
    // alone), then the fill rules for no values.
    let index = match part {
        Py::Int(n) => n.parse::<usize>().ok(),
        _ => None,
    };
    let parts = match turn.as_ref().and_then(|e| e.body.get("parts")) {
        Some(Py::List(items)) => items.clone(),
        None | Some(Py::None) => Vec::new(),
        Some(_) => return fwd("a Turn whose parts aren't a list"),
    };
    let text = match index.and_then(|i| parts.get(i)) {
        Some(p) if p.is_dict() && p.get("type").and_then(Py::as_str) == Some("text") => {
            match p.get("text") {
                Some(Py::Str(t)) => Some(t.clone()),
                None | Some(Py::None) => None,
                Some(_) => return fwd("a text part whose text `str()` would spell"),
            }
        }
        _ => None,
    };
    let Some(text) = text else {
        return Ok(Err(plain_refusal("that post has no such text part".into())));
    };
    let asked = pyjson::dict([
        ("text", Py::str(&text)),
        ("name", Py::str(block)),
        ("values", Py::Dict(Vec::new())),
    ]);
    let answer = world
        .window
        .engines()
        .answers(world.bundle, &asked.dumps())
        .map_err(|_| crate::artifacts::Stop::Forward("a fill check the engine could not run"))?;
    let check = match pyjson::loads(&answer) {
        Some(c @ Py::Dict(_))
            if matches!(c.get("found"), Some(Py::Bool(_)))
                && matches!(c.get("fields"), Some(Py::List(_))) =>
        {
            c
        }
        _ => return fwd("a fill check's malformed result (Python words it)"),
    };
    // `_refuse_unsaveable`.
    if check.get("found") == Some(&Py::Bool(false)) {
        return Ok(Err(plain_refusal(format!("no block in this post says name={block}"))));
    }
    match check.get("saveable") {
        Some(Py::Bool(true)) => {}
        Some(Py::Bool(false)) => {
            let why = strings(check.get("why"))?;
            return Ok(Err(plain_refusal(format!(
                "what is filled in this block cannot be saved: {}",
                why.join("; ")
            ))));
        }
        _ => return fwd("a fill check saying nothing of what is saveable"),
    }
    match check.get("refused") {
        Some(v) if !v.truthy() => {}
        Some(Py::List(items)) => {
            let mut said = Vec::new();
            for r in items {
                match r.get("msg") {
                    Some(Py::Str(m)) => said.push(m.clone()),
                    _ => return fwd("a fill refusal with no words"),
                }
            }
            return Ok(Err(plain_refusal(said.join("; "))));
        }
        _ => return fwd("a fill check whose refusals aren't a list"),
    }
    let Some((version, kind)) = definition(rec, RESPONSE_SET)? else {
        return fwd("no response-set Kind");
    };
    let body = pyjson::dict([
        ("post", Py::str(post)),
        ("version", Py::str(post)),
        ("part", part.clone()),
        ("block", Py::str(block)),
        ("type", check.get("type").cloned().unwrap_or(Py::None)),
        ("mode", Py::str("shared")),
        ("holder", Py::None),
    ]);
    match kind.get("fields") {
        None | Some(Py::None) => {}
        Some(Py::List(fields)) => {
            if let Py::Dict(items) = &body
                && !items.iter().all(|(k, _)| fields.iter().any(|f| f.as_str() == Some(k)))
            {
                return fwd("a response-set Kind whose fields don't hold a set (seam.write words it)");
            }
        }
        Some(_) => return fwd("a Kind's fields this can't read"),
    }
    let sid = (world.new_id)("ent");
    rec.tx.append_entry(&EntryRecord {
        id: sid.clone(),
        family: "entry".into(),
        def_name: Some(RESPONSE_SET.into()),
        def_version: Some(version),
        body,
        attributed_to: by.into(),
        written_by: wrote.clone(),
        recorded_at: world.now,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    })?;
    link(rec, world, &sid, post, RESPONDS_TO, "responds to this post", by, wrote)?;
    let conversation = conversation_of(rec, post)?;
    act(
        rec,
        world,
        by,
        "response-set-opened",
        conversation.as_deref(),
        Some(post),
        None,
        Py::None,
        None,
        vec![Py::str(&sid), Py::str(post)],
        pyjson::dict([
            ("block", Py::str(block)),
            ("part", part.clone()),
            ("mode", Py::str("shared")),
        ]),
    )?;
    rec.forget();
    Ok(Ok(sid))
}

/// The `request_input` branch.
pub(crate) fn request_input(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let w = who(grant)?;
    if !text_arg(args, "under")?.is_empty() {
        return Ok(if grant.scope == "manual-session" {
            structured(
                "request_input",
                "lineage",
                "`under` is not taken by request_input".into(),
                vec!["call request_input without `under`".into()],
                None,
            )
        } else {
            crate::artifacts::under_refused(args, "request_input")?.expect("under was named")
        });
    }
    let Some(parent) = w.parent.clone() else {
        return Ok(plain_refusal(
            "this execution carries no expectation, so there is no work to wait".into(),
        ));
    };
    let mut sid = text_arg(args, "set")?;
    // `args.get("part", 0)`, read only where a set is found or opened by its block.
    let part = match args.get("part") {
        None | Some(Py::None) => Py::int(0),
        Some(p) => p.clone(),
    };
    let root = if !sid.is_empty() {
        let Some(s) = rec.entry(&sid)?.filter(|e| e.def_name.as_deref() == Some(RESPONSE_SET)) else {
            return Ok(plain_refusal(format!("{} is not a response set", repr(&sid)?)));
        };
        match s.body.get("post") {
            Some(Py::Str(p)) => p.clone(),
            _ => return fwd("a response set naming no post"),
        }
    } else {
        let post = text_arg(args, "post")?;
        let block = text_arg(args, "block")?;
        if post.is_empty() || block.is_empty() {
            return Ok(plain_refusal(
                "name the block: its post and its name=, or its response set".into(),
            ));
        }
        if rec.entry(&post)?.is_some() && !alone(rec, &post)? {
            return fwd("a post with versions or a deletion on its line (post_root)");
        }
        post
    };
    let Some(conversation) = conversation_of(rec, &root)? else {
        return Ok(plain_refusal(format!("{} is not a post in a Conversation", repr(&root)?)));
    };
    let session =
        (grant.scope == "manual-session").then(|| grant.execution.as_deref().unwrap_or(""));
    if let Some(refused) = where_refused(rec, &conversation, w.here.as_deref(), &parent, session)?
    {
        return Ok(refused);
    }
    if !alone(rec, &root)? {
        return fwd("a post with versions or a deletion on its line (inert_refusal)");
    }
    if sid.is_empty() {
        // `open_set` finds the shared set for this block, or opens one.
        let block = text_arg(args, "block")?;
        match open_set(rec, world, &w.actor, &root, &block, &part, &w.wrote)? {
            Ok(found) => sid = found,
            Err(refused) => return Ok(refused),
        }
    }
    let Some(set) = rec.entry(&sid)? else {
        return fwd("a response set the record doesn't hold");
    };
    let sb = set.body;
    let Some(request) = rec.expectation(Some(&parent))? else {
        return fwd("a carried request that isn't an expectation (expectation_state raises)");
    };
    let asked_by = request.actor.clone();
    let owner = owner(rec)?;
    let of = owner.clone().or_else(|| asked_by.clone());
    if sb.get("mode").and_then(Py::as_str) == Some("each") {
        let holder = sb.get("holder").and_then(Py::as_str);
        if holder != of.as_deref() {
            return Ok(plain_refusal(
                "that response set is somebody else's own, so the owner cannot mark it ready; \
                 name the owner's set or a shared one"
                    .into(),
            ));
        }
    }
    for a in rec.children(&parent)? {
        if a.is(EXPECTATION)
            && a.detail_get("expects")?.and_then(Py::as_str) == Some(INPUT)
            && a.detail_get("response_set")?.and_then(Py::as_str) == Some(sid.as_str())
            && !input_given(rec, &a)?
        {
            return Ok(Answer {
                status: 200,
                body: pyjson::dict([
                    ("ok", Py::Bool(true)),
                    ("expectation", Py::str(&a.id)),
                    ("set", Py::str(&sid)),
                    ("post", Py::str(&root)),
                    ("of", Py::opt_str(of.as_deref())),
                    ("already", Py::Bool(true)),
                    (
                        "note",
                        Py::str("this work already waits for that input; nothing new was recorded"),
                    ),
                ]),
            });
        }
    }
    // `state(sid)` reads the block's part on the post's current version after the commit: a part
    // it can't read would fail there, so it forwards here.
    let set_part = match sb.get("part") {
        None => 0,
        Some(Py::Int(p)) => p.parse::<usize>().map_err(|_| crate::artifacts::Stop::Forward("a set's odd part"))?,
        Some(_) => return fwd("a set's part that isn't a whole number"),
    };
    let text_part = rec.entry(&root)?.is_some_and(|e| match e.body.get("parts") {
        Some(Py::List(parts)) => parts.get(set_part).is_some_and(|p| {
            p.is_dict() && p.get("type").and_then(Py::as_str) == Some("text")
        }),
        _ => false,
    });
    if !text_part || !sb.get("block").is_some_and(|b| matches!(b, Py::Str(_))) {
        return fwd("a set whose block state() can't read");
    }
    let before: Vec<Py> = members(rec, &sid, MARKED_READY)?
        .into_iter()
        .map(|(id, _, _, _)| Py::Str(id))
        .collect();
    let because = match args.get("because") {
        Some(v) if v.truthy() => match v {
            Py::Str(s) => Py::Str(s.clone()),
            // SQLite keeps a whole number in the text column as its digits, and the chain hashes
            // `str(7)`: the same text.
            Py::Int(n) => Py::Str(n.clone()),
            _ => return fwd("a because that is neither text nor a whole number"),
        },
        _ => Py::str("input only the owner can give"),
    };
    let block = sb.get("block").cloned().unwrap_or(Py::None);
    let detail = pyjson::dict([
        ("response_set", Py::str(&sid)),
        ("block", block.clone()),
        ("part", sb.get("part").cloned().unwrap_or(Py::None)),
        ("ready_before", Py::List(before)),
        ("requester", Py::opt_str(asked_by.as_deref())),
        ("expects", Py::str(INPUT)),
    ]);
    let exp = act(
        rec,
        world,
        &w.actor,
        EXPECTATION,
        Some(&conversation),
        Some(&root),
        None,
        because,
        Some(&parent),
        of.iter().map(Py::str).collect(),
        detail,
    )?;
    act(
        rec,
        world,
        &w.actor,
        "input-requested",
        Some(&conversation),
        Some(&root),
        Some((&grant.execution, &grant.runtime)),
        Py::None,
        Some(&parent),
        vec![Py::str(&exp), Py::str(&sid)],
        Py::Dict(Vec::new()),
    )?;
    let ready = ready_now(rec, &sid)?;
    let mut note = if owner.is_some() {
        "recorded as owed BY the owner".to_owned()
    } else {
        "recorded as owed BY the requester, because this record names no owner".to_owned()
    };
    note.push_str(
        "; this work resumes by itself, once, when they mark it ready (Done) from now on, and is \
         handed the answers they marked. A reply does not count. End this run without claiming \
         the work met",
    );
    if ready.is_some() {
        note.push_str(
            "; it is ALREADY marked ready as it stands (ready_now): read it, and wait only if you \
             need them to mark it again",
        );
    }
    let mut body = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("expectation", Py::str(&exp)),
        ("set", Py::str(&sid)),
        ("post", Py::str(&root)),
        ("block", block),
        ("of", Py::opt_str(of.as_deref())),
        ("requester", Py::opt_str(asked_by.as_deref())),
    ]);
    if let Some(r) = ready {
        body.set("ready_now", r);
    }
    body.set("note", Py::str(note));
    Ok(Answer { status: 200, body })
}
