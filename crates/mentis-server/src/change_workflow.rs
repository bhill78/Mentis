//! The agent workflow change write (`change_workflow`) on the M2 writer.
//!
//! Changes the Workflow governing an active request: checks caller authority and request lineage,
//! verifies standing Workflow target and scope (projects), validates evidence, and records
//! an `expectation-assigned` act carrying the new `governed` and `workflow_change` detail
//! (with an authority snapshot) in one keyed M2 transaction.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::{Txn, WriteError, Writer};
use mentis_record::{Flow, Param};

use crate::artifacts::{Act, Grant, R, Rec, Stop, fwd, json_col, repr, text_col};
use crate::leases::{Answer, is_py_space, plain_refusal, structured};
use crate::session_work::session_carries;
use crate::turns::{World, act_at, admitted, who};

/// Statements run by `change_workflow` on the M2 writer.
const WORKFLOWS_BY_NAME: &str =
    "SELECT id, body FROM entry INDEXED BY idx_entry_definition WHERE def_name = 'workflow'";
const WORKFLOW_SUPERSEDES: &str =
    "SELECT link_from FROM entry INDEXED BY idx_entry_link_to WHERE link_to = ?1 \
     AND link_relation = 'supersedes' ORDER BY seq DESC LIMIT 1";

pub const STATEMENTS: [&str; 2] = [WORKFLOWS_BY_NAME, WORKFLOW_SUPERSEDES];

/// `_is_workflow(cv, entry)`: whether an entry's kind form declares an `activities` input.
pub(crate) fn is_workflow(rec: &mut Rec<'_, '_>, entry_id: &str) -> R<bool> {
    let Some(e) = rec.entry(entry_id)? else {
        return Ok(false);
    };
    let Some(kind) = e.def_name.as_deref().filter(|k| !k.is_empty()) else {
        return Ok(false);
    };
    let Some((_, body)) = crate::turns::definition(rec, kind)? else {
        return Ok(false);
    };
    match body.get("form") {
        Some(Py::Dict(items)) => Ok(items.iter().any(|(_, v)| {
            v.is_dict() && v.get("input").and_then(Py::as_str) == Some("activities")
        })),
        _ => Ok(false),
    }
}

/// Follow the supersession line forward to find the current version of an entry.
pub(crate) fn current_entry(rec: &mut Rec<'_, '_>, start: &str) -> R<String> {
    let mut cur = start.to_owned();
    let mut seen = Vec::new();
    while !seen.contains(&cur) {
        seen.push(cur.clone());
        let mut next = None;
        rec.tx
            .query(WORKFLOW_SUPERSEDES, &[Param::Text(&cur)], &mut |row| {
                if let Some(id) = text_col(row, 0)? {
                    next = Some(id);
                }
                Ok(Flow::Stop)
            })?;
        if let Some(n) = next {
            cur = n;
        } else {
            break;
        }
    }
    Ok(cur)
}

/// Standing Workflows named `name`, in append order.
fn standing_workflows_named(rec: &mut Rec<'_, '_>, name: &str) -> R<Vec<String>> {
    let mut candidates = Vec::new();
    rec.tx
        .query(WORKFLOWS_BY_NAME, &[], &mut |row| {
            if let (Some(id), Some(body)) = (text_col(row, 0)?, json_col(row, 1)?)
                && let Py::Dict(items) = body
                    && items.iter().any(|(k, v)| k == "name" && v.as_str() == Some(name)) {
                        candidates.push(id);
                    }
            Ok(Flow::Continue)
        })?;
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let standings = crate::artifacts::standings(rec, &candidates)?;
    Ok(candidates
        .into_iter()
        .filter(|id| standings.get(id).is_some_and(|s| s.0))
        .collect())
}

/// The standing Workflow `ref` means: an id followed forward along its supersession line,
/// or an exact standing name. Refused otherwise.
fn standing_workflow(rec: &mut Rec<'_, '_>, asked: &str) -> R<Result<String, String>> {
    let trimmed = asked.trim_matches(is_py_space);
    if trimmed.is_empty() {
        return Ok(Err("name the Workflow to change to".into()));
    }
    if trimmed.starts_with("ent-") {
        let Some(_entry) = rec.entry(trimmed)? else {
            return Ok(Err(format!(
                "{} is not something this record holds",
                repr(trimmed)?
            )));
        };
        if !is_workflow(rec, trimmed)? {
            return Ok(Err(format!("{} is not a Workflow", repr(trimmed)?)));
        }
        let line = crate::versions::line_of(rec, trimmed)?;
        if line.as_ref().is_some_and(|l| l.deletion.is_some()) {
            return Ok(Err(format!(
                "{} does not stand (deleted); nothing that does not stand governs work",
                repr(trimmed)?
            )));
        }
        let cur = line
            .and_then(|l| l.versions.into_iter().last().map(|e| e.id))
            .unwrap_or_else(|| trimmed.to_owned());
        let standings = crate::artifacts::standings(rec, std::slice::from_ref(&cur))?;
        let (stands, _) = standings.get(&cur).copied().unwrap_or((false, false));
        if !stands {
            return Ok(Err(format!(
                "{} does not stand (not established); nothing that does not stand governs work",
                repr(trimmed)?
            )));
        }
        return Ok(Ok(cur));
    }

    let found = standing_workflows_named(rec, trimmed)?;
    if found.len() != 1 {
        let msg = if found.is_empty() {
            format!("0 standing Workflows are named {}", repr(trimmed)?)
        } else {
            format!(
                "{} standing Workflows are named {} ({}); name one by id",
                found.len(),
                repr(trimmed)?,
                found.join(", ")
            )
        };
        return Ok(Err(msg));
    }
    Ok(Ok(found[0].clone()))
}

/// `cv.governed_named(expectation)`: the newest assignment saying `governed`, else the
/// request's own detail.
pub(crate) fn governed_named(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Vec<String>> {
    let mut acts = rec.children(&exp.id)?;
    acts.sort_by(|x, y| y.at.total_cmp(&x.at));
    let says = |a: &Act| {
        matches!(&a.detail, Py::Dict(items) if items.iter().any(|(k, _)| k == "governed"))
    };
    if let Some(a) = acts.iter().find(|a| a.is("expectation-assigned") && says(a)) {
        return listed_strings(a.detail.get("governed"));
    }
    match &exp.detail {
        Py::Dict(items) if items.iter().any(|(k, _)| k == "governed") => {
            listed_strings(exp.detail.get("governed"))
        }
        _ => Ok(Vec::new()),
    }
}

fn listed_strings(py: Option<&Py>) -> R<Vec<String>> {
    let mut out = Vec::new();
    if let Some(Py::List(items)) = py {
        for x in items {
            if let Some(s) = x.as_str() {
                out.push(s.to_owned());
            }
        }
    }
    Ok(out)
}

/// The Workflow-kind references among `refs`, in order.
pub(crate) fn workflows_of(rec: &mut Rec<'_, '_>, refs: &[String]) -> R<Vec<String>> {
    let mut out = Vec::new();
    for r in refs {
        if is_workflow(rec, r)? && !out.contains(r) {
            out.push(r.clone());
        }
    }
    Ok(out)
}

/// A request's declared repository path/directory.
fn declared_repository(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Option<String>> {
    let Some(exp) = rec.act(Some(expectation))? else {
        return Ok(None);
    };
    if exp.act != "expectation-recorded" {
        return Ok(None);
    }
    let mut picked = rec
        .children(expectation)?
        .into_iter()
        .filter(|a| {
            a.is("expectation-assigned")
                && a.detail_get("picked_up_under")
                    .ok()
                    .flatten()
                    .is_some_and(Py::truthy)
        })
        .collect::<Vec<_>>();
    picked.sort_by(|x, y| x.at.total_cmp(&y.at));

    let repo_py = if let Some(p) = picked.last() {
        p.detail_get("repository")?
    } else {
        exp.detail_get("repository")?
    };

    let Some(py) = repo_py else {
        return Ok(None);
    };
    match py {
        Py::Str(s) => Ok(Some(s.clone())),
        Py::Dict(items) => {
            for (k, v) in items {
                if (k == "path" || k == "base") && v.as_str().is_some() {
                    return Ok(v.as_str().map(ToOwned::to_owned));
                }
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

/// Whether a Workflow's `projects` admit the request's repository.
fn repository_admitted(projects: Option<&Py>, repository: &str) -> bool {
    let mut names = Vec::new();
    if let Some(Py::List(items)) = projects {
        for item in items {
            if let Py::Str(s) = item {
                let trimmed = s.trim_matches(is_py_space).to_lowercase();
                if !trimmed.is_empty() {
                    names.push(trimmed);
                }
            }
        }
    }
    if names.is_empty() || repository.is_empty() {
        return true;
    }
    let repo_clean = repository
        .trim_matches(is_py_space)
        .trim_end_matches(['\\', '/'])
        .to_lowercase();
    let base = repo_clean
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&repo_clean);
    names.contains(&repo_clean) || names.contains(&base.to_owned())
}

/// The `change_workflow` operation.
pub(crate) fn change_workflow(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    if !admitted(rec, grant, "change_workflow")? {
        return fwd("change_workflow not admitted by the authority in force");
    }
    let w = who(grant)?;
    let session = grant.scope == crate::session_grant::SESSION_SCOPE;

    // Hand-started session coordinates only under a recorded request
    if session {
        let carried = match crate::session_work::carried(rec, args, "change_workflow", &w.actor)? {
            Ok(c) => c,
            Err(refusal) => return Ok(refusal),
        };
        if carried.is_none() {
            return Ok(structured(
                "change_workflow",
                "coordination",
                "change_workflow coordinates work, and a hand-started session coordinates only under a request it recorded; this call names none in `under`".into(),
                vec![
                    "record_request(conversation, text, authorized_by) for the work you were asked to do, then call change_workflow(..., under=<its expectation>)".into(),
                    "contribute(kind=\"proposed-work\", text) to propose the work to the owner instead".into(),
                ],
                Some("the owner, by asking for the work (a recorded request carries `coordinate` for this session)".into()),
            ));
        }
    }

    let target_arg = match args.get("expectation") {
        None | Some(Py::None) => "",
        Some(Py::Str(s)) => s.trim_matches(is_py_space),
        _ => return fwd("an expectation Python diagnoses"),
    };
    let target = if !target_arg.is_empty() {
        target_arg.to_owned()
    } else if let Some(p) = &w.parent {
        p.clone()
    } else {
        return Ok(structured(
            "change_workflow",
            "lineage",
            "this execution carries no request, so there is no Workflow of its own to change".into(),
            vec!["name the request this session recorded in `expectation`".into()],
            None,
        ));
    };

    if session {
        if !session_carries(rec, &target, &w.actor)? {
            return Ok(structured(
                "change_workflow",
                "ownership",
                "a hand-started session changes the Workflow only of a request a session recorded or took up".into(),
                vec![
                    "change_workflow(expectation=<a request you recorded>, workflow, because, under=<it>)".into(),
                    "contribute(kind=\"proposed-work\", text) to propose the change to the owner".into(),
                ],
                Some("the request's carrier, or the owner".into()),
            ));
        }
    } else {
        if Some(target.as_str()) != w.parent.as_deref() {
            return Ok(plain_refusal(
                "a run changes the Workflow only of the request it was dispatched to carry".into(),
            ));
        }
        let Some(target_act) = rec.act(Some(&target))? else {
            return Ok(plain_refusal(format!(
                "{} is not a request in this record",
                repr(&target)?
            )));
        };
        let (carrier, _) = crate::session_work::assigned_carrier(rec, &target_act)?;
        if carrier.as_deref() != Some(&w.actor) {
            return Ok(plain_refusal(
                "only the request's current carrier changes its Workflow".into(),
            ));
        }
        let coordinates = match grant.expectation.as_deref().filter(|e| !e.is_empty()) {
            Some(exp) if matches!(grant.scope.as_str(), "organising" | "worker") => {
                let now = crate::turns::authority_in_force(rec, exp)?;
                now.iter().any(|op| op == "coordinate")
            }
            _ => grant
                .operations
                .as_ref()
                .is_some_and(|ops| ops.iter().any(|op| op == "coordinate")),
        };
        if !coordinates {
            return Ok(structured(
                "change_workflow",
                "coordination",
                "changing a request's Workflow is organising the work, and this run's grant records no organising authority (coordinate)".into(),
                vec!["request_decision: ask the owner to change it".into()],
                Some("the owner, by granting `coordinate` on the request".into()),
            ));
        }
    }

    // Shared `workflow_change.check` + `workflow_change.record` (role = carrier)
    let because_arg = match args.get("because") {
        None | Some(Py::None) => "",
        Some(Py::Str(s)) => s.as_str(),
        _ => return fwd("a because argument Python diagnoses"),
    };
    let raw_evidence = match args.get("evidence") {
        Some(Py::List(items)) => items.clone(),
        _ => Vec::new(),
    };
    let wf_arg = match args.get("workflow") {
        None | Some(Py::None) => "",
        Some(Py::Str(s)) => s.as_str(),
        _ => return fwd("a workflow argument Python diagnoses"),
    };
    let checked = match check_change(
        rec,
        &target,
        wf_arg,
        because_arg,
        &raw_evidence,
        Role::Carrier,
    )? {
        Ok(checked) => checked,
        Err(why) => return Ok(plain_refusal(why)),
    };
    let act_id = record_change(
        rec,
        &checked,
        &w.actor,
        Some((&grant.execution, &grant.runtime)),
        world.now,
        &mut *world.new_id,
    )?;

    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("act", Py::str(&act_id)),
            ("expectation", Py::str(&checked.expectation)),
            (
                "from",
                Py::List(checked.from.into_iter().map(Py::str).collect()),
            ),
            (
                "to",
                Py::List(vec![Py::str(&checked.to)]),
            ),
            (
                "note",
                Py::str("recorded. The request's next run is composed with the new Workflow; the earlier one and this change stay in its history. Nothing about what this work may do has changed."),
            ),
        ]),
    })
}

/// Who made the Workflow change (`workflow_change.OWNER` / `workflow_change.CARRIER`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Owner,
    Carrier,
}

impl Role {
    const fn as_str(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Carrier => "carrier",
        }
    }
}

/// A validated Workflow change ready to record (`workflow_change.check`).
struct CheckedChange {
    expectation: String,
    conversation: Option<String>,
    turn: Option<String>,
    from: Vec<String>,
    to: String,
    governed: Vec<String>,
    because: String,
    evidence: Vec<String>,
    role: Role,
}

/// `workflow_change.check(cv, expectation, workflow, because=, evidence=, role=)`: shared by both
/// the agent op (`change_workflow`, `Role::Carrier`) and the owner door
/// (`POST /fluid/api/work/<id>/workflow`, `Role::Owner`). Writes nothing.
fn check_change(
    rec: &mut Rec<'_, '_>,
    target: &str,
    workflow: &str,
    because: &str,
    raw_evidence: &[Py],
    role: Role,
) -> R<Result<CheckedChange, String>> {
    // Check target request
    let Some(exp_act) = rec.act(Some(target))? else {
        return Ok(Err(format!(
            "{} is not a request in this record",
            repr(target)?
        )));
    };
    if exp_act.act != "expectation-recorded" {
        return Ok(Err(format!(
            "{} is not a request in this record",
            repr(target)?
        )));
    }

    // Trunk check: not a decision or input, and not a delegated child without delegated work of its own
    if matches!(exp_act.detail_get("expects")?, Some(Py::Str(e)) if e == "decision" || e == "input")
    {
        return Ok(Err(format!(
            "{} is not a piece of work in its own right (a decision, an input, or a delegated step); its Workflow is the work it was asked under",
            repr(target)?
        )));
    }
    if let Some(parent) = &exp_act.caused_by {
        let parent_delegated = rec
            .children(parent)?
            .into_iter()
            .filter(|a| a.is("work-delegated"))
            .filter_map(|a| {
                a.about_first()
                    .ok()
                    .flatten()
                    .and_then(Py::as_str)
                    .map(ToOwned::to_owned)
            })
            .collect::<Vec<_>>();
        if parent_delegated.iter().any(|id| id == target) {
            let my_delegated = rec
                .children(target)?
                .into_iter()
                .any(|a| a.is("work-delegated") && a.about_first().ok().flatten().is_some());
            if !my_delegated {
                return Ok(Err(format!(
                    "{} is not a piece of work in its own right (a decision, an input, or a delegated step); its Workflow is the work it was asked under",
                    repr(target)?
                )));
            }
        }
    }

    // Check already met (`expectation_state(target)["satisfied_by"]`)
    let own_acts = crate::outcomes::own_acts(rec, target)?;
    if own_acts.iter().any(|a| a.is("expectation-met")) {
        return Ok(Err(format!(
            "{} is already met; a Workflow change is for work that is still under way",
            repr(target)?
        )));
    }

    // Reason
    let because_trimmed = because.trim_matches(is_py_space);
    if because_trimmed.is_empty() {
        return Ok(Err("say why the Workflow changes (`because`)".into()));
    }
    if because_trimmed.chars().count() > 2000 {
        return Ok(Err(
            "the reason is longer than 2000 characters; put the detail in the evidence it cites"
                .into(),
        ));
    }

    // Evidence
    let mut refs: Vec<String> = Vec::new();
    for x in raw_evidence {
        let s = match x {
            Py::Str(s) => s.trim_matches(is_py_space).to_owned(),
            _ => continue,
        };
        if !s.is_empty() && !refs.contains(&s) {
            refs.push(s);
        }
    }
    if refs.is_empty() {
        return Ok(Err(
            "a Workflow change needs evidence: the reference of at least one finding, result, decision or post it rests on".into(),
        ));
    }
    if refs.len() > 20 {
        return Ok(Err("at most 20 evidence references".into()));
    }
    for r in &refs {
        let held = if r.starts_with("ent-") {
            rec.entry(r)?.is_some()
        } else if r.starts_with("opr-") {
            rec.act(Some(r))?.is_some()
        } else {
            false
        };
        if !held {
            return Ok(Err(format!(
                "{} is not something this record holds (evidence is an ent- or opr- reference)",
                repr(r)?
            )));
        }
    }

    // Standing Workflow
    let target_wf = match standing_workflow(rec, workflow)? {
        Ok(wf) => wf,
        Err(why) => return Ok(Err(why)),
    };

    // Before and already governed
    let named = governed_named(rec, &exp_act)?;
    let before = workflows_of(rec, &named)?;
    if before == [target_wf.clone()] {
        return Ok(Err(format!(
            "{} is already governed by {target_wf}",
            repr(target)?
        )));
    }

    // Carrier-only checks (owner decides scope and their word is its own evidence)
    if role == Role::Carrier {
        let target_entry = rec.entry(&target_wf)?.unwrap();
        let target_projects = target_entry.body.get("projects");
        let declared_repo = declared_repository(rec, target)?;
        if let Some(repo) = &declared_repo
            && !repository_admitted(target_projects, repo)
        {
            let projects_repr = match target_projects {
                Some(Py::List(items)) => {
                    let reprs = items
                        .iter()
                        .map(|it| it.as_str().map(repr).unwrap_or(Ok("None".into())))
                        .collect::<R<Vec<_>>>()?;
                    format!("[{}]", reprs.join(", "))
                }
                _ => "None".to_owned(),
            };
            return Ok(Err(format!(
                "{target_wf} is written for {projects_repr}, and this request declared {}. Changing to it would take the work outside the scope it was asked in; ask the owner (request_decision)",
                repr(repo)?
            )));
        }

        let turn_id = exp_act.turn.as_deref().unwrap_or("");
        let beyond = refs.iter().any(|r| r != target && r != turn_id);
        if !beyond {
            return Ok(Err(
                "a carrier's Workflow change cites evidence beyond the request itself: the finding, result or decision that shows the work is now something else".into(),
            ));
        }
    }

    // New governed list: non-workflow material stays, new workflow added
    let mut new_governed: Vec<String> = named
        .into_iter()
        .filter(|g| !before.contains(g))
        .collect();
    new_governed.push(target_wf.clone());

    Ok(Ok(CheckedChange {
        expectation: target.to_owned(),
        conversation: exp_act.conversation,
        turn: exp_act.turn,
        from: before,
        to: target_wf,
        governed: new_governed,
        because: because_trimmed.to_owned(),
        evidence: refs,
        role,
    }))
}

/// `workflow_change.record(cv, change, by=, execution=, runtime=)`: writes the one
/// `expectation-assigned` act carrying `governed` and `workflow_change` (with its authority
/// snapshot).
fn record_change(
    rec: &mut Rec<'_, '_>,
    change: &CheckedChange,
    by: &str,
    run: Option<(&Option<String>, &Option<String>)>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<String> {
    // Check writability before reading consent/authority off the request so a Trashed or
    // permanently erased Conversation refuses 409 ConversationNotWritable directly.
    let targets: Vec<&str> = [change.conversation.as_deref(), change.turn.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    if !targets.is_empty() {
        rec.tx.ensure_writable(&targets)?;
    }
    let snapshot = crate::mars::workflow::authority_snapshot(rec, &change.expectation)?;
    let change_detail = pyjson::dict([
        ("authority", snapshot),
        (
            "evidence",
            Py::List(change.evidence.iter().cloned().map(Py::str).collect()),
        ),
        (
            "from",
            Py::List(change.from.iter().cloned().map(Py::str).collect()),
        ),
        (
            "grants",
            Py::str("nothing: authority, consent, Task Gravity and reach are unchanged"),
        ),
        ("role", Py::str(change.role.as_str())),
        ("to", Py::List(vec![Py::str(&change.to)])),
    ]);
    let act_detail = pyjson::dict([
        (
            "governed",
            Py::List(change.governed.iter().cloned().map(Py::str).collect()),
        ),
        ("workflow_change", change_detail),
    ]);
    act_at(
        rec,
        now,
        new_id,
        by,
        "expectation-assigned",
        change.conversation.as_deref(),
        change.turn.as_deref(),
        run,
        Py::str(&change.because),
        Some(&change.expectation),
        vec![],
        act_detail,
    )
}

// -- `POST /fluid/api/work/<id>/workflow` (owner door) -------------------------------------------

/// How `POST /fluid/api/work/<id>/workflow` ended.
#[derive(Clone, Debug)]
pub enum OwnerDecision {
    /// 200 JSON body without `cursor` (added by the front after commit).
    Done(Py),
    /// 400 / 422 refusal (nothing written).
    Refused { status: u16, body: Py },
    /// Handed to the compatibility upstream (never happens for valid owner shapes).
    Forward(&'static str),
}

fn bad_request(error: &str) -> OwnerDecision {
    OwnerDecision::Refused {
        status: 400,
        body: dict([("error", Py::str(error)), ("kind", Py::str("BadRequest"))]),
    }
}

fn owner_refused(mut body: Py) -> OwnerDecision {
    body.set("refused", Py::Bool(true));
    OwnerDecision::Refused { status: 422, body }
}

/// `mentis/fluid/commands.py::change_workflow`: returns `(decision, should_commit)`.
fn owner_change_decide(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    body: &Py,
    world: &mut crate::agent_post::World<'_>,
) -> R<(OwnerDecision, bool)> {
    if !body.is_dict() {
        return Ok((bad_request("the body is a JSON object"), false));
    }
    // `_as_owner(st)`: acts only as the Brain's owner; body.author is ignored.
    let Some(by) = crate::turns::owner(rec)? else {
        return Ok((
            owner_refused(dict([(
                "error",
                Py::str(
                    "this record names no owner, and these routes act only as the owner, so nothing was written",
                ),
            )])),
            false,
        ));
    };
    let evidence_items = match body.get("evidence") {
        Some(Py::List(items)) if items.iter().all(|x| matches!(x, Py::Str(_))) => items.clone(),
        _ => {
            return Ok((
                bad_request("evidence is a list of ent-/opr- references"),
                false,
            ));
        }
    };
    let (Some(workflow), Some(because)) = (
        body.get("workflow").and_then(Py::as_str),
        body.get("because").and_then(Py::as_str),
    ) else {
        return Ok((bad_request("workflow and because are strings"), false));
    };

    let request = dict([
        ("route", Py::str("fluid-workflow-change")),
        ("expectation", Py::str(expectation)),
        ("workflow", Py::str(workflow)),
        ("because", Py::str(because)),
        ("evidence", Py::List(evidence_items.clone())),
    ]);
    let op_val = body.get("op");
    match crate::anchors::prior_outcome_py(rec, &by, op_val, &request)? {
        Some(Ok(replayed)) => return Ok((OwnerDecision::Done(replayed), false)),
        Some(Err(refusal)) => return Ok((owner_refused(refusal), false)),
        None => {}
    }

    let checked = match check_change(
        rec,
        expectation,
        workflow,
        because,
        &evidence_items,
        Role::Owner,
    )? {
        Ok(checked) => checked,
        Err(why) => return Ok((owner_refused(dict([("error", Py::str(why))])), false)),
    };
    let act_id = record_change(rec, &checked, &by, None, world.now, &mut *world.new_id)?;
    let out = dict([
        ("ok", Py::Bool(true)),
        ("act", Py::str(&act_id)),
        ("expectation", Py::str(expectation)),
        (
            "from",
            Py::List(checked.from.into_iter().map(Py::str).collect()),
        ),
        ("to", Py::List(vec![Py::str(&checked.to)])),
    ]);
    if let Some(op) = op_val.and_then(Py::as_str).filter(|s| !s.is_empty()) {
        crate::anchors::record_keyed_outcome(rec, world, &by, op, &request, &out, None)?;
    }
    Ok((OwnerDecision::Done(out), true))
}

/// Run `POST /fluid/api/work/<id>/workflow` in one M2 writer transaction; refusals and replays
/// roll back cleanly and write nothing.
pub fn run_owner_change_workflow(
    writer: &Writer,
    expectation: &str,
    body: Py,
    root: PathBuf,
    now: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
) -> Result<OwnerDecision, WriteError> {
    let expectation = expectation.to_owned();
    let rolled_back: Arc<Mutex<Option<OwnerDecision>>> = Arc::default();
    let said = rolled_back.clone();
    let ran = writer.run(move |tx: &mut Txn<'_>| {
        let mut world = crate::agent_post::World {
            root: &root,
            now,
            new_id: &mut *new_id,
            offers: None,
        };
        let mut rec = Rec::new(tx, world.root);
        let outcome = match owner_change_decide(&mut rec, &expectation, &body, &mut world) {
            Ok(outcome) => outcome,
            Err(Stop::Forward(why)) => (OwnerDecision::Forward(why), false),
            Err(Stop::Write(error)) => return Err(error),
        };
        match outcome {
            (decision, true) => Ok(decision),
            (decision, false) => {
                *said
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(decision);
                Err(WriteError::Refused {
                    detail: "owner workflow change: nothing to write".into(),
                })
            }
        }
    });
    match rolled_back
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        Some(decision) => Ok(decision),
        None => ran,
    }
}
