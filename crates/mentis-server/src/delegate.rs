//! `delegate` on the M2 writer: a run hands a piece of the work it carries to another Participant,
//! keeping the lineage intact. The child request is caused by the parent and never satisfies it.
//!
//! **Native for the shape real delegations take** (a new child, to an agent Participant, by
//! Workflow activity or not, with its step's Persona and Disciplines, governed material,
//! references, stated requirements and whether it is handed back), and for a named runtime,
//! model or effort with their bases, and a Participant's declared default runtime: what MARS
//! reports judges them (`resolve_runtime`, `_named_runtime_lacks`, `runtime_judge`), read from
//! the catalogues the door hands a second job when the first asks (`turns::NEEDS_OFFERS`).
//! Everything this port does not read is decided before anything is written and forwards, so
//! Python answers it whole: an unseen follow-up of the owner's whose request Fluid routed. A
//! hand-started session delegates under a request it recorded (`under`), its acts annotated as
//! the session's (`turns::SESSION_SERVED`).
//!
//! One keyed transaction: the Participant's place in the Conversation, the Turn, the child
//! request and the `work-delegated` act. The door is handed the child's dispatch and starts it.

use mentis_record::pyjson::{self, Py};

use crate::artifacts::{Grant, R, Rec, fwd, py_repr, repr};
use crate::leases::{Answer, is_py_space, plain_refusal, structured};
use crate::turns::{EXPECTATION, World, act, admitted, link, say_handing, who};

/// `cv.assign`'s act.
const ASSIGNED: &str = "expectation-assigned";
use crate::work_routing::{Routing, Work};

/// `worker.MAX_REFERENCES`.
const MAX_REFERENCES: usize = 20;
/// `worker.SESSION_PARTICIPANT`.
const SESSION_PARTICIPANT: &str = "@ManualSession";
/// `bootstrap.baseline.OWNER_ABOUT`.
const OWNER_ABOUT: &str = "the owner";
/// `session_identity.ABOUT` and `WRITTEN_BY`.
const CLI_ABOUT: &str = "an independently launched CLI agent";
const CLI_WRITTEN_BY: &str = "mentis/manual-session";
/// `sorted(c.value for c in Capability)`.
const CAPABILITIES: [&str; 18] = [
    "build_ui",
    "call_mentis_tools",
    "deliver_at_start",
    "deliver_to_live",
    "discover",
    "drive_browser",
    "invoke_headless",
    "isolate_from_machine_config",
    "list_models",
    "observe_actual_effort",
    "observe_actual_model",
    "observe_capacity",
    "reach_local_models",
    "request_effort",
    "request_model",
    "resume",
    "session_identity",
    "write_unattended",
];
/// `sorted(routing.DIFFICULTY_TIER)` and `list(routing.TIERS)`.
const DIFFICULTIES: [&str; 6] = [
    "architecture",
    "bounded",
    "complex",
    "debugging",
    "mechanical",
    "routine",
];
const TIERS: [&str; 3] = ["economy", "coding", "frontier"];

/// `_where(asked)`: the Conversation this run was dispatched into, or one it opened itself under
/// this request; `Err` with the place refusal Python words otherwise. A grant naming no
/// Conversation forwards.
fn where_(
    rec: &mut Rec<'_, '_>,
    w: &crate::turns::Who,
    grant: &Grant,
    asked: Option<&str>,
    parent: &str,
) -> R<Result<String, Answer>> {
    let session = grant.scope == crate::session_grant::SESSION_SCOPE;
    let Some(here) = w.here.clone().filter(|h| !h.is_empty()) else {
        if !session {
            return fwd("a grant naming no Conversation");
        }
        if asked.is_some_and(|a| !a.is_empty()) {
            return fwd("a session naming a Conversation with none of its own");
        }
        // `_somewhere`: a session has no Conversation of its own.
        return Ok(Err(crate::leases::structured_with_message(
            "delegate",
            "place",
            "this session carries no request and so has no Conversation of its own".into(),
            vec![
                "open_conversation(name), then name it in `conversation`".into(),
                "pass `under=<a request you recorded>` to act in its Conversation".into(),
            ],
            None,
            "this session carries no request and so has no Conversation of its own: open one \
             with `open_conversation` and name it"
                .into(),
        )));
    };
    let Some(asked) = asked.filter(|a| !a.is_empty() && *a != here) else {
        return Ok(Ok(here));
    };
    let quoted = repr(asked)?;
    if !crate::session_work::is_kind(rec, asked, "conversation")? {
        return Ok(Err(plain_refusal(format!(
            "{quoted} is not a Conversation in this record"
        ))));
    }
    // What this execution opened: under its request, or for a session (which carries no request
    // of its own) by its own execution.
    let opened_by = if session {
        match grant.execution.as_deref().filter(|e| !e.is_empty()) {
            Some(execution) => rec.of_execution(execution)?,
            None => Vec::new(),
        }
    } else {
        rec.children(parent)?
    };
    let opened = opened_by
        .into_iter()
        .any(|a| a.is("conversation-opened") && a.conversation.as_deref() == Some(asked));
    if !opened {
        return Ok(Err(crate::summon_participant::structured_refusal(
            "delegate",
            "place",
            format!(
                "this execution was dispatched into {} and may act there, or in a Conversation it \
                 opened itself under this request. {quoted} is neither. Open one, or return the \
                 need.",
                repr(&here)?
            ),
            format!(
                "{quoted} is not a Conversation this execution was dispatched into or opened itself"
            ),
            vec![
                "name the Conversation you were dispatched into (or none)".into(),
                "open_conversation(name) and act there".into(),
                "return the need in your answer".into(),
            ],
            Some(
                "whoever may act in that Conversation, by doing it themselves or handing you work \
                 there"
                    .into(),
            ),
        )));
    }
    Ok(Ok(asked.to_owned()))
}

/// [`where_`] asked quietly: `None` where it would refuse or forward.
fn where_quietly(
    rec: &mut Rec<'_, '_>,
    w: &crate::turns::Who,
    grant: &Grant,
    asked: Option<&str>,
    parent: &str,
) -> R<Option<String>> {
    if w.here.as_deref().is_none_or(str::is_empty) {
        return Ok(None);
    }
    Ok(where_(rec, w, grant, asked, parent)?.ok())
}

/// The runtime, model and effort a delegation names (`constraints`).
struct Constraints {
    runtime: Option<String>,
    model: Option<String>,
    effort: Option<String>,
}

impl Constraints {
    fn get(&self, field: &str) -> Option<&String> {
        match field {
            "runtime" => self.runtime.as_ref(),
            "model" => self.model.as_ref(),
            "effort" => self.effort.as_ref(),
            _ => None,
        }
    }
}

fn strip(text: &str) -> &str {
    text.trim_matches(is_py_space)
}

/// `(args.get(name) or "").strip()`, of text.
fn stripped(args: &Py, name: &str) -> R<String> {
    match args.get(name) {
        None => Ok(String::new()),
        Some(v) if !v.truthy() => Ok(String::new()),
        Some(Py::Str(s)) => Ok(strip(s).to_owned()),
        Some(_) => fwd("an argument Python words"),
    }
}

/// How a reference or an artifact is marked required.
const MARKED_SHAPE: &str = "a reference or an artifact is its id, or {\"ref\": <id>, \"required\": \
    true} when the work cannot start without it";

/// An entry a delegation may name for its child to read with `resolve`: one the record holds and
/// still shows, that is content rather than an identity.
fn referable_entry(rec: &mut Rec<'_, '_>, id: &str) -> R<bool> {
    let Some(entry) = rec.entry(id)? else {
        return Ok(false);
    };
    if matches!(
        entry.def_name.as_deref(),
        Some("participant" | "conversation" | "topic")
    ) {
        return Ok(false);
    }
    usable(rec, id)
}

/// `carry`, as said: `Ok(None)` for none, `Err` the refusal's words.
fn carried(said: Option<&Py>) -> R<Result<Option<Py>, String>> {
    use crate::lineage::{CARRY_LISTS, CARRY_MOST_CHARS, CARRY_MOST_ITEMS};
    let Some(said) = said.filter(|c| c.truthy()) else {
        return Ok(Ok(None));
    };
    let Py::Dict(fields) = said else {
        return Ok(Err(
            "`carry` is an object: {\"scope\": <text>, \"exclusions\": [<text>], \
             \"constraints\": [<text>], \"reserved_decisions\": [<text>]}"
                .into(),
        ));
    };
    for (key, _) in fields {
        if key != "scope" && !CARRY_LISTS.iter().any(|(k, _)| k == key) {
            return Ok(Err(format!(
                "`carry` says {}, which is not one of scope, exclusions, constraints, \
                 reserved_decisions",
                repr(key)?
            )));
        }
    }
    let too_long = || {
        format!("a carried item is at most {CARRY_MOST_CHARS} characters; refer to a post instead")
    };
    let mut out = pyjson::dict([]);
    match said.get("scope") {
        None | Some(Py::None) => {}
        Some(Py::Str(scope)) => {
            let scope = strip(scope);
            if scope.chars().count() > CARRY_MOST_CHARS {
                return Ok(Err(too_long()));
            }
            if !scope.is_empty() {
                out.set("scope", Py::str(scope));
            }
        }
        Some(_) => return Ok(Err("`carry.scope` is text".into())),
    }
    for (key, _) in CARRY_LISTS {
        let items = match said.get(key) {
            None | Some(Py::None) => continue,
            Some(Py::List(items)) => items,
            Some(_) => return Ok(Err(format!("`carry.{key}` is a list of text"))),
        };
        let mut kept: Vec<Py> = Vec::new();
        for item in items {
            let Py::Str(item) = item else {
                return Ok(Err(format!("`carry.{key}` is a list of text")));
            };
            let item = strip(item);
            if item.chars().count() > CARRY_MOST_CHARS {
                return Ok(Err(too_long()));
            }
            if !item.is_empty() {
                kept.push(Py::str(item));
            }
        }
        if kept.len() > CARRY_MOST_ITEMS {
            return Ok(Err(format!(
                "`carry.{key}` holds more than {CARRY_MOST_ITEMS} items"
            )));
        }
        if !kept.is_empty() {
            out.set(key, Py::List(kept));
        }
    }
    Ok(Ok(out.truthy().then_some(out)))
}

/// What a delegation said beyond its posts, on the act its child's runs read it from.
fn said_more(
    detail: &mut Py,
    references_more: &[(String, &'static str)],
    required: &[String],
    carry: Option<&Py>,
) {
    if !references_more.is_empty() {
        detail.set(
            "references_more",
            Py::List(
                references_more
                    .iter()
                    .map(|(r, kind)| pyjson::dict([("ref", Py::str(r)), ("kind", Py::str(*kind))]))
                    .collect(),
            ),
        );
    }
    if !required.is_empty() {
        detail.set("required", strs(required));
    }
    if let Some(carry) = carry {
        detail.set("carry", carry.clone());
    }
}

/// The most artifacts the delegation's answer names as not handed over.
const MOST_NOT_HANDED: usize = 20;

/// The artifacts this run may read that it did not hand to the child (delivery correction C4), so
/// the delegator sees what the child will not have. A list it cannot read is left out.
fn not_handed(rec: &mut Rec<'_, '_>, grant: &Grant, handed: &[String], body: &mut Py) -> R<()> {
    let readable = match crate::artifacts::available(rec, grant, None) {
        Ok(readable) => readable,
        Err(crate::artifacts::Stop::Forward(_)) => return Ok(()),
        Err(stop) => return Err(stop),
    };
    let mut kept: Vec<String> = Vec::new();
    for why in readable {
        if let Some(r) = why.get("ref").and_then(Py::as_str)
            && !handed.iter().any(|h| h == r)
            && !kept.iter().any(|k| k == r)
        {
            kept.push(r.to_owned());
        }
    }
    if kept.is_empty() {
        return Ok(());
    }
    if kept.len() > MOST_NOT_HANDED {
        body.set("artifacts_not_handed_more", Py::int(kept.len() - MOST_NOT_HANDED));
        kept.truncate(MOST_NOT_HANDED);
    }
    body.set("artifacts_not_handed", strs(&kept));
    Ok(())
}

fn strs(items: &[String]) -> Py {
    Py::List(items.iter().map(Py::str).collect())
}

fn listed(items: &[String]) -> R<String> {
    py_repr(&strs(items))
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `dispatch._NEEDS_UI.search(work)`: a brief that mentions Playwright or browser tests, a UI
/// build or the render check. `None` where Python's case folding could differ from Rust's.
fn needs_ui(work: &str) -> Option<bool> {
    // Long s, dotless i, dotted I and the Kelvin sign: written as escapes, because a Kelvin sign
    // saved as an ASCII K refused every brief that held a capital K.
    if work
        .chars()
        .any(|c| matches!(c, '\u{17f}' | '\u{131}' | '\u{130}' | '\u{212a}'))
    {
        return None;
    }
    let text: Vec<char> = work.chars().flat_map(char::to_lowercase).collect();
    let boundary = |at: usize| {
        let before = at
            .checked_sub(1)
            .and_then(|i| text.get(i))
            .is_some_and(|c| is_word(*c));
        let after = text.get(at).is_some_and(|c| is_word(*c));
        before != after
    };
    let lit = |at: usize, word: &str| -> Option<usize> {
        let mut end = at;
        for c in word.chars() {
            if text.get(end) != Some(&c) {
                return None;
            }
            end += 1;
        }
        Some(end)
    };
    let space = |at: usize| -> Option<usize> {
        let mut end = at;
        while text.get(end).is_some_and(|c| is_py_space(*c)) {
            end += 1;
        }
        (end > at).then_some(end)
    };
    for at in 0..text.len() {
        if lit(at, "playwright").is_some() {
            return Some(true);
        }
        if !boundary(at) {
            continue;
        }
        // \bbrowser[- ]?tests?\b
        if let Some(end) = lit(at, "browser") {
            let mut starts = vec![end];
            if matches!(text.get(end), Some('-' | ' ')) {
                starts.push(end + 1);
            }
            for start in starts {
                if let Some(end) = lit(start, "test")
                    && (boundary(end) || lit(end, "s").is_some_and(boundary))
                {
                    return Some(true);
                }
            }
        }
        // \bnpm\s+run\s+build\b
        if lit(at, "npm")
            .and_then(space)
            .and_then(|at| lit(at, "run"))
            .and_then(space)
            .and_then(|at| lit(at, "build"))
            .is_some_and(boundary)
        {
            return Some(true);
        }
        // \bbuild(?:ing)?\s+the\s+(?:web\s+)?ui\b
        if let Some(end) = lit(at, "build") {
            for start in [Some(end), lit(end, "ing")].into_iter().flatten() {
                let Some(the) = space(start).and_then(|at| lit(at, "the")).and_then(space) else {
                    continue;
                };
                let web = lit(the, "web").and_then(space);
                for ui in [Some(the), web].into_iter().flatten() {
                    if lit(ui, "ui").is_some_and(boundary) {
                        return Some(true);
                    }
                }
            }
        }
        // \bui\s+build\b
        if lit(at, "ui")
            .and_then(space)
            .and_then(|at| lit(at, "build"))
            .is_some_and(boundary)
        {
            return Some(true);
        }
        // \brender[-_ ]check\b
        if let Some(end) = lit(at, "render")
            && matches!(text.get(end), Some('-' | '_' | ' '))
            && lit(end + 1, "check").is_some_and(boundary)
        {
            return Some(true);
        }
    }
    Some(false)
}

/// `current_of(corpus, ref)`: what a pinned reference names now: (the version to use, whether it
/// stands, why not).
pub(crate) fn current_of(
    rec: &mut Rec<'_, '_>,
    pinned: &str,
) -> R<(Option<String>, bool, Option<&'static str>)> {
    if pinned.is_empty() || rec.entry(pinned)?.is_none() {
        return Ok((None, false, Some("not in this record")));
    }
    let now = crate::change_workflow::current_entry(rec, pinned)?;
    let Some(entry) = rec.entry(&now)? else {
        return fwd("a supersession line this can't read");
    };
    if entry.def_name.as_deref() == Some("deletion") {
        return Ok((None, false, Some("deleted")));
    }
    let stands = crate::artifacts::standings(rec, std::slice::from_ref(&now))?
        .get(&now)
        .is_some_and(|state| state.0);
    Ok((Some(now), stands, (!stands).then_some("not established")))
}

/// The activity rows material carries (`activities_of`), each with its key.
pub(crate) fn activities_of(rec: &mut Rec<'_, '_>, reference: &str) -> R<Vec<Py>> {
    let Some(entry) = rec.entry(reference)? else {
        return Ok(Vec::new());
    };
    let Some(kind) = entry.def_name.clone() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for field in crate::agent_post::fields_with_input(rec, &kind, "activities")? {
        if let Some(Py::List(rows)) = entry.body.get(&field) {
            out.extend(
                rows.iter()
                    .filter(|r| r.is_dict() && r.get("key").is_some_and(Py::truthy))
                    .cloned(),
            );
        }
    }
    Ok(out)
}

/// What a checked `activity` gives the child (`_activity_supplies`).
struct Supplied {
    persona: Option<String>,
    persona_why: Option<String>,
    disciplines: Vec<String>,
    withheld: Vec<Py>,
}

/// Whether new work may name this material: it is held, and neither a deletion's record nor a
/// link, an anchor, or a version of a deleted line (`inert_refusal`, whose words are Python's).
pub(crate) fn usable(rec: &mut Rec<'_, '_>, id: &str) -> R<bool> {
    let Some(entry) = rec.entry(id)? else {
        return Ok(false);
    };
    if entry.family.as_deref() != Some("entry")
        || matches!(
            entry.def_name.as_deref(),
            Some("deletion" | "anchor") | None
        )
    {
        return Ok(false);
    }
    Ok(rec.presented(id)?.is_some_and(|now| !now.deleted))
}

/// `dispatch.declared(cv, expectation)`, as a directory: the latest pick-up's declaration, else
/// the request's own; a string or `{"path": ..}`.
fn declared_path(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Option<String>> {
    let Some(exp) = rec.expectation(Some(expectation))? else {
        return Ok(None);
    };
    let mut mine = exp.detail_get("repository")?.cloned();
    for a in rec.children(expectation)? {
        if a.is("expectation-assigned") && a.detail_get("picked_up_under")?.is_some_and(Py::truthy)
        {
            mine = a.detail_get("repository")?.cloned();
        }
    }
    let path = match &mine {
        Some(Py::Str(path)) => Some(path.clone()),
        Some(declared @ Py::Dict(_)) => match declared.get("path") {
            Some(Py::Str(path)) => Some(path.clone()),
            None => None,
            Some(v) if !v.truthy() => None,
            Some(_) => return fwd("a declared repository path that isn't text"),
        },
        _ => None,
    };
    Ok(path.filter(|p| !p.is_empty()))
}

/// `cv.activity_named(expectation)`: the newest assigning act that says, else the request's own.
pub(crate) fn activity_named(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Option<String>> {
    let mut acts = rec.children(expectation)?;
    if acts.iter().any(|a| a.at.is_nan()) {
        return fwd("an act whose `at` isn't a number");
    }
    acts.sort_by(|x, y| y.at.total_cmp(&x.at));
    let said = |v: Option<&Py>| -> R<Option<String>> {
        match v {
            None => Ok(None),
            Some(v) if !v.truthy() => Ok(None),
            Some(Py::Str(label)) => Ok(Some(label.clone())),
            Some(_) => fwd("an activity label that isn't text"),
        }
    };
    for a in &acts {
        if a.is("expectation-assigned")
            && matches!(&a.detail, Py::Dict(items) if items.iter().any(|(k, _)| k == "activity"))
        {
            return said(a.detail.get("activity"));
        }
    }
    match rec.act(Some(expectation))? {
        Some(own) => said(own.detail_get("activity")?),
        None => Ok(None),
    }
}

/// `dispatch.incomplete_words(incomplete)`: an incomplete return, one line per thing unfinished.
pub(crate) fn incomplete_words(incomplete: &Py) -> R<Vec<String>> {
    let rows = |name: &str| -> R<Vec<Py>> {
        match incomplete.get(name) {
            None => Ok(Vec::new()),
            Some(v) if !v.truthy() => Ok(Vec::new()),
            Some(Py::List(rows)) => Ok(rows.clone()),
            Some(_) => fwd("an incomplete return this can't read"),
        }
    };
    let text = |row: &Py, name: &str| -> R<Option<String>> {
        match row.get(name) {
            None | Some(Py::None) => Ok(None),
            Some(Py::Str(said)) => Ok(Some(said.clone())),
            Some(_) => fwd("an incomplete return this can't word"),
        }
    };
    let mut lines = Vec::new();
    for u in rows("uncommitted")? {
        let n = match u.get("dirty") {
            None => 0,
            Some(v) if !v.truthy() => 0,
            Some(Py::List(dirty)) => dirty.len(),
            Some(_) => return fwd("uncommitted changes this can't count"),
        };
        let count = if u.get("truncated").is_some_and(Py::truthy) {
            format!("at least {n} files")
        } else if n == 1 {
            format!("{n} file")
        } else {
            format!("{n} files")
        };
        let Some(where_) = text(&u, "root")? else {
            return fwd("uncommitted changes with no root");
        };
        lines.push(format!(
            "returned INCOMPLETE: uncommitted changes in {where_} ({count})"
        ));
    }
    for u in rows("unverified")? {
        let where_ = match text(&u, "root")?.filter(|r| !r.is_empty()) {
            Some(root) => format!(" in {root}"),
            None => String::new(),
        };
        let Some(why) = text(&u, "why")? else {
            return fwd("an unverified return with no reason");
        };
        lines.push(format!(
            "returned UNVERIFIED: whether its changes{where_} are committed could not be checked \
             ({why})"
        ));
    }
    let background = rows("background")?;
    if !background.is_empty() {
        let mut titles = Vec::new();
        for b in &background {
            let title = match b.get("title").filter(|t| t.truthy()) {
                Some(Py::Str(title)) => title.clone(),
                Some(_) => return fwd("a background task titled by something odd"),
                None => match b.get("backgroundTaskId") {
                    Some(Py::Str(id)) => id.clone(),
                    None | Some(Py::None) => "None".to_owned(),
                    Some(_) => return fwd("a background task named by something odd"),
                },
            };
            titles.push(title);
        }
        lines.push(format!(
            "returned INCOMPLETE: sent work to the background, which was stopped when its run \
             ended ({})",
            titles.join(", ")
        ));
    }
    Ok(lines)
}

/// `dispatch.review_readiness(cv, persona, repository, parent)`: warnings for a review delegated
/// over work whose latest return was incomplete: the reviewed request itself and each child it
/// delegated. A warning, not a refusal. The caller has established that this is review work.
fn review_readiness(rec: &mut Rec<'_, '_>, reviewed: &str) -> R<Vec<String>> {
    // Only each Participant's latest return, per activity.
    #[allow(clippy::type_complexity)]
    let mut latest: Vec<((Option<String>, Option<String>), String, f64)> = Vec::new();
    for c in crate::resumption::required_children(rec, reviewed)? {
        let Some(ended_at) = c.ended_at.filter(|at| c.state == "returned" && *at != 0.0) else {
            continue;
        };
        let key = (c.carrier.clone(), activity_named(rec, &c.expectation)?);
        match latest.iter_mut().find(|(held, _, _)| *held == key) {
            Some(held) => {
                if ended_at > held.2 {
                    held.1 = c.expectation.clone();
                    held.2 = ended_at;
                }
            }
            None => latest.push((key, c.expectation.clone(), ended_at)),
        }
    }
    let mut asked: Vec<String> = vec![reviewed.to_owned()];
    for (_, kid, _) in latest {
        if !asked.contains(&kid) {
            asked.push(kid);
        }
    }
    let mut out = Vec::new();
    for e in asked {
        // `latest_incomplete`: of its latest run end, when that end is a return recorded as
        // incomplete.
        if rec.expectation(Some(&e))?.is_none() {
            continue;
        }
        let state = crate::resumption::child_now(rec, &e)?;
        if state.state != "returned" {
            continue;
        }
        let Some(end) = rec.act(state.ended_by.as_deref())? else {
            continue;
        };
        if !end
            .detail_get("returned_incomplete")?
            .is_some_and(Py::truthy)
        {
            continue;
        }
        let Some(incomplete) = end
            .detail_get("incomplete")?
            .filter(|i| i.truthy())
            .cloned()
        else {
            continue;
        };
        let name = match state.carrier.as_deref().filter(|c| !c.is_empty()) {
            Some(carrier) => crate::contribute::alias(rec, carrier)?,
            None => String::new(),
        };
        let name = if name.is_empty() {
            "its carrier".to_owned()
        } else {
            name
        };
        out.push(format!(
            "{name} ({e}) {}. That work is not review-ready: a review now would not see all of \
             it. Have it finished and committed first, or say in the review that it is incomplete",
            incomplete_words(&incomplete)?.join("; ")
        ));
    }
    Ok(out)
}

pub(crate) fn delegate(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    if !admitted(rec, grant, "delegate")? {
        return fwd("delegate not admitted by the authority in force");
    }
    let mut w = who(grant)?;
    // A HAND-STARTED SESSION DELEGATES ONLY UNDER A REQUEST IT RECORDED, which supplies both
    // parent and place (`under`). (A dispatched run's `under` is refused before this, with every
    // Turn op's: `turns::under_misused`.)
    let session = grant.scope == crate::session_grant::SESSION_SCOPE;
    if session {
        match crate::session_work::carried(rec, args, "delegate", &w.actor)? {
            Err(refused) => return Ok(refused),
            Ok(None) => {
                return Ok(structured(
                    "delegate",
                    "coordination",
                    "delegate coordinates work, and a hand-started session coordinates only under \
                     a request it recorded; this call names none in `under`"
                        .into(),
                    vec![
                        "record_request(conversation, text, authorized_by) for the work you were \
                         asked to do, then call delegate(..., under=<its expectation>)"
                            .into(),
                        "contribute(kind=\"proposed-work\", text) to propose the work to the owner \
                         instead"
                            .into(),
                    ],
                    Some(
                        "the owner, by asking for the work (a recorded request carries \
                         `coordinate` for this session)"
                            .into(),
                    ),
                ));
            }
            Ok(Some((parent, conversation))) => {
                w.parent = Some(parent);
                w.here = conversation;
            }
        }
    }
    let (target, work) = (stripped(args, "participant")?, stripped(args, "work")?);
    if target.is_empty() || work.is_empty() {
        return Ok(plain_refusal(
            "a delegation needs a Participant and the work".into(),
        ));
    }
    let Some(parent) = w.parent.clone().filter(|p| !p.is_empty()) else {
        return Ok(plain_refusal(
            "this execution carries no expectation, so a delegation would have no request to \
             belong to"
                .into(),
        ));
    };
    // Work the owner stopped is not handed on.
    if let Some(held) = crate::session_work::parked_over(rec, &parent)? {
        let why = crate::session_work::stop_words(rec, &held)?;
        return Ok(plain_refusal(format!(
            "{why}; nothing more of it may be delegated"
        )));
    }
    let Some(asked) = rec.expectation(Some(&parent))? else {
        return fwd("a run whose request the record does not hold");
    };
    // A governed grant belongs to the Work. A task this Work delegates receives the GOVERNED
    // operations in force here (`initiate_release`, `submit_job`) and nothing else: organising
    // authority and `coordinate` are given per request by its requester, never handed down by a
    // delegation (a delegated specialist returns organising needs rather than doing them). The
    // ordinary ancestor narrowing keeps a later parent word from leaving the child with more
    // than its parent. `worker._operation`'s `inherited` is the same rule.
    let inherited_authority: Vec<String> = crate::turns::authority_in_force(rec, &parent)?
        .into_iter()
        .filter(|op| crate::agent_post_reply::GOVERNED.contains(&op.as_str()))
        .collect();
    // THE OWNER'S LATER WORD COMES FIRST. A follow-up handed to this work since this run was
    // given its instructions is shown here, once, instead of the delegation; nothing is
    // delegated, and asking again proceeds (`_show_follow_ups`). Marked seen with the op key, in
    // one transaction.
    let execution = grant.execution.clone().unwrap_or_default();
    let unseen = if session {
        Vec::new()
    } else {
        crate::mars::recovery::unseen_follow_ups(rec, &asked, &execution)?
    };
    if !unseen.is_empty() {
        let mut body = match crate::turns::show_follow_ups(
            rec,
            world,
            grant,
            &w.actor,
            &parent,
            &unseen,
            "Nothing was delegated. Read it, reconcile your plan with it, and delegate again \
             only what it still needs.",
        )? {
            Ok(body) => body,
            Err(raised) => return Ok(raised),
        };
        body.set("delegated", Py::Bool(false));
        return Ok(Answer { status: 200, body });
    }
    let quoted = repr(&target)?;
    // A RENAMED PARTICIPANT'S LATER VERSION IS NOT A PARTICIPANT OF ITS OWN (`cv._is_kind`): it is
    // that Participant's alias, and acting for it would split one somebody in two.
    let later_version = !crate::turns::links_from(rec, &target, crate::turns::SUPERSEDES)?.is_empty();
    if later_version || !crate::session_work::is_kind(rec, &target, "participant")? {
        // A name is not a reference.
        let named: Vec<String> = crate::session_grant::participants(rec)?
            .into_iter()
            .filter(|p| p.alias == target)
            .map(|p| p.id)
            .collect();
        return Ok(plain_refusal(if named.is_empty() {
            format!("{quoted} is not a Participant in this record")
        } else {
            format!(
                "{quoted} is a Participant's name; `participant` takes its reference: {}",
                named.join(", ")
            )
        }));
    }
    let Some(them) = rec.entry(&target)? else {
        return fwd("a Participant this can't read");
    };
    // A RENAMED PARTICIPANT IS DELEGATED TO AS IT NOW READS (TEST 2026-12-07: @Orbit, formerly
    // @Antigravity, and the other Participants `rename_participants` renamed answered "request
    // shape is not supported" once the Python door was retired). Python reads two things here:
    // whether it names CLI sessions from the entry AS STORED (`is_cli_participant` reads
    // `corpus.read`), and whether it is a person from the Participant AS IT NOW READS
    // (`all_participants`, which presents a renamed one under its current alias). Both are read
    // here the same way, so a rename changes neither answer.
    let alias = crate::contribute::alias(rec, &target)?;
    let text_of = |body: &Py, key: &str| -> R<String> {
        match body.get(key) {
            None | Some(Py::None) => Ok(String::new()),
            Some(Py::Str(text)) => Ok(text.clone()),
            Some(_) => fwd("a Participant described by something that isn't text"),
        }
    };
    let stored_about = text_of(&them.body, "about")?;
    let stored_alias = text_of(&them.body, "alias")?;
    let presented = rec.presented_body(&target)?.unwrap_or_else(|| them.body.clone());
    let about = text_of(&presented, "about")?;
    let about = about.as_str();
    // Not to a CLI-session Participant: it is not an agent Mentis runs.
    if (stored_about.starts_with(CLI_ABOUT) && them.written_by.as_deref() == Some(CLI_WRITTEN_BY))
        || stored_alias == SESSION_PARTICIPANT
    {
        let name = if alias.is_empty() { &target } else { &alias };
        return Ok(structured(
            "delegate",
            "ownership",
            format!(
                "{name} names independently launched CLI sessions, not an agent Mentis runs: \
                 starting a runtime as it would record that run's work as those sessions'"
            ),
            vec![
                "address, or delegate to, an agent participant instead".into(),
                "say in the Conversation what the CLI session should do; its next session reads it"
                    .into(),
            ],
            Some("the owner, by addressing an agent participant".into()),
        ));
    }
    // Not back at the person who asked. A finding the owner chose to pursue was asked for by
    // whoever chose it; one pursued under the owner's follow-up permission, by whoever asked for
    // the original request that permission is on.
    let mut asked_by = asked.actor.clone().unwrap_or_default();
    if crate::artifacts::is_finding(rec, &asked)? {
        if let Some(chosen) = crate::session_work::owner_selected(rec, &parent)? {
            let Some(pursued) = rec.act(Some(&chosen))? else {
                return fwd("a pursuit the record does not hold");
            };
            asked_by = pursued.actor.clone().unwrap_or_default();
        } else if let Some(Some(origin)) = crate::session_work::pursuit_permitted(rec, &asked)?
            && !origin.is_empty()
        {
            let Some(original) = rec.expectation(Some(&origin))? else {
                return fwd("an origin that is not a request");
            };
            asked_by = original.actor.clone().unwrap_or_default();
        }
    }
    let person = about == OWNER_ABOUT || alias == SESSION_PARTICIPANT;
    if person && target != asked_by {
        return Ok(plain_refusal(
            "that is the owner, or the owner's own hand-started session. Delegating to them would \
             dispatch a runtime as them and record its work as theirs. A decision is asked with \
             request_decision, and goes to the owner."
                .into(),
        ));
    }
    if target == asked_by {
        return Ok(plain_refusal(
            "that is the Participant this work was requested by. Delegating to them would \
             dispatch a runtime as them and record its work as theirs. A decision is asked with \
             request_decision, and goes to the owner."
                .into(),
        ));
    }
    // PICKING UP DISCOVERED WORK nobody carries is coordinating (`may_coordinate`): it takes
    // `coordinate` in the authority in force on the request this run carries, or the owner's
    // follow-up permission on that work's own line (`pursuit_permitted`, the same origin).
    let picked = Some(stripped(args, "expectation")?).filter(|p| !p.is_empty());
    let mut permitted = false;
    if let Some(picked) = &picked {
        let held = match (grant.scope.as_str(), grant.expectation.as_deref()) {
            ("organising" | "worker", Some(exp)) if !exp.is_empty() => {
                crate::turns::authority_in_force(rec, exp)?
            }
            _ => grant.operations.clone().unwrap_or_default(),
        };
        let coordinates = held.iter().any(|op| op == "coordinate");
        if let Some(exp) = rec.expectation(Some(picked))?
            && let Some(origin) = crate::session_work::pursuit_permitted(rec, &exp)?
        {
            permitted = crate::session_work::discovery(rec, &parent)?.0 == origin;
        }
        if !coordinates && !permitted {
            return Ok(plain_refusal(
                "picking up discovered work widens what this run was asked to do: it takes on \
                 work this run does not carry, which is coordinating, and the request it carries \
                 was not granted `coordinate`. Hand on part of the work you carry instead -- with \
                 whatever runtime, model, effort or participant it needs -- or leave this \
                 recorded for whoever coordinates the work to pick up. If the request you carry \
                 is the owner's follow-up about open work you also carry, hand it to that work \
                 with attach_follow_up: its own run then continues it"
                    .into(),
            ));
        }
    }
    // A requirement must be something a runtime can declare.
    let stated = args.get("requires").is_some_and(|v| *v != Py::None);
    let mut requires: Vec<String> = match args.get("requires") {
        None | Some(Py::None) => Vec::new(),
        Some(Py::List(items)) => {
            let mut out = Vec::new();
            for item in items {
                match item {
                    Py::Str(name) => out.push(name.clone()),
                    _ => return fwd("a requirement that isn't a name"),
                }
            }
            out
        }
        Some(v) if !v.truthy() => Vec::new(),
        Some(_) => return fwd("requirements that aren't a list"),
    };
    let unknown: Vec<String> = requires
        .iter()
        .filter(|r| !CAPABILITIES.contains(&r.as_str()))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        let known: Vec<String> = CAPABILITIES.iter().map(|c| (*c).to_owned()).collect();
        return Ok(plain_refusal(format!(
            "{} name no capability any runtime can declare, so nothing could ever satisfy them. \
             Known: {}",
            listed(&unknown)?,
            listed(&known)?
        )));
    }
    // EXECUTION MODE (`execution.mode.requested(by_owner=False)`): a request an agent records may
    // state only `sandboxed`; anything wider is refused before anything is written.
    let child_mode = match args.get("execution_mode") {
        None | Some(Py::None) => None,
        Some(Py::Str(mode)) => match mode.as_str() {
            "sandboxed" => Some(pyjson::dict([
                ("mode", Py::str("sandboxed")),
                ("ack", Py::None),
                ("selected_by", Py::str(&w.actor)),
            ])),
            "unrestricted-host" | "container" => {
                return Ok(plain_refusal(format!(
                    "only the owner may choose execution mode {mode}; a request an agent records \
                     may state only sandboxed"
                )));
            }
            other => {
                return Ok(plain_refusal(format!(
                    "execution_mode is one of sandboxed, unrestricted-host, container, not {}",
                    repr(other)?
                )));
            }
        },
        Some(_) => return fwd("an execution mode that isn't text"),
    };
    if picked.is_some() && child_mode.is_some() {
        return Ok(plain_refusal(
            "execution_mode is stated on a new delegation; picked-up discovered work runs in its \
             runtime's default"
                .into(),
        ));
    }
    // What the brief itself says it needs, only when the delegation said nothing about it.
    let mut inferred: Vec<String> = Vec::new();
    if !stated {
        match needs_ui(&work) {
            Some(true) => {
                inferred = vec!["build_ui".into(), "drive_browser".into()];
                requires = inferred.clone();
            }
            Some(false) => {}
            None => return fwd("a brief whose letters Python folds its own way"),
        }
    }
    // Which activity of a Workflow this is, and what its step gives the child.
    let activity: Option<String> = match args.get("activity") {
        None | Some(Py::None) => None,
        Some(Py::Str(said)) if said.is_empty() => None,
        Some(Py::Str(said)) if said.matches('#').count() == 1 => {
            let (reference, key) = said.split_once('#').expect("one #");
            let (reference, key) = (strip(reference), strip(key));
            let delivered = grant.delivered.clone().unwrap_or_default();
            if !delivered.iter().any(|d| d == reference) {
                let entries: Vec<String> = delivered
                    .iter()
                    .filter(|d| d.starts_with("ent-"))
                    .cloned()
                    .collect();
                // NAMED SINCE, NOT YET DELIVERED (delivery correction R3): a Workflow the work
                // names now -- `change_workflow` after this run's prompt was sent, or composed for a
                // send whose receipt was not written (A-1, CR2-2) -- is not this
                // run's to delegate until a run is given it. Said as such; the rule is unchanged.
                let named_now = match grant.expectation.as_deref() {
                    Some(expectation) => match rec.act(Some(expectation))? {
                        Some(exp) => crate::change_workflow::governed_named(rec, &exp)?
                            .iter()
                            .any(|named| named == reference),
                        None => false,
                    },
                    None => false,
                };
                if named_now {
                    return Ok(plain_refusal(format!(
                        "{} governs this work now but was not delivered to this run: it was named \
                         after this run's prompt was sent, or that prompt's send was not confirmed, \
                         so its activities are not this run's to delegate yet. A continuation or a new run of this work must receive the \
                         Workflow first; its steps are delegable from that run. Delivered: {}",
                        repr(reference)?,
                        if entries.is_empty() {
                            "none".to_owned()
                        } else {
                            listed(&entries)?
                        }
                    )));
                }
                return Ok(plain_refusal(format!(
                    "{} is not governing material this run was delivered, so its activities are \
                     not this run's to delegate. Delivered: {}",
                    repr(reference)?,
                    if entries.is_empty() {
                        "none".to_owned()
                    } else {
                        listed(&entries)?
                    }
                )));
            }
            let mut keys = Vec::new();
            for row in activities_of(rec, reference)? {
                match row.get("key") {
                    Some(Py::Str(key)) => keys.push(key.clone()),
                    _ => return fwd("an activity keyed by something that isn't text"),
                }
            }
            if !keys.iter().any(|k| k == key) {
                return Ok(plain_refusal(format!(
                    "{} has no activity keyed {}. Its activities: {}",
                    repr(reference)?,
                    repr(key)?,
                    if keys.is_empty() {
                        "none".to_owned()
                    } else {
                        listed(&keys)?
                    }
                )));
            }
            Some(format!("{reference}#{key}"))
        }
        Some(_) => {
            return Ok(plain_refusal(
                "`activity` is \"<workflow reference>#<activity key>\"".into(),
            ));
        }
    };
    let supplied: Option<Supplied> = match &activity {
        None => None,
        Some(label) => {
            let (reference, key) = label.split_once('#').expect("a checked label");
            let row = activities_of(rec, reference)?
                .into_iter()
                .find(|r| r.get("key").and_then(Py::as_str) == Some(key))
                .unwrap_or(Py::Dict(Vec::new()));
            let mut out = Supplied {
                persona: None,
                persona_why: None,
                disciplines: Vec::new(),
                withheld: Vec::new(),
            };
            let named = match row.get("who").filter(|w| w.truthy()) {
                None => None,
                Some(who) => match who.get("persona") {
                    None => None,
                    Some(v) if !v.truthy() => None,
                    Some(Py::Str(named)) => Some(named.clone()),
                    Some(_) => return fwd("an activity's Persona named by something odd"),
                },
            };
            if let Some(named) = named {
                let (entry, stands, why) = current_of(rec, &named)?;
                match entry.filter(|_| stands) {
                    None => {
                        out.persona_why = Some(format!(
                            "the activity's Persona {} has no standing version ({})",
                            repr(&named)?,
                            why.unwrap_or("None")
                        ));
                    }
                    Some(entry) if !crate::session_work::is_kind(rec, &entry, "persona")? => {
                        out.persona_why = Some(format!(
                            "the activity's Persona {} is not a Persona",
                            repr(&named)?
                        ));
                    }
                    Some(entry) => out.persona = Some(entry),
                }
            }
            match row.get("disciplines") {
                None => {}
                Some(v) if !v.truthy() => {}
                Some(Py::List(pinned)) => {
                    for d in pinned {
                        let Some(d) = d.as_str() else {
                            return fwd("a Discipline pinned by something that isn't an id");
                        };
                        let (entry, stands, why) = current_of(rec, d)?;
                        match entry.filter(|_| stands) {
                            Some(entry) => {
                                if !out.disciplines.contains(&entry) {
                                    out.disciplines.push(entry);
                                }
                            }
                            None => out.withheld.push(pyjson::dict([
                                ("pinned", Py::str(d)),
                                ("why", Py::opt_str(why)),
                            ])),
                        }
                    }
                }
                Some(_) => return fwd("an activity's Disciplines that aren't a list"),
            }
            Some(out)
        }
    };
    let mut persona: Option<String> = match args.get("persona") {
        None => None,
        Some(v) if !v.truthy() => None,
        Some(Py::Str(named)) => Some(named.clone()),
        Some(_) => return fwd("a Persona named by something that isn't an id"),
    };
    let mut persona_from = persona.as_ref().map(|_| "caller");
    let mut persona_unresolved = None;
    if let Some(supplied) = &supplied
        && persona.is_none()
    {
        persona = supplied.persona.clone();
        persona_from = persona.as_ref().map(|_| "activity");
        persona_unresolved = supplied.persona_why.clone();
    }
    if let Some(persona) = &persona {
        // An established Persona or none.
        if !crate::session_work::is_kind(rec, persona, "persona")? {
            return Ok(plain_refusal(format!(
                "{} is not a Persona",
                repr(persona)?
            )));
        }
        let stands = crate::artifacts::standings(rec, std::slice::from_ref(persona))?
            .get(persona)
            .is_some_and(|state| state.0);
        if !stands {
            return Ok(plain_refusal(format!(
                "Persona {} does not stand, so it cannot be delegated with; propose material and \
                 let a person establish it",
                repr(persona)?
            )));
        }
    }
    // The governed material this delegation says applies, by reference. Presence, not truthiness.
    let named_governed: Option<Vec<String>> = match args.get("governed") {
        None | Some(Py::None) => None,
        Some(Py::List(items)) => {
            let mut out = Vec::new();
            for item in items {
                match item {
                    Py::Str(id) if !id.is_empty() => out.push(id.clone()),
                    v if !v.truthy() => {}
                    _ => return fwd("governing material named by something that isn't an id"),
                }
            }
            Some(out)
        }
        Some(_) => return fwd("governing material that isn't a list"),
    };
    let said_none = named_governed.as_ref().is_some_and(Vec::is_empty)
        && matches!(args.get("governed"), Some(Py::List(items)) if items.is_empty());
    let mut governed = named_governed.clone();
    let mut governed_from = None;
    if let Some(supplied) = &supplied {
        match &named_governed {
            None => {
                if !supplied.disciplines.is_empty() {
                    governed = Some(supplied.disciplines.clone());
                    governed_from = Some("activity");
                }
            }
            Some(named) if named.is_empty() => governed_from = Some("caller"),
            Some(named) => {
                let added: Vec<String> = supplied
                    .disciplines
                    .iter()
                    .filter(|d| !named.contains(d))
                    .cloned()
                    .collect();
                governed_from = Some(if added.is_empty() {
                    "caller"
                } else {
                    "caller and activity"
                });
                let mut all = named.clone();
                all.extend(added);
                governed = Some(all);
            }
        }
    }
    for reference in governed.iter().flatten() {
        if rec.entry(reference)?.is_none() {
            return Ok(plain_refusal(format!(
                "{} is not something this record holds, so it cannot be named as governing the \
                 work",
                repr(reference)?
            )));
        }
    }
    for reference in governed.iter().flatten() {
        if !usable(rec, reference)? {
            return fwd("governing material Python refuses in its own words");
        }
    }
    // A procedure is not handed to a child.
    for reference in governed.iter().flatten() {
        let kind = rec.entry(reference)?.and_then(|e| e.def_name);
        if let Some(kind) = kind
            && !crate::agent_post::fields_with_input(rec, &kind, "activities")?.is_empty()
        {
            return Ok(plain_refusal(format!(
                "{} is a procedure with activities; it is carried by the work it was named for, \
                 not handed on. Delegate one activity with `activity: \"{reference}#<key>\"`; \
                 that activity's Persona and Disciplines go with it",
                repr(reference)?
            )));
        }
    }
    // Where the Persona and Disciplines came from, only for a delegation by activity.
    let mut provenance: Vec<(&str, Py)> = Vec::new();
    if let Some(supplied) = &supplied {
        provenance.push(("persona_from", Py::opt_str(persona_from)));
        provenance.push(("governed_from", Py::opt_str(governed_from)));
        if let Some(why) = persona_unresolved.as_ref().filter(|_| persona.is_none()) {
            provenance.push(("persona_unresolved", Py::str(why)));
        }
        if !supplied.withheld.is_empty() && !said_none {
            provenance.push(("disciplines_withheld", Py::List(supplied.withheld.clone())));
        }
    }
    // Files go with the work as ordinary parts of the Turn that asks for it, so the child's
    // grant covers them without a second mechanism. Only artifacts this execution may read.
    let mut artifacts: Vec<String> = Vec::new();
    // WHAT THE CHILD CANNOT START WITHOUT (delivery correction A-4): a reference or a handed
    // artifact marked `{"ref": <id>, "required": true}`. Its run is refused while it cannot read
    // one, recorded and retryable; it grants nothing.
    let mut required_ids: Vec<String> = Vec::new();
    match args.get("artifacts") {
        None => {}
        Some(v) if !v.truthy() => {}
        Some(Py::List(items)) => {
            for item in items {
                let (named, required) = match item {
                    Py::Str(named) => (named.as_str(), false),
                    Py::Dict(_) => match item.get("ref") {
                        Some(Py::Str(named)) => (
                            named.as_str(),
                            item.get("required").is_some_and(Py::truthy),
                        ),
                        _ => return Ok(plain_refusal(MARKED_SHAPE.into())),
                    },
                    _ => return fwd("an artifact named by something that isn't a reference"),
                };
                let named = strip(named);
                if required && !named.is_empty() && !required_ids.iter().any(|r| r == named) {
                    required_ids.push(named.to_owned());
                }
                if !named.is_empty() && !artifacts.iter().any(|h| h == named) {
                    artifacts.push(named.to_owned());
                }
            }
        }
        Some(_) => return fwd("artifacts that aren't a list"),
    }
    let mut handed_parts: Vec<Py> = Vec::new();
    for reference in &artifacts {
        match crate::artifacts::handed_part(rec, grant, reference)? {
            Ok(part) => handed_parts.push(part),
            Err(why) => return Ok(plain_refusal(why)),
        }
    }
    // What the work answers to, by reference: Turns (the posts block), entries (`resolve`) and
    // requests (`history` work=), each checked here with the read the child would make.
    let said: Vec<(String, bool)> = match args.get("references") {
        None | Some(Py::None) => Vec::new(),
        Some(Py::List(items)) => {
            let mut out = Vec::new();
            for item in items {
                match item {
                    Py::Str(id) => out.push((strip(id).to_owned(), false)),
                    Py::Dict(_) => match item.get("ref") {
                        Some(Py::Str(id)) => out.push((
                            strip(id).to_owned(),
                            item.get("required").is_some_and(Py::truthy),
                        )),
                        _ => return Ok(plain_refusal(MARKED_SHAPE.into())),
                    },
                    v if !v.truthy() => out.push((String::new(), false)),
                    _ => return fwd("a reference that isn't an id"),
                }
            }
            out
        }
        Some(_) => {
            return Ok(plain_refusal(
                "`references` is a list of Turn, entry or request references".into(),
            ));
        }
    };
    let mut distinct: Vec<&String> = Vec::new();
    for (reference, _) in said.iter().filter(|(r, _)| !r.is_empty()) {
        if !distinct.contains(&reference) {
            distinct.push(reference);
        }
    }
    if distinct.len() > MAX_REFERENCES {
        return Ok(plain_refusal(format!(
            "more than {MAX_REFERENCES} posts referenced. Name the ones this part of the work \
             answers to"
        )));
    }
    let mut references: Vec<String> = Vec::new();
    let mut references_more: Vec<(String, &'static str)> = Vec::new();
    for (reference, required) in &said {
        if reference.is_empty() {
            continue;
        }
        if *required && !required_ids.contains(reference) {
            required_ids.push(reference.clone());
        }
        if references.contains(reference) || references_more.iter().any(|(r, _)| r == reference) {
            continue;
        }
        if crate::session_work::is_kind(rec, reference, "contribution")? {
            if !usable(rec, reference)? {
                return fwd("a deleted post Python refuses in its own words");
            }
            references.push(reference.clone());
        } else if reference.starts_with("ent-") && referable_entry(rec, reference)? {
            references_more.push((reference.clone(), "entry"));
        } else if reference.starts_with("opr-") && rec.expectation(Some(reference))?.is_some() {
            references_more.push((reference.clone(), "work"));
        } else {
            return Ok(plain_refusal(format!(
                "{} is not a Turn, an entry or a request this record holds, so it cannot be \
                 referenced by the work: its run reads a Turn or an entry with `resolve` and a \
                 request with `history` work=",
                repr(reference)?
            )));
        }
    }
    // WHAT THE WORK ABOVE CARRIES DOWN (delivery correction C2): scope, exclusions, constraints
    // and reserved decisions, stated by this run for the child, with who stated them. They only
    // narrow; nothing reads them as a grant.
    let carry = match carried(args.get("carry"))? {
        Ok(carry) => carry.map(|mut carry| {
            carry.set(
                "stated_by",
                pyjson::dict([
                    ("participant", Py::str(&w.actor)),
                    ("run", Py::opt_str(grant.execution.as_deref())),
                ]),
            );
            carry.set("stated_at", Py::Float(world.now));
            carry
        }),
        Err(refused) => return Ok(plain_refusal(refused)),
    };
    // And the owner's follow-ups handed to this work, always, within the same bound.
    let mut handed: Vec<crate::artifacts::Act> = rec
        .children(&parent)?
        .into_iter()
        .filter(|a| a.is("follow-up-attached"))
        .collect();
    handed.sort_by_key(|a| a.seq);
    for a in handed {
        let post = match a.detail_text("turn")? {
            Some(turn) => turn,
            None => a.turn.clone().unwrap_or_default(),
        };
        if post.is_empty()
            || references.contains(&post)
            || references.len() >= MAX_REFERENCES
            || !crate::session_work::is_kind(rec, &post, "contribution")?
            || !usable(rec, &post)?
        {
            continue;
        }
        references.push(post);
    }
    // A repository directory for the child, declared and never inferred: a path names it, `true`
    // is the one this work declared. Mentis cuts no worktree and commits nothing.
    let repository: Option<Py> = match args.get("repository") {
        None => None,
        Some(v) if !v.truthy() => None,
        Some(Py::Str(named)) => {
            let named = strip(named);
            if !crate::pypath::isabs(named) {
                return Ok(plain_refusal(format!(
                    "{} is not an absolute directory for the child to work in",
                    repr(named)?
                )));
            }
            Some(pyjson::dict([(
                "path",
                Py::str(crate::pypath::declared_normpath(named)),
            )]))
        }
        Some(_) => {
            let Some(path) = declared_path(rec, &parent)? else {
                return Ok(plain_refusal(
                    "this work declares no repository directory, so a child cannot be given the \
                     same one. Name the directory instead (repository: \"C:/path/to/repo\")."
                        .into(),
                ));
            };
            Some(pyjson::dict([("path", Py::str(path))]))
        }
    };
    // A review names the work it reviews: this work, or work it delegated. One that names no
    // workspace works where the reviewed work was done.
    let reviewed = stripped(args, "review_of")?;
    let mut reviewed = reviewed;
    let mut repository = if reviewed.is_empty() {
        repository
    } else {
        let named_act = rec.act(Some(&reviewed))?;
        let mine = reviewed == parent
            || named_act
                .as_ref()
                .is_some_and(|a| a.caused_by.as_deref() == Some(parent.as_str()));
        if !mine {
            return Ok(plain_refusal(format!(
                "{} is neither this work nor work it delegated, so it is not this run's to hand \
                 to a review",
                repr(&reviewed)?
            )));
        }
        // A review names a Work (demoE E2-4): its request. The `work-delegated` act that handed
        // one out is read as that Work (the gate reads it so too); any other act of this lineage
        // is refused in words, never recorded as a review nothing can count.
        if reviewed != parent {
            let kind = named_act.as_ref().map(|a| a.act.clone()).unwrap_or_default();
            if kind != "expectation-recorded" {
                let handed = match named_act.as_ref() {
                    Some(a) if a.act == "work-delegated" => match &a.about {
                        Py::List(items) => items.first().and_then(Py::as_str).map(str::to_owned),
                        _ => None,
                    },
                    _ => None,
                };
                let handed = match handed {
                    Some(h)
                        if rec
                            .act(Some(&h))?
                            .is_some_and(|x| x.act == "expectation-recorded") =>
                    {
                        Some(h)
                    }
                    _ => None,
                };
                let Some(handed) = handed else {
                    return Ok(plain_refusal(format!(
                        "{} is a {} act, not a Work: review_of names the request of the work it \
                         reviews (this work, or the `expectation` delegate returned for work it \
                         delegated)",
                        repr(&reviewed)?,
                        kind
                    )));
                };
                reviewed = handed;
            }
        }
        let named = repository
            .as_ref()
            .and_then(|r| r.get("path"))
            .and_then(Py::as_str)
            .filter(|p| !p.is_empty())
            .map(str::to_owned);
        let place = match named {
            Some(named) => Some(named),
            None => declared_path(rec, &reviewed)?,
        };
        let mut declared = pyjson::dict([("review_of", Py::str(&reviewed))]);
        if let Some(place) = place {
            declared.set("path", Py::str(place));
        }
        Some(declared)
    };
    // A Reviewer Persona (including one supplied by a review activity) reviews
    // the Work it is handed even when the caller did not repeat `review_of`.
    // Record that lineage so this door and every later dispatch separate both
    // the authoring Participant and runtime.
    if reviewed.is_empty()
        && crate::work_routing::is_review(rec, persona.as_deref(), repository.as_ref())?
    {
        reviewed = parent.clone();
        let named = repository
            .as_ref()
            .and_then(|r| r.get("path"))
            .and_then(Py::as_str)
            .filter(|p| !p.is_empty())
            .map(str::to_owned);
        let place = match named {
            Some(named) => Some(named),
            None => declared_path(rec, &reviewed)?,
        };
        let mut declared = pyjson::dict([("review_of", Py::str(&reviewed))]);
        if let Some(place) = place {
            declared.set("path", Py::str(place));
        }
        repository = Some(declared);
    }
    // How far the child reaches: bounded by default.
    let reach = stripped(args, "reach")?;
    match reach.as_str() {
        "" | "work" => {}
        "conversation" => {
            // Only work that reaches the Conversation itself can pass that on.
            if !crate::artifacts::reaches_conversation(rec, &parent)? {
                return Ok(plain_refusal(
                    "this work does not reach its Conversation, so it cannot give a child that \
                     reach"
                        .into(),
                ));
            }
        }
        other => {
            return Ok(plain_refusal(format!(
                "reach is 'work' or 'conversation', not {}",
                repr(other)?
            )));
        }
    }
    // THE RUNTIME, MODEL AND EFFORT this delegation names, and on what basis: one Turn per field,
    // each checked on its own. The singular basis cites the runtime only.
    let named = Constraints {
        runtime: Some(stripped(args, "runtime")?).filter(|v| !v.is_empty()),
        model: Some(stripped(args, "model")?).filter(|v| !v.is_empty()),
        effort: Some(stripped(args, "effort")?).filter(|v| !v.is_empty()),
    };
    // THE EXECUTION NODE this delegation names: recorded on the child's request as a post records
    // it (`agent_post::constraints`), so its run is placed on that node or refused, never moved
    // to another (`admission`, `selection`). Distributed execution, 2026-12-06.
    let node = Some(stripped(args, "node")?).filter(|v| !v.is_empty());
    let basis = Some(stripped(args, "constraint_basis")?).filter(|v| !v.is_empty());
    let mut bases: Vec<(String, String)> = Vec::new();
    match args.get("constraint_bases") {
        None | Some(Py::None) => {}
        Some(Py::Dict(said)) => {
            let mut strange: Vec<String> = said
                .iter()
                .map(|(k, _)| k.clone())
                .filter(|k| !matches!(k.as_str(), "runtime" | "model" | "effort"))
                .collect();
            strange.sort();
            strange.dedup();
            if !strange.is_empty() {
                return Ok(plain_refusal(format!(
                    "`constraint_bases` names {}; it holds runtime, model and effort",
                    listed(&strange)?
                )));
            }
            for (k, v) in said {
                if !v.truthy() {
                    continue;
                }
                let Py::Str(v) = v else {
                    return fwd("a constraint's basis that isn't text");
                };
                let v = strip(v);
                if !v.is_empty() {
                    match bases.iter_mut().find(|(held, _)| held == k) {
                        Some(held) => held.1 = v.to_owned(),
                        None => bases.push((k.clone(), v.to_owned())),
                    }
                }
            }
        }
        Some(_) => {
            return Ok(plain_refusal(
                "`constraint_bases` holds a Turn per field: runtime, model, effort".into(),
            ));
        }
    }
    let mut unnamed: Vec<String> = bases
        .iter()
        .filter(|(k, _)| named.get(k).is_none())
        .map(|(k, _)| k.clone())
        .collect();
    unnamed.sort();
    if !unnamed.is_empty() {
        return Ok(plain_refusal(format!(
            "`constraint_bases` cites {}, which this delegation does not name",
            listed(&unnamed)?
        )));
    }
    if let Some(basis) = &basis
        && named.runtime.is_some()
        && !bases.iter().any(|(k, _)| k == "runtime")
    {
        bases.push(("runtime".into(), basis.clone()));
    }
    let mut cited_all: Vec<String> = Vec::new();
    for cited in basis.iter().chain(bases.iter().map(|(_, v)| v)) {
        if !cited_all.contains(cited) {
            cited_all.push(cited.clone());
        }
    }
    for cited in &cited_all {
        let by_asker = crate::session_work::is_kind(rec, cited, "contribution")?
            && rec
                .entry(cited)?
                .is_some_and(|e| e.attributed_to.as_deref() == Some(asked_by.as_str()));
        if !by_asker {
            return Ok(plain_refusal(format!(
                "{} is not a Turn by the person who asked for this work, so it cannot be the \
                 basis of a constraint on it",
                repr(cited)?
            )));
        }
        if !usable(rec, cited)? {
            return fwd("a constraint's basis Python refuses in its own words");
        }
    }
    // What the work needs, stated structurally.
    let difficulty = stripped(args, "difficulty")?;
    if !difficulty.is_empty() && !DIFFICULTIES.contains(&difficulty.as_str()) {
        let known: Vec<String> = DIFFICULTIES.iter().map(|d| (*d).to_owned()).collect();
        return Ok(plain_refusal(format!(
            "difficulty is one of {}, not {}",
            listed(&known)?,
            repr(&difficulty)?
        )));
    }
    let advisory = stripped(args, "advisory_tier")?;
    if !advisory.is_empty() && !TIERS.contains(&advisory.as_str()) {
        let known: Vec<String> = TIERS.iter().map(|t| (*t).to_owned()).collect();
        return Ok(plain_refusal(format!(
            "advisory_tier is one of {}, not {}",
            listed(&known)?,
            repr(&advisory)?
        )));
    }
    let sensitive = match args.get("authority_sensitive") {
        None => false,
        Some(Py::Bool(value)) => *value,
        Some(_) => return Ok(plain_refusal("authority_sensitive is true or false".into())),
    };
    let required = match crate::work_routing::work_requirements(
        rec,
        &crate::requirements::Asked {
            solution: args.get("solution"),
            reasoning: args.get("reasoning"),
            relation: args.get("relation"),
            relation_ref: args.get("relation_ref"),
            exploratory: args.get("exploratory"),
            done_when: args.get("done_when"),
            scope: args.get("scope"),
        },
        &Work {
            difficulty: Some(difficulty.as_str()).filter(|d| !d.is_empty()),
            requires: &requires,
            parent: Some(&parent),
            participant: Some(&target),
            activity: activity.as_deref(),
            references: &references,
            ..Work::default()
        },
    )? {
        Ok(required) => required,
        Err(why) => return Ok(plain_refusal(why)),
    };
    // A revision of work that failed substantively is reassessed, never escalated
    // (`_reassessment`, owner D4): refused unless this call states the solution and the reasoning
    // itself, and shown what the failed attempt had. The same whether the relation was stated,
    // found in the record, or found and overridden.
    let mut reassessment: Option<Py> = None;
    if let Some(rel) = required
        .requirements
        .as_ref()
        .and_then(|r| r.get("relation"))
    {
        let value = rel.get("value").and_then(Py::as_str).unwrap_or("");
        let source = rel.get("source").and_then(Py::as_str).unwrap_or("");
        let detected = rel.get("detected").filter(|d| d.truthy());
        let overridden = detected
            .and_then(|d| d.get("overridden"))
            .is_some_and(Py::truthy);
        let (how, prior): (Option<String>, Vec<String>) = if crate::requirements::INHERITING
            .contains(&value)
            && matches!(source, "stated" | "inherited")
        {
            (
                Some(
                    if source == "stated" {
                        "stated"
                    } else {
                        "found in the record"
                    }
                    .into(),
                ),
                required.prior.clone(),
            )
        } else if value == "implements" && !rel.get("approval").is_some_and(Py::truthy) {
            (
                Some("an `implements` that names no owner approval".into()),
                required.prior.clone(),
            )
        } else if overridden && value == "new" {
            let found = match detected.and_then(|d| d.get("ref")) {
                Some(Py::List(ids)) => ids
                    .iter()
                    .filter_map(|id| id.as_str().map(str::to_owned))
                    .collect(),
                _ => Vec::new(),
            };
            (
                Some(format!(
                    "found in the record, though relation {} was stated",
                    repr(value)?
                )),
                found,
            )
        } else {
            (None, Vec::new())
        };
        if let Some(how) = how {
            let mut failed = Vec::new();
            for exp in &prior {
                let mut scope = crate::artifacts::InTxn {
                    tx: &mut rec.tx,
                    n: 0,
                };
                // What cannot be read is no evidence of failure, as Python reads it.
                if let Ok(Some(row)) = mentis_ops::evidence::substantive_failure(&mut scope, exp) {
                    failed.push(row);
                }
            }
            if !failed.is_empty() {
                let (solution, reasoning) =
                    (stripped(args, "solution")?, stripped(args, "reasoning")?);
                if solution.is_empty() || reasoning.is_empty() {
                    let mut words = Vec::new();
                    for p in &failed {
                        let profile = p.requirements.to_py();
                        let field = |name: &str| -> R<String> {
                            py_repr(profile.get(name).unwrap_or(&Py::None))
                        };
                        words.push(format!(
                            "{} ran on {} {} at {} with solution {} and reasoning {}, and failed \
                             substantively ({}; evidence {})",
                            p.expectation.as_deref().unwrap_or("None"),
                            p.runtime.as_deref().unwrap_or("None"),
                            p.model
                                .as_deref()
                                .filter(|m| !m.is_empty())
                                .unwrap_or("(its default model)"),
                            p.effort
                                .as_deref()
                                .filter(|e| !e.is_empty())
                                .unwrap_or("its default effort"),
                            field("solution")?,
                            field("reasoning")?,
                            p.level
                                .as_deref()
                                .filter(|l| !l.is_empty())
                                .unwrap_or("review blocked"),
                            listed(&p.evidence)?
                        ));
                    }
                    return Ok(plain_refusal(format!(
                        "this revises or continues work that failed substantively ({how}): {}. A \
                         revision of failed work is reassessed, not escalated (owner, D4): state \
                         `solution` (is the answer known?) and `reasoning` for the revision \
                         yourself, judged afresh from the evidence -- the same values are allowed \
                         if they are still right",
                        words.join("; ")
                    )));
                }
                let shown: Vec<Py> = failed
                    .iter()
                    .map(|p| {
                        pyjson::dict([
                            ("expectation", Py::opt_str(p.expectation.as_deref())),
                            ("started", Py::opt_str(p.started.as_deref())),
                            ("runtime", Py::opt_str(p.runtime.as_deref())),
                            ("model", Py::opt_str(p.model.as_deref())),
                            ("effort", Py::opt_str(p.effort.as_deref())),
                            ("requirements", p.requirements.to_py()),
                            ("level", Py::opt_str(p.level.as_deref())),
                            ("failure_class", Py::opt_str(p.failure_class.as_deref())),
                            ("evidence", strs(&p.evidence)),
                        ])
                    })
                    .collect();
                let evidence: Vec<String> =
                    failed.iter().flat_map(|p| p.evidence.clone()).collect();
                let mut said = pyjson::dict([
                    ("prior", Py::List(shown)),
                    ("evidence", strs(&evidence)),
                    (
                        "restated",
                        pyjson::dict([
                            ("solution", Py::str(&solution)),
                            ("reasoning", Py::str(&reasoning)),
                        ]),
                    ),
                ]);
                if source != "stated" || overridden || value == "implements" {
                    said.set("detected", Py::Bool(true));
                }
                reassessment = Some(said);
            }
        }
    }
    let routed = crate::work_routing::routing_inputs(
        rec,
        &Routing {
            difficulty: Some(difficulty.as_str()).filter(|d| !d.is_empty()),
            authority_sensitive: sensitive,
            advisory_tier: Some(advisory.as_str()).filter(|a| !a.is_empty()),
            advisory_by: Some(&w.actor),
            activity: activity.as_deref(),
            persona: persona.as_deref(),
            repository: repository.as_ref(),
            requirements: required.requirements.as_ref(),
            ..Routing::default()
        },
    )?;
    let tier = routed
        .as_ref()
        .and_then(|r| r.get("required_tier"))
        .is_some_and(Py::truthy);
    let mut warnings = required.warnings.clone();
    // A review over work that returned incomplete is warned, not refused.
    if crate::work_routing::is_review(rec, persona.as_deref(), repository.as_ref())? {
        let over = if reviewed.is_empty() {
            &parent
        } else {
            &reviewed
        };
        warnings.extend(review_readiness(rec, over)?);
    }
    if !inferred.is_empty() {
        warnings.push(format!(
            "requires {} was inferred from the brief's wording (it mentions a UI build, \
             Playwright, browser tests or the render check); state `requires` -- [] for none -- \
             if the work does not need them",
            listed(&inferred)?
        ));
    }
    // WHICH RUNTIME, AND ON WHAT BASIS (`resolve_runtime`, `_delegated_judge`): a named runtime
    // stays as named; otherwise the target's declared default binds when it could take this work
    // now, judged against the catalogues (asked for by a second job: `turns::NEEDS_OFFERS`), and
    // gives way to independent review.
    let review =
        crate::mars::admission::review_signal(rec, persona.as_deref(), repository.as_ref())
            .map_err(crate::artifacts::Stop::Write)?;
    if review.avoid_participant.as_deref() == Some(target.as_str()) {
        return Ok(plain_refusal(
            "independent review must be delegated to a Participant other than the Participant \
             whose run authored the reviewed work"
                .into(),
        ));
    }
    let author = review.avoid_runtime;
    let child_conversation = match &picked {
        Some(picked) => match rec.expectation(Some(picked))? {
            Some(exp) => where_quietly(rec, &w, grant, exp.conversation.as_deref(), &parent)?,
            None => None,
        },
        None => {
            let asked = match args.get("conversation") {
                Some(Py::Str(asked)) => Some(asked.clone()),
                Some(v) if v.truthy() => {
                    return fwd("a Conversation named by something that isn't an id");
                }
                _ => None,
            };
            where_quietly(rec, &w, grant, asked.as_deref(), &parent)?
        }
    };
    let named_governed: Vec<String> = governed.clone().unwrap_or_default();
    let mut judged_requires = requires.clone();
    if let Some(child) = &child_conversation {
        for r in crate::agent_post::material_requirements(
            rec,
            child,
            persona.as_deref(),
            &named_governed,
        )? {
            if !judged_requires.contains(&r) {
                judged_requires.push(r);
            }
        }
    }
    let now = world.now;
    let judging =
        |rec: &mut Rec<'_, '_>, tier: Option<&str>| -> R<crate::mars::selection::Request> {
            Ok(crate::mars::selection::Request {
                requires: judged_requires.clone(),
                model: named.model.clone(),
                tier: tier.map(str::to_owned),
                standing: crate::mars::model::standing(&mut rec.tx)?,
                holds: crate::mars::quota::read(&mut rec.tx, now)?,
                auth_holds: crate::mars::auth::read(&mut rec.tx, now)?,
                ..crate::mars::selection::Request::default()
            })
        };
    let mut runtime = named.runtime.clone();
    // `(source, declaration)` of a runtime this records.
    let mut source: Option<(&'static str, Option<String>)> = None;
    if let Some(named_runtime) = named.runtime.clone() {
        source = Some(("named", None));
        // A named runtime stays as named; if it is the reviewed work's, the carrier is told.
        if author.as_deref() == Some(named_runtime.as_str()) {
            warnings.push(format!(
                "runtime {named_runtime} is fixed (named) and is the runtime the reviewed work \
                 ran on, so this review is not independent by runtime"
            ));
        }
        let Some(offers) = world.offers else {
            return fwd(crate::turns::NEEDS_OFFERS);
        };
        // ONE THAT LACKS WHAT THE WORK REQUIRES IS REFUSED HERE, before anything is written.
        let listed = crate::mars::selection::catalogued(offers);
        if let Some(lacking) =
            crate::mars::chooser::named_lacks(&listed, &named_runtime, &judged_requires)
        {
            return Ok(plain_refusal(lacking));
        }
        // AND ONE KNOWN TO BE EXHAUSTED is said to the carrier before it runs.
        let request = judging(rec, None)?;
        if let Some(why) = crate::mars::selection::declines(offers, &named_runtime, &request, now) {
            warnings.push(format!(
                "the named runtime {named_runtime} cannot take this work now ({why}); it is a \
                 preference, so Mentis will run the work on a capable runtime with capacity \
                 instead"
            ));
        }
    } else {
        let declared = crate::mars::admission::runtime_default(rec, &target)
            .map_err(crate::artifacts::Stop::Write)?;
        if let Some(declared) = declared
            && let Some(preferred) = declared.runtime.clone()
        {
            let Some(offers) = world.offers else {
                return fwd(crate::turns::NEEDS_OFFERS);
            };
            let required_tier = routed
                .as_ref()
                .and_then(|r| r.get("required_tier"))
                .and_then(Py::as_str)
                .map(str::to_owned);
            let request = judging(rec, required_tier.as_deref())?;
            let binds =
                crate::mars::selection::declines(offers, &preferred, &request, now).is_none();
            // `yield_to_review(declared, yields_to(cv, persona, author))`.
            let review_persona = match persona.as_deref() {
                Some(p) => crate::mars::admission::persona_name(rec, Some(p))
                    .map_err(crate::artifacts::Stop::Write)?
                    .to_lowercase()
                    .contains("review"),
                None => true,
            };
            let yields = review_persona && author.as_deref() == Some(preferred.as_str());
            if binds && !yields {
                runtime = Some(preferred);
                source = Some(("participant-default", Some(declared.declaration)));
            }
        }
    }
    // Nothing says how hard this is, so its run gets the soft default tier, and is told so;
    // discovered work picked up keeps whatever its own request recorded.
    let picked_routed = match &picked {
        Some(picked) => rec
            .act(Some(picked))?
            .is_some_and(|a| matches!(a.detail.get("routing"), Some(v) if v.truthy())),
        None => false,
    };
    if !tier && !picked_routed {
        let place = match runtime.as_deref() {
            None => String::new(),
            Some(rt) => {
                let backend = world.offers.and_then(|offers| {
                    crate::mars::selection::catalogued(offers)
                        .into_iter()
                        .find(|b| b.get("id").and_then(serde_json::Value::as_str) == Some(rt))
                });
                match backend.and_then(|b| {
                    crate::mars::chooser::adequate_first(b, "coding", named.model.as_deref())
                }) {
                    Some((model, effort)) => format!("; on {rt} that is {model} at {effort}"),
                    None => format!("; on {rt} that is the runtime's coding-tier model"),
                }
            }
        };
        warnings.push(format!(
            "no difficulty was stated and none could be inherited from the work this continues, \
             so the default tier \"coding\" applies{place}. State `solution` (is the answer \
             known? a small change whose answer is not known is open) and `reasoning` (how much \
             thinking it needs, not its size) if the work needs more"
        ));
    }
    // `constraint_of`: what the request records of its runtime, model, effort and node.
    let constrained = if runtime.is_some()
        || named.model.is_some()
        || named.effort.is_some()
        || node.is_some()
    {
        let mut out = pyjson::dict([
            ("runtime", Py::opt_str(runtime.as_deref())),
            ("model", Py::opt_str(named.model.as_deref())),
            ("effort", Py::opt_str(named.effort.as_deref())),
            ("requires", strs(&requires)),
            ("supplied_by", Py::str(&w.actor)),
            ("basis", Py::opt_str(basis.as_deref())),
        ]);
        if let Some((said, _)) = &source {
            out.set("source", Py::str(*said));
        }
        let mut fields = Py::Dict(Vec::new());
        if runtime.is_some() {
            fields.set("runtime", Py::str(source.as_ref().map_or("named", |s| s.0)));
        }
        if named.model.is_some() {
            fields.set("model", Py::str("named"));
        }
        if named.effort.is_some() {
            fields.set("effort", Py::str("named"));
        }
        if let Some(node) = &node {
            fields.set("node", Py::str("named"));
            out.set("node", Py::str(node));
        }
        out.set("field_sources", fields);
        if !bases.is_empty() {
            out.set(
                "constraint_bases",
                Py::Dict(bases.iter().map(|(k, v)| (k.clone(), Py::str(v))).collect()),
            );
        }
        if let Some((_, Some(declaration))) = &source {
            out.set("declaration", Py::str(declaration));
        }
        Some(out)
    } else {
        None
    };
    // A restricted child: its returns are its own. The restriction says why.
    let restricted = args.get("restricted").is_some_and(Py::truthy);
    let restricted_because = match args.get("restricted_because") {
        None => "restricted by its delegation".to_owned(),
        Some(v) if !v.truthy() => "restricted by its delegation".to_owned(),
        Some(Py::Str(why)) => why.clone(),
        Some(_) => return fwd("a restriction's reason that isn't text"),
    };
    if restricted && strip(&restricted_because).is_empty() {
        return fwd("a restriction that says no why, which Python refuses in its own way");
    }
    let because = match args.get("because") {
        None => Py::None,
        Some(v) if !v.truthy() => Py::None,
        Some(v @ Py::Str(_)) => v.clone(),
        Some(_) => return fwd("a because that isn't text"),
    };
    // PICKING UP DISCOVERED WORK, AS ITSELF: assigned where it stands, keeping its identity, the
    // Turn that described it, who found it and under what. One claim, in this transaction.
    if let Some(picked) = picked.clone() {
        let quoted = repr(&picked)?;
        let Some(exp) = rec.expectation(Some(&picked))? else {
            return Ok(plain_refusal(format!(
                "{quoted} is not a request in this record"
            )));
        };
        if !crate::artifacts::is_finding(rec, &exp)? {
            return Ok(plain_refusal(format!(
                "{quoted} is not discovered work in this record"
            )));
        }
        if crate::session_work::assigned_carrier(rec, &exp)?
            .0
            .is_some()
        {
            return Ok(plain_refusal(format!(
                "{quoted} is already carried; picking it up again would take it from whoever has it"
            )));
        }
        // Only what the owner chose to pursue, or what their permission covers.
        if !permitted && crate::session_work::owner_selected(rec, &picked)?.is_none() {
            return Ok(plain_refusal(format!(
                "{quoted} is a finding the owner has not chosen to pursue, and their follow-up \
                 permission does not cover it. It stays recorded; the owner is asked about it \
                 once the work it was found under is finished"
            )));
        }
        let conversation = match where_(rec, &w, grant, exp.conversation.as_deref(), &parent)? {
            Ok(conversation) => conversation,
            Err(refused) => return Ok(refused),
        };
        // (The claim and the owner's word are asked again in Python's transaction; this job is
        // one transaction, so what was read above is what stands.)
        link(
            rec,
            world,
            &target,
            &conversation,
            "participates-in",
            "takes part",
            &w.actor,
            &w.wrote,
        )?;
        let mut parts = vec![pyjson::dict([
            ("type", Py::str("text")),
            ("text", Py::str(&work)),
        ])];
        parts.extend(handed_parts);
        let turn = say_handing(
            rec,
            world,
            &conversation,
            &w.actor,
            parts,
            exp.turn.as_deref(),
            &w.wrote,
            vec![Py::str(&target)],
        )?;
        let assign_because = match args.get("because") {
            Some(v) if v.truthy() => match v {
                Py::Str(said) => said.clone(),
                _ => return fwd("a because that isn't text"),
            },
            _ => "picked up discovered work".to_owned(),
        };
        let mut detail = pyjson::dict([
            ("picked_up_under", Py::str(&parent)),
            ("execution", Py::opt_str(grant.execution.as_deref())),
        ]);
        if !reach.is_empty() {
            detail.set("reach", Py::str(&reach));
        }
        if let Some(repository) = &repository {
            detail.set("repository", repository.clone());
        }
        if let Some(governed) = &governed {
            detail.set("governed", strs(governed));
        }
        if let Some(activity) = &activity {
            detail.set("activity", Py::str(activity));
        }
        if !references.is_empty() {
            detail.set("references", strs(&references));
        }
        said_more(&mut detail, &references_more, &required_ids, carry.as_ref());
        if let Some(constrained) = &constrained {
            detail.set("constraints", constrained.clone());
        }
        if let Some(routed) = &routed {
            detail.set("routing", routed.clone());
        }
        if let Some(reassessment) = &reassessment {
            detail.set("reassessment", reassessment.clone());
        }
        act(
            rec,
            world,
            &w.actor,
            ASSIGNED,
            exp.conversation.as_deref(),
            exp.turn.as_deref(),
            None,
            Py::str(assign_because),
            Some(&picked),
            vec![Py::str(&target)],
            detail,
        )?;
        if restricted {
            let id = (world.new_id)("opr");
            crate::artifacts::restrict(rec, &picked, &w.actor, &restricted_because, world.now, id)?;
        }
        let mut delegated = pyjson::dict([
            ("participant", Py::str(&target)),
            ("persona", Py::opt_str(persona.as_deref())),
            ("picked_up", Py::Bool(true)),
        ]);
        if let Some(activity) = &activity {
            delegated.set("activity", Py::str(activity));
        }
        for (key, value) in &provenance {
            delegated.set(key, value.clone());
        }
        delegated.set("artifacts", strs(&artifacts));
        delegated.set(
            "reach",
            Py::str(if reach.is_empty() { "work" } else { &reach }),
        );
        delegated.set("restricted", Py::Bool(restricted));
        delegated.set("constraints", constrained.clone().unwrap_or(Py::None));
        if let Some(routed) = &routed {
            delegated.set("routing", routed.clone());
        }
        if let Some(reassessment) = &reassessment {
            delegated.set("reassessment", reassessment.clone());
        }
        delegated.set("requires", strs(&requires));
        if !inferred.is_empty() {
            delegated.set("requires_inferred", strs(&inferred));
        }
        if !references.is_empty() {
            delegated.set("references", strs(&references));
        }
        delegated.set(
            "return_expected",
            Py::Bool(args.get("return_to_me").is_some_and(Py::truthy)),
        );
        let delegation = act(
            rec,
            world,
            &w.actor,
            "work-delegated",
            Some(&conversation),
            Some(&turn),
            Some((&grant.execution, &grant.runtime)),
            Py::None,
            Some(&parent),
            vec![Py::str(&picked)],
            delegated,
        )?;
        let mut body = pyjson::dict([
            ("ok", Py::Bool(true)),
            ("turn", Py::str(&turn)),
            ("expectation", Py::str(&picked)),
            ("delegation", Py::str(&delegation)),
            ("conversation", Py::str(&conversation)),
            ("parent_expectation", Py::str(&parent)),
            ("picked_up", Py::Bool(true)),
        ]);
        for (key, value) in provenance {
            body.set(key, value);
        }
        if !warnings.is_empty() {
            body.set("warnings", strs(&warnings));
        }
        not_handed(rec, grant, &artifacts, &mut body)?;
        body.set(
            "dispatches",
            Py::List(vec![pyjson::dict([
                ("expectation", Py::str(&picked)),
                ("resumed_from", Py::None),
                ("child_of", Py::str(&parent)),
            ])]),
        );
        body.set(
            "note",
            Py::str("the same expectation, now assigned; the parent is NOT satisfied by this"),
        );
        rec.rendered_after = Some(work);
        return Ok(Answer { status: 200, body });
    }
    // Where it is said: the Conversation this run was dispatched into, or one this execution opened
    // itself under this request (`_where`).
    let asked_conversation = match args.get("conversation") {
        None => None,
        Some(v) if !v.truthy() => None,
        Some(Py::Str(asked)) => Some(asked.clone()),
        Some(_) => return fwd("a Conversation named by something that isn't an id"),
    };
    let conversation = match where_(rec, &w, grant, asked_conversation.as_deref(), &parent)? {
        Ok(conversation) => conversation,
        Err(refused) => return Ok(refused),
    };
    let expects = match args.get("expects") {
        None => "result".to_owned(),
        Some(v) if !v.truthy() => "result".to_owned(),
        Some(Py::Str(kind)) => kind.clone(),
        Some(_) => return fwd("an expectation kind that isn't text"),
    };
    // The Topics the delegation is filed under, of this Conversation.
    let topics: Vec<String> = match args.get("topics") {
        None => Vec::new(),
        Some(v) if !v.truthy() => Vec::new(),
        Some(Py::List(items)) => {
            let mut out = Vec::new();
            for item in items {
                match item {
                    Py::Str(topic) if !topic.is_empty() => out.push(topic.clone()),
                    _ => return fwd("a Topic named by something that isn't an id"),
                }
            }
            out
        }
        Some(_) => return fwd("Topics that aren't a list"),
    };
    let resume_on_return = args.get("resume_on_return").is_some_and(Py::truthy);
    let returns = resume_on_return || args.get("return_to_me").is_some_and(Py::truthy);

    // Every write of the delegation, and its key, in one transaction.
    link(
        rec,
        world,
        &target,
        &conversation,
        "participates-in",
        "takes part",
        &w.actor,
        &w.wrote,
    )?;
    let mut parts = vec![pyjson::dict([
        ("type", Py::str("text")),
        ("text", Py::str(&work)),
    ])];
    parts.extend(handed_parts);
    let turn = say_handing(
        rec,
        world,
        &conversation,
        &w.actor,
        parts,
        None,
        &w.wrote,
        vec![Py::str(&target)],
    )?;
    // Filed once at a time: a Topic named twice is one filing.
    let mut filed_under: Vec<&String> = Vec::new();
    for topic in &topics {
        if filed_under.contains(&topic) {
            continue;
        }
        filed_under.push(topic);
        crate::turns::file_under(rec, world, &turn, topic, &conversation, &w.actor, &w.wrote)?;
    }
    let mut detail = pyjson::dict([(
        "returns_to",
        if returns { Py::str(&w.actor) } else { Py::None },
    )]);
    if resume_on_return {
        detail.set("resume_on_return", Py::Bool(true));
    }
    if !reach.is_empty() {
        detail.set("reach", Py::str(&reach));
    }
    if let Some(repository) = &repository {
        detail.set("repository", repository.clone());
    }
    if let Some(constrained) = &constrained {
        detail.set("constraints", constrained.clone());
    }
    if let Some(routed) = &routed {
        detail.set("routing", routed.clone());
    }
    if let Some(reassessment) = &reassessment {
        detail.set("reassessment", reassessment.clone());
    }
    if let Some(governed) = &governed {
        detail.set("governed", strs(governed));
    }
    if let Some(activity) = &activity {
        detail.set("activity", Py::str(activity));
    }
    if !references.is_empty() {
        detail.set("references", strs(&references));
    }
    said_more(&mut detail, &references_more, &required_ids, carry.as_ref());
    if let Some(mode) = &child_mode {
        detail.set("execution_mode", mode.clone());
    }
    detail.set("expects", Py::str(&expects));
    if !requires.is_empty() {
        detail.set("requires", strs(&requires));
    }
    let child = act(
        rec,
        world,
        &w.actor,
        EXPECTATION,
        Some(&conversation),
        Some(&turn),
        None,
        because,
        Some(&parent),
        vec![Py::str(&target)],
        detail,
    )?;
    if !inherited_authority.is_empty() {
        act(
            rec,
            world,
            &w.actor,
            "authority-granted",
            Some(&conversation),
            Some(&turn),
            // `Conversations.grant_authority`'s columns: no run, about its origin only.
            None,
            Py::str(
                "inherited from the explicit governed grant on the Work that delegated this task",
            ),
            Some(&child),
            vec![Py::str(&parent)],
            pyjson::dict([
                (
                    "operations",
                    Py::List(inherited_authority.iter().map(Py::str).collect()),
                ),
                ("source", Py::str("delegated")),
                ("origin", Py::str(&parent)),
            ]),
        )?;
    }
    if restricted {
        let id = (world.new_id)("opr");
        crate::artifacts::restrict(rec, &child, &w.actor, &restricted_because, world.now, id)?;
    }
    let mut delegated = pyjson::dict([
        ("participant", Py::str(&target)),
        ("persona", Py::opt_str(persona.as_deref())),
    ]);
    if let Some(activity) = &activity {
        delegated.set("activity", Py::str(activity));
    }
    for (key, value) in &provenance {
        delegated.set(key, value.clone());
    }
    delegated.set("artifacts", strs(&artifacts));
    delegated.set(
        "reach",
        Py::str(if reach.is_empty() { "work" } else { &reach }),
    );
    delegated.set("restricted", Py::Bool(restricted));
    delegated.set("constraints", constrained.clone().unwrap_or(Py::None));
    if let Some(routed) = &routed {
        delegated.set("routing", routed.clone());
    }
    if let Some(reassessment) = &reassessment {
        delegated.set("reassessment", reassessment.clone());
    }
    if !inferred.is_empty() {
        delegated.set("requires_inferred", strs(&inferred));
    }
    if !references.is_empty() {
        delegated.set("references", strs(&references));
    }
    delegated.set("return_expected", Py::Bool(returns));
    if resume_on_return {
        delegated.set("resume_on_return", Py::Bool(true));
    }
    let delegation = act(
        rec,
        world,
        &w.actor,
        "work-delegated",
        Some(&conversation),
        Some(&turn),
        Some((&grant.execution, &grant.runtime)),
        Py::None,
        Some(&parent),
        vec![Py::str(&child)],
        delegated,
    )?;
    // What it corrects, linked when it is made (`dispatch.corrective_regards`): what a `revises`
    // names, and work in another Conversation a referenced post names: linked, never continued.
    let regarding = crate::work_routing::corrective_regards(
        rec,
        required.requirements.as_ref(),
        &references,
        Some(&parent),
        None,
    )?;
    if !regarding.is_empty() {
        crate::regarding::link_regarding(rec, world, &child, &regarding, &w.actor, &w.wrote)?;
    }
    let mut body = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("turn", Py::str(&turn)),
        ("expectation", Py::str(&child)),
        ("delegation", Py::str(&delegation)),
        ("conversation", Py::str(&conversation)),
        ("parent_expectation", Py::str(&parent)),
    ]);
    if !regarding.is_empty() {
        body.set("regarding", strs(&regarding));
    }
    for (key, value) in provenance {
        body.set(key, value);
    }
    if !warnings.is_empty() {
        body.set("warnings", strs(&warnings));
    }
    not_handed(rec, grant, &artifacts, &mut body)?;
    // What the door starts once this is durable: the child, as recorded. Never part of what the
    // caller is answered, and never kept for a resend.
    body.set(
        "dispatches",
        Py::List(vec![pyjson::dict([
            ("expectation", Py::str(&child)),
            ("resumed_from", Py::None),
            ("child_of", Py::str(&parent)),
        ])]),
    );
    body.set(
        "note",
        Py::str("the parent expectation is NOT satisfied by this"),
    );
    // What the render check says of the Turn just written is answered after the key.
    rec.rendered_after = Some(work);
    Ok(Answer { status: 200, body })
}

#[cfg(test)]
mod needs_ui_tests {
    use super::needs_ui;

    #[test]
    fn a_capital_k_is_an_ordinary_letter_and_only_pythons_own_folds_forward() {
        assert_eq!(needs_ui("OK, tidy the Keys module"), Some(false));
        assert_eq!(needs_ui("OK: run the Playwright tests"), Some(true));
        for folded in ['\u{17f}', '\u{131}', '\u{130}', '\u{212a}'] {
            assert_eq!(needs_ui(&format!("a brief with {folded}")), None);
        }
    }
}
