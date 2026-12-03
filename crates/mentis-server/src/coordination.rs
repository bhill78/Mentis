//! Standing coordination responsibility for a Work, and its explicit transfer.
//!
//! A Work (a trunk request, `expectation-recorded`) has at most one COORDINATING Participant: the
//! one who keeps it -- and the work delegated under it -- moving, integrates what comes back and
//! routes what needs a decision. It is recorded, never inferred: the newest `coordination-assigned`
//! act caused by the Work names it, and that holds until a later one names somebody else. Nothing
//! expires it, no heartbeat or timer transfers it, and asking about it changes nothing.
//!
//! WHO MAY RECORD A TRANSFER, and nobody else (each refusal says who may):
//! - the owner, at any time (`POST /api/work/<request>/coordinator`);
//! - the current coordinator, handing it on (`transfer_coordination`);
//! - while nobody coordinates the Work, its current carrier, from a run carrying that Work.
//!
//! An agent's transfer needs organising authority (`coordinate`) twice: on the request its run
//! carries, and on the Work it names, as that Work's authority is in force. `coordinate` held on one
//! request reaches no other.
//!
//! The act grants nothing: authority, consent, Task Gravity and reach stay as the record says. It
//! is shown on the Work in `work_overview` (`coordinator`).

use mentis_record::pyjson::{self, Py};

use crate::artifacts::{Act, Grant, R, Rec, fwd, repr};
use crate::leases::{Answer, is_py_space, plain_refusal, structured};
use crate::turns::{World, act_at, admitted, who};

/// The act that records who coordinates a Work.
pub const ASSIGNED: &str = "coordination-assigned";
const MET: &str = "expectation-met";
const BECAUSE_MOST: usize = 2000;

/// Who coordinates a Work now, as the record says.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Coordinator {
    pub(crate) participant: String,
    pub(crate) act: String,
    pub(crate) since: f64,
    pub(crate) by: Option<String>,
}

impl Coordinator {
    pub(crate) fn py(&self) -> Py {
        pyjson::dict([
            ("participant", Py::str(&self.participant)),
            ("since", Py::Float(self.since)),
            ("act", Py::str(&self.act)),
            ("by", Py::opt_str(self.by.as_deref())),
        ])
    }
}

/// The newest `coordination-assigned` act caused by `expectation`, by record order.
pub(crate) fn current(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Option<Coordinator>> {
    let newest = rec
        .children(expectation)?
        .into_iter()
        .filter(|a| a.is(ASSIGNED))
        .max_by_key(|a| a.seq);
    let Some(newest) = newest else {
        return Ok(None);
    };
    let Some(participant) = newest
        .detail_get("coordinator")?
        .and_then(Py::as_str)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
    else {
        return fwd("a coordination act naming no coordinator");
    };
    Ok(Some(Coordinator {
        participant,
        act: newest.id,
        since: newest.at,
        by: newest.actor,
    }))
}

/// Who is recording the transfer, and what they hold.
pub(crate) enum By<'a> {
    Owner(&'a str),
    Run {
        actor: &'a str,
        /// The run holds `coordinate` on the request it carries.
        coordinates: bool,
        /// The request the run carries.
        carries: Option<&'a str>,
        execution: &'a Option<String>,
        runtime: &'a Option<String>,
    },
}

/// What was checked before the act is written.
pub(crate) struct Checked {
    exp: Act,
    from: Option<Coordinator>,
    role: &'static str,
}

/// Why it may not be recorded, said to whoever asked, with who may.
pub(crate) struct Refused {
    pub(crate) kind: &'static str,
    pub(crate) why: String,
    pub(crate) who_may: &'static str,
}

fn refused(kind: &'static str, why: String, who_may: &'static str) -> Result<Checked, Refused> {
    Err(Refused { kind, why, who_may })
}

const WHO_MAY: &str = "the owner; the Work's current coordinator, from a run holding \
     `coordinate`, where the Work's authority holds it; while nobody coordinates it, its carrier, \
     from a run carrying it with `coordinate`";

/// Every check a transfer of `expectation` to `to` must pass, read at the writer's position.
pub(crate) fn check(rec: &mut Rec<'_, '_>, by: &By<'_>, expectation: &str, to: &str) -> R<Result<Checked, Refused>> {
    let Some(exp) = rec.expectation(Some(expectation))? else {
        return Ok(refused(
            "missing",
            format!("{} is not a request in this record", repr(expectation)?),
            WHO_MAY,
        ));
    };
    if matches!(exp.detail_get("expects")?, Some(Py::Str(e)) if e == "decision" || e == "input") {
        return Ok(refused(
            "lineage",
            format!(
                "{} is a question, not a piece of work; coordination belongs to the Work it was asked under",
                repr(expectation)?
            ),
            WHO_MAY,
        ));
    }
    // Work delegated under another is coordinated with it: its programme is the parent's.
    if let Some(parent) = exp.caused_by.as_deref()
        && rec.expectation(Some(parent))?.is_some()
    {
        return Ok(refused(
            "lineage",
            format!(
                "{} is work under {parent}; whoever coordinates {parent} coordinates it",
                repr(expectation)?
            ),
            WHO_MAY,
        ));
    }
    if rec.children(expectation)?.iter().any(|a| a.is(MET)) {
        return Ok(refused(
            "state",
            format!("{} is already met or withdrawn; nothing is left to coordinate", repr(expectation)?),
            WHO_MAY,
        ));
    }
    let Some(target) = rec.entry(to)? else {
        return Ok(refused(
            "missing",
            format!("{} is not something this record holds; name a Participant's ent- id", repr(to)?),
            WHO_MAY,
        ));
    };
    if target.def_name.as_deref() != Some("participant") {
        return Ok(refused(
            "target",
            format!("{} is not a Participant; coordination is held by a Participant", repr(to)?),
            WHO_MAY,
        ));
    }
    let standing = crate::artifacts::standings(rec, &[to.to_owned()])?;
    if standing.get(to).is_some_and(|(_, superseded)| *superseded) {
        return Ok(refused(
            "target",
            format!("{} was deleted or replaced; name the Participant that stands now", repr(to)?),
            WHO_MAY,
        ));
    }
    let from = current(rec, expectation)?;
    if from.as_ref().is_some_and(|c| c.participant == to) {
        return Ok(refused(
            "state",
            format!("{to} already coordinates {expectation}"),
            WHO_MAY,
        ));
    }
    let role = match by {
        By::Owner(_) => "owner",
        By::Run {
            actor,
            coordinates,
            carries,
            ..
        } => {
            const GRANTING: &str =
                "the owner, by granting `coordinate` on the request, or by recording the transfer";
            if !coordinates {
                return Ok(refused(
                    "coordination",
                    "handing on coordination is organising the work, and this run's grant records \
                     no organising authority (coordinate)"
                        .into(),
                    GRANTING,
                ));
            }
            // The Work named, which need not be the one the run carries, is judged on its own
            // authority: `coordinate` held elsewhere does not reach it.
            if !crate::turns::authority_in_force(rec, expectation)?
                .iter()
                .any(|op| op == "coordinate")
            {
                return Ok(refused(
                    "coordination",
                    format!(
                        "the authority in force on {expectation} holds no organising authority \
                         (coordinate); what this run holds on another request does not reach it"
                    ),
                    GRANTING,
                ));
            }
            match &from {
                Some(c) if c.participant == *actor => "coordinator",
                Some(c) => {
                    return Ok(refused(
                        "ownership",
                        format!(
                            "{} coordinates {expectation}; only the coordinator hands it on (or the owner)",
                            c.participant
                        ),
                        WHO_MAY,
                    ));
                }
                None => {
                    let (carrier, _) = crate::session_work::assigned_carrier(rec, &exp)?;
                    if carrier.as_deref() != Some(*actor) || *carries != Some(expectation) {
                        return Ok(refused(
                            "ownership",
                            format!(
                                "nobody coordinates {expectation} yet, and only its carrier, from a \
                                 run carrying it, or the owner may name its first coordinator"
                            ),
                            WHO_MAY,
                        ));
                    }
                    "carrier"
                }
            }
        }
    };
    Ok(Ok(Checked { exp, from, role }))
}

/// The reason, as given, or why it is not one.
pub(crate) fn because_of(given: &str) -> Result<String, String> {
    let because = given.trim_matches(is_py_space);
    if because.is_empty() {
        return Err("say why coordination changes hands (`because`)".into());
    }
    if because.chars().count() > BECAUSE_MOST {
        return Err(format!(
            "the reason is longer than {BECAUSE_MOST} characters; put the detail in the Work's Conversation"
        ));
    }
    Ok(because.to_owned())
}

/// Record the checked transfer: one act, caused by the Work, about the new coordinator.
pub(crate) fn record(
    rec: &mut Rec<'_, '_>,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
    by: &By<'_>,
    checked: Checked,
    to: &str,
    because: &str,
) -> R<String> {
    let (actor, run) = match by {
        By::Owner(owner) => (*owner, None),
        By::Run {
            actor,
            execution,
            runtime,
            ..
        } => (*actor, Some((*execution, *runtime))),
    };
    let detail = pyjson::dict([
        ("coordinator", Py::str(to)),
        (
            "from",
            Py::opt_str(checked.from.as_ref().map(|c| c.participant.as_str())),
        ),
        (
            "from_act",
            Py::opt_str(checked.from.as_ref().map(|c| c.act.as_str())),
        ),
        ("role", Py::str(checked.role)),
        (
            "grants",
            Py::str("nothing: authority, consent, Task Gravity and reach are unchanged"),
        ),
    ]);
    act_at(
        rec,
        now,
        new_id,
        actor,
        ASSIGNED,
        checked.exp.conversation.as_deref(),
        checked.exp.turn.as_deref(),
        run,
        Py::str(because),
        Some(&checked.exp.id),
        vec![Py::str(to)],
        detail,
    )
}

fn text<'a>(args: &'a Py, key: &str) -> R<&'a str> {
    match args.get(key) {
        None | Some(Py::None) => Ok(""),
        Some(Py::Str(s)) => Ok(s.trim_matches(is_py_space)),
        _ => fwd("an argument Python diagnoses"),
    }
}

/// The agent op `transfer_coordination(to, because, expectation?)`.
pub(crate) fn transfer_coordination(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    if !admitted(rec, grant, "transfer_coordination")? {
        return fwd("transfer_coordination not admitted by the authority in force");
    }
    let w = who(grant)?;
    if grant.scope == crate::session_grant::SESSION_SCOPE {
        return fwd("a hand-started session's transfer, which this does not answer");
    }
    let target = match text(args, "expectation")? {
        "" => match &w.parent {
            Some(parent) => parent.clone(),
            None => {
                return Ok(structured(
                    "transfer_coordination",
                    "lineage",
                    "this execution carries no request, so there is no Work of its own to hand on".into(),
                    vec!["name the Work in `expectation`".into()],
                    None,
                ));
            }
        },
        named => named.to_owned(),
    };
    let to = text(args, "to")?;
    if to.is_empty() {
        return Ok(plain_refusal(
            "name the Participant who coordinates the Work next (`to`, an ent- id)".into(),
        ));
    }
    let because = match because_of(text(args, "because")?) {
        Ok(because) => because,
        Err(why) => return Ok(plain_refusal(why)),
    };
    // ORGANISING AUTHORITY is the request this run carries, read in force, as `change_workflow`.
    let coordinates = match grant.expectation.as_deref().filter(|e| !e.is_empty()) {
        Some(exp) if matches!(grant.scope.as_str(), "organising" | "worker") => {
            crate::turns::authority_in_force(rec, exp)?
                .iter()
                .any(|op| op == "coordinate")
        }
        _ => grant
            .operations
            .as_ref()
            .is_some_and(|ops| ops.iter().any(|op| op == "coordinate")),
    };
    let by = By::Run {
        actor: &w.actor,
        coordinates,
        carries: w.parent.as_deref(),
        execution: &grant.execution,
        runtime: &grant.runtime,
    };
    let checked = match check(rec, &by, &target, to)? {
        Ok(checked) => checked,
        Err(no) => {
            return Ok(structured(
                "transfer_coordination",
                no.kind,
                no.why,
                vec!["request_decision: ask the owner to record the transfer".into()],
                Some(no.who_may.into()),
            ));
        }
    };
    let from = checked.from.as_ref().map(|c| c.participant.clone());
    let act_id = record(rec, world.now, &mut *world.new_id, &by, checked, to, &because)?;
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("act", Py::str(&act_id)),
            ("expectation", Py::str(&target)),
            ("from", Py::opt_str(from.as_deref())),
            ("coordinator", Py::str(to)),
            (
                "note",
                Py::str(
                    "recorded. The Work's coordinator is now the Participant named; work_overview \
                     shows it. Nothing about what anyone may do has changed.",
                ),
            ),
        ]),
    })
}

fn write_error(stop: crate::artifacts::Stop) -> mentis_record::write::WriteError {
    match stop {
        crate::artifacts::Stop::Write(error) => error,
        crate::artifacts::Stop::Forward(detail) => mentis_record::write::WriteError::Refused {
            detail: format!("the coordination record could not be read natively: {detail}"),
        },
    }
}

/// `POST /api/work/<request>/coordinator` (`{to, because}`), the owner's transfer, in one writer
/// transaction: `Ok(Ok(answer))` recorded, `Ok(Err((status, refusal)))` nothing written.
pub fn owner_transfer(
    writer: &mentis_record::write::Writer,
    root: &std::path::Path,
    expectation: String,
    body: &serde_json::Value,
    at: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
) -> Result<Result<serde_json::Value, (u16, serde_json::Value)>, String> {
    use serde_json::{Value, json};
    let said = |key: &str| body.get(key).and_then(Value::as_str).map(str::to_owned);
    let refusal = |status: u16, kind: &str, why: String, who_may: Option<&str>| {
        Ok(Err((status, json!({"error": why, "kind": kind, "who_may": who_may}))))
    };
    for key in body.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default() {
        if !matches!(key.as_str(), "to" | "because") {
            return refusal(400, "arguments", format!("a coordinator transfer says `to` and `because`; {key:?} is neither"), None);
        }
    }
    let Some(to) = said("to").map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()) else {
        return refusal(400, "arguments", "name the Participant who coordinates the Work next (`to`, an ent- id)".into(), None);
    };
    let because = match because_of(&said("because").unwrap_or_default()) {
        Ok(because) => because,
        Err(why) => return refusal(400, "arguments", why, None),
    };
    let root = root.to_path_buf();
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            let Some(owner) = crate::turns::owner(&mut rec)
                .map_err(write_error)?
                .filter(|o| !o.is_empty())
            else {
                return Ok(Err((409, json!({
                    "error": "this Brain has no owner yet, so nobody may record a coordinator",
                    "kind": "owner"
                }))));
            };
            let by = By::Owner(&owner);
            let checked = match check(&mut rec, &by, &expectation, &to).map_err(write_error)? {
                Ok(checked) => checked,
                Err(no) => {
                    let status = if no.kind == "missing" { 404 } else { 409 };
                    return Ok(Err((status, json!({"error": no.why, "kind": no.kind, "who_may": no.who_may}))));
                }
            };
            let from = checked.from.as_ref().map(|c| c.participant.clone());
            let act = record(&mut rec, at, &mut *new_id, &by, checked, &to, &because)
                .map_err(write_error)?;
            Ok(Ok(json!({
                "ok": true,
                "act": act,
                "expectation": expectation,
                "from": from,
                "coordinator": to,
                "note": "recorded. The Work's coordinator is now the Participant named; nothing about what anyone may do has changed."
            })))
        })
        .map_err(|error| format!("the coordinator was not recorded: {error}"))
}
