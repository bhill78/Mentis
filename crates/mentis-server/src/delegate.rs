//! `delegate` on the M2 writer: a run hands a piece of the work it carries to another Participant,
//! keeping the lineage intact. The child request is caused by the parent and never satisfies it.
//!
//! **Native for the shape real delegations take** (a new child, to an agent Participant, by
//! Workflow activity or not, with its step's Persona and Disciplines, governed material,
//! references, stated requirements and whether it is handed back). Everything this port does
//! not read is decided before anything is written and forwards, so Python answers it whole:
//! a hand-started session, picked-up discovered work, `execution_mode`, `artifacts`,
//! `repository` and `review_of`, a widened `reach`, a named runtime, model or effort (and their
//! bases), `topics`, `restricted`, another Conversation, a parent that is a finding, a
//! Participant with a declared runtime default (the MARS catalogue judges it), review work
//! (`review_readiness`), work that continues other work (`_reassessment` reads its evidence),
//! and an unseen follow-up of the owner's.
//!
//! One keyed transaction: the Participant's place in the Conversation, the Turn, the child
//! request and the `work-delegated` act. The door is handed the child's dispatch and starts it.

use mentis_record::pyjson::{self, Py};

use crate::artifacts::{Grant, R, Rec, fwd, py_repr, repr};
use crate::leases::{Answer, is_py_space, plain_refusal, structured};
use crate::turns::{EXPECTATION, World, act, admitted, link, say, who};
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

/// The arguments this port does not read at all: each forwards, before anything is read.
const FORWARDED: [(&str, &str); 12] = [
    ("expectation", "picked-up discovered work"),
    ("execution_mode", "a stated execution mode"),
    ("artifacts", "artifacts handed on"),
    ("repository", "a repository for the child"),
    ("review_of", "a review naming what it reviews"),
    ("runtime", "a named runtime"),
    ("model", "a named model"),
    ("effort", "a named effort"),
    ("constraint_basis", "a constraint's basis"),
    ("constraint_bases", "a constraint's bases"),
    ("topics", "Topics to file the delegation under"),
    ("restricted", "a restricted child"),
];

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
    if work.chars().any(|c| matches!(c, 'ſ' | 'ı' | 'İ' | 'K')) {
        return None;
    }
    let text: Vec<char> = work.chars().flat_map(char::to_lowercase).collect();
    let boundary = |at: usize| {
        let before = at.checked_sub(1).and_then(|i| text.get(i)).is_some_and(|c| is_word(*c));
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
                    && (boundary(end) || lit(end, "s").is_some_and(&boundary))
                {
                    return Some(true);
                }
            }
        }
        // \bnpm\s+run\s+build\b
        if lit(at, "npm")
            .and_then(&space)
            .and_then(|at| lit(at, "run"))
            .and_then(&space)
            .and_then(|at| lit(at, "build"))
            .is_some_and(&boundary)
        {
            return Some(true);
        }
        // \bbuild(?:ing)?\s+the\s+(?:web\s+)?ui\b
        if let Some(end) = lit(at, "build") {
            for start in [Some(end), lit(end, "ing")].into_iter().flatten() {
                let Some(the) = space(start).and_then(|at| lit(at, "the")).and_then(&space) else {
                    continue;
                };
                let web = lit(the, "web").and_then(&space);
                for ui in [Some(the), web].into_iter().flatten() {
                    if lit(ui, "ui").is_some_and(&boundary) {
                        return Some(true);
                    }
                }
            }
        }
        // \bui\s+build\b
        if lit(at, "ui")
            .and_then(&space)
            .and_then(|at| lit(at, "build"))
            .is_some_and(&boundary)
        {
            return Some(true);
        }
        // \brender[-_ ]check\b
        if let Some(end) = lit(at, "render")
            && matches!(text.get(end), Some('-' | '_' | ' '))
            && lit(end + 1, "check").is_some_and(&boundary)
        {
            return Some(true);
        }
    }
    Some(false)
}

/// `current_of(corpus, ref)`: what a pinned reference names now: (the version to use, whether it
/// stands, why not).
fn current_of(rec: &mut Rec<'_, '_>, pinned: &str) -> R<(Option<String>, bool, Option<&'static str>)> {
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
fn activities_of(rec: &mut Rec<'_, '_>, reference: &str) -> R<Vec<Py>> {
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
fn usable(rec: &mut Rec<'_, '_>, id: &str) -> R<bool> {
    let Some(entry) = rec.entry(id)? else {
        return Ok(false);
    };
    if entry.family.as_deref() != Some("entry")
        || matches!(entry.def_name.as_deref(), Some("deletion" | "anchor") | None)
    {
        return Ok(false);
    }
    Ok(rec.presented(id)?.is_some_and(|now| !now.deleted))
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
    if grant.scope == crate::session_grant::SESSION_SCOPE {
        return fwd("a hand-started session's delegation");
    }
    for (name, what) in FORWARDED {
        if args.get(name).is_some_and(|v| *v != Py::None) {
            return fwd(what);
        }
    }
    let w = who(grant)?;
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
    // The owner's later word comes first: Python shows it instead, and records the showing.
    let execution = grant.execution.clone().unwrap_or_default();
    if !crate::mars::recovery::unseen_follow_ups(rec, &asked, &execution)?.is_empty() {
        return fwd("an unseen follow-up of the owner's, shown instead of delegating");
    }
    let quoted = repr(&target)?;
    if !crate::session_work::is_kind(rec, &target, "participant")? {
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
    let alias = crate::contribute::alias(rec, &target)?;
    if them.body.get("alias").and_then(Py::as_str) != Some(alias.as_str()) {
        return fwd("a renamed Participant, read as its later version");
    }
    let about = match them.body.get("about") {
        None | Some(Py::None) => "",
        Some(Py::Str(about)) => about.as_str(),
        Some(_) => return fwd("a Participant described by something that isn't text"),
    };
    // Not to a CLI-session Participant: it is not an agent Mentis runs.
    if (about.starts_with(CLI_ABOUT) && them.written_by.as_deref() == Some(CLI_WRITTEN_BY))
        || alias == SESSION_PARTICIPANT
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
    // Not back at the person who asked. A finding the owner chose to pursue was asked for by the
    // owner, which Python reads from the selection.
    if crate::artifacts::is_finding(rec, &asked)? {
        return fwd("work under a finding, whose requester Python reads");
    }
    let asked_by = asked.actor.clone().unwrap_or_default();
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
            return Ok(plain_refusal(format!("{} is not a Persona", repr(persona)?)));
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
    // The posts the work answers to, by reference.
    let said: Vec<String> = match args.get("references") {
        None | Some(Py::None) => Vec::new(),
        Some(Py::List(items)) => {
            let mut out = Vec::new();
            for item in items {
                match item {
                    Py::Str(id) => out.push(strip(id).to_owned()),
                    v if !v.truthy() => out.push(String::new()),
                    _ => return fwd("a reference that isn't an id"),
                }
            }
            out
        }
        Some(_) => {
            return Ok(plain_refusal(
                "`references` is a list of Turn references".into(),
            ));
        }
    };
    let mut distinct: Vec<&String> = Vec::new();
    for reference in said.iter().filter(|r| !r.is_empty()) {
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
    for reference in &said {
        if reference.is_empty() || references.contains(reference) {
            continue;
        }
        if !crate::session_work::is_kind(rec, reference, "contribution")? {
            return Ok(plain_refusal(format!(
                "{} is not a Turn this record holds, so it cannot be referenced as a post the \
                 work answers to",
                repr(reference)?
            )));
        }
        if !usable(rec, reference)? {
            return fwd("a deleted post Python refuses in its own words");
        }
        references.push(reference.clone());
    }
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
    // How far the child reaches: bounded by default.
    let reach = stripped(args, "reach")?;
    match reach.as_str() {
        "" | "work" => {}
        "conversation" => return fwd("a child given its Conversation's reach"),
        other => {
            return Ok(plain_refusal(format!(
                "reach is 'work' or 'conversation', not {}",
                repr(other)?
            )));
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
        },
    )? {
        Ok(required) => required,
        Err(why) => return Ok(plain_refusal(why)),
    };
    // A revision of work that failed substantively is reassessed (`_reassessment`), from evidence
    // Python reads: anything that continues, revises or overrides other work is its to answer.
    if let Some(rel) = required.requirements.as_ref().and_then(|r| r.get("relation")) {
        let value = rel.get("value").and_then(Py::as_str).unwrap_or("");
        let source = rel.get("source").and_then(Py::as_str).unwrap_or("");
        let overridden = rel
            .get("detected")
            .and_then(|d| d.get("overridden"))
            .is_some_and(Py::truthy);
        let continues = crate::requirements::INHERITING.contains(&value)
            && matches!(source, "stated" | "inherited");
        let unapproved =
            value == "implements" && !rel.get("approval").is_some_and(Py::truthy);
        if ((continues || unapproved) && !required.prior.is_empty()) || (overridden && value == "new")
        {
            return fwd("work that continues other work, which Python reassesses from its evidence");
        }
    }
    if crate::work_routing::is_review(rec, persona.as_deref(), None)? {
        return fwd("review work, whose readiness Python reads");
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
            repository: None,
            requirements: required.requirements.as_ref(),
        },
    )?;
    let tier = routed
        .as_ref()
        .and_then(|r| r.get("required_tier"))
        .is_some_and(Py::truthy);
    let mut warnings = required.warnings.clone();
    if !inferred.is_empty() {
        warnings.push(format!(
            "requires {} was inferred from the brief's wording (it mentions a UI build, \
             Playwright, browser tests or the render check); state `requires` -- [] for none -- \
             if the work does not need them",
            listed(&inferred)?
        ));
    }
    // A declared default is a constraint too, judged against what MARS reports: Python's.
    let declared = crate::mars::admission::runtime_default(rec, &target)
        .map_err(crate::artifacts::Stop::Write)?;
    if declared.is_some_and(|d| d.runtime.is_some()) {
        return fwd("a Participant with a declared runtime default, which the catalogue judges");
    }
    // Nothing says how hard this is, so its run gets the soft default tier, and is told so.
    if !tier {
        warnings.push(
            "no difficulty was stated and none could be inherited from the work this continues, \
             so the default tier \"coding\" applies. State `solution` (is the answer known? a \
             small change whose answer is not known is open) and `reasoning` (how much thinking \
             it needs, not its size) if the work needs more"
                .into(),
        );
    }
    // Where it is said: the Conversation this run was dispatched into.
    let Some(conversation) = w.here.clone().filter(|h| !h.is_empty()) else {
        return fwd("a grant naming no Conversation");
    };
    let asked_conversation = stripped(args, "conversation")?;
    if !asked_conversation.is_empty() && asked_conversation != conversation {
        return fwd("a delegation into another Conversation");
    }
    let because = match args.get("because") {
        None => Py::None,
        Some(v) if !v.truthy() => Py::None,
        Some(v @ Py::Str(_)) => v.clone(),
        Some(_) => return fwd("a because that isn't text"),
    };
    let expects = match args.get("expects") {
        None => "result".to_owned(),
        Some(v) if !v.truthy() => "result".to_owned(),
        Some(Py::Str(kind)) => kind.clone(),
        Some(_) => return fwd("an expectation kind that isn't text"),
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
    let parts = vec![pyjson::dict([
        ("type", Py::str("text")),
        ("text", Py::str(&work)),
    ])];
    let turn = say(
        rec,
        world,
        &conversation,
        &w.actor,
        parts,
        None,
        &w.wrote,
        vec![Py::str(&target)],
    )?;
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
    if let Some(routed) = &routed {
        detail.set("routing", routed.clone());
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
    delegated.set("artifacts", Py::List(Vec::new()));
    delegated.set(
        "reach",
        Py::str(if reach.is_empty() { "work" } else { &reach }),
    );
    delegated.set("restricted", Py::Bool(false));
    delegated.set("constraints", Py::None);
    if let Some(routed) = &routed {
        delegated.set("routing", routed.clone());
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
    let mut body = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("turn", Py::str(&turn)),
        ("expectation", Py::str(&child)),
        ("delegation", Py::str(&delegation)),
        ("conversation", Py::str(&conversation)),
        ("parent_expectation", Py::str(&parent)),
    ]);
    for (key, value) in provenance {
        body.set(key, value);
    }
    if !warnings.is_empty() {
        body.set("warnings", strs(&warnings));
    }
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
