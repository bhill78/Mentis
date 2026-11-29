//! Record-derived admission for a native dispatch hand-off.
//!
//! A production caller names only the durable request.  Everything that can affect what runs or
//! where it runs is read here at one writer position, then the same projection is checked again in
//! the `execution-started` transaction.  This is deliberately before node/runtime selection.

use std::path::Path;

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{Txn, WriteError, Writer};
use sha2::{Digest, Sha256};

use crate::artifacts::{Act, Rec, Stop};
use crate::session_work::assigned_carrier;
use crate::turns::authority_for_start;

const ASSIGNED: &str = "expectation-assigned";
const REASSIGNED: &str = "work-reassigned";
const RETRIED: &str = "work-retried";
const RUNTIME_BOUND: &str = "runtime-bound";

#[derive(Clone, Debug, PartialEq)]
pub struct Authored {
    pub expectation: String,
    pub conversation: String,
    pub turn: String,
    pub participant: String,
    pub work: String,
    pub persona: Option<String>,
    pub runtime: Option<String>,
    pub runtime_source: Option<String>,
    pub runtime_binding: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub requires: Vec<String>,
    pub routing: Option<Py>,
    pub constraints: Option<Py>,
    pub repository: Option<Py>,
    pub authority: Py,
    /// Exact non-secret record projection installed on the proposed start and re-read at send 1.
    pub projection: Py,
}

pub fn read(
    writer: &Writer,
    root: impl AsRef<Path>,
    expectation: impl Into<String>,
) -> Result<Authored, String> {
    let root = root.as_ref().to_path_buf();
    let expectation = expectation.into();
    if expectation.is_empty() {
        return Err("a native dispatch hand-off needs its durable request".into());
    }
    writer
        .run(move |tx| read_in(tx, &root, &expectation))
        .map_err(|error| format!("native dispatch admission could not be read: {error}"))
}

pub(crate) fn verify(
    tx: &mut Txn<'_>,
    root: &Path,
    expectation: &str,
    expected: &Py,
) -> Result<(), WriteError> {
    let current = read_in(tx, root, expectation)?.projection;
    if &current != expected {
        return Err(refused(
            "the request's authored dispatch facts changed before the native start",
        ));
    }
    Ok(())
}

fn read_in(tx: &mut Txn<'_>, root: &Path, expectation: &str) -> Result<Authored, WriteError> {
    let mut rec = Rec::new(tx, root);
    let exp = rec
        .expectation(Some(expectation))
        .map_err(policy_read)?
        .ok_or_else(|| refused("the native hand-off does not name a request"))?;
    let conversation = required(exp.conversation.clone(), "request Conversation")?;
    let turn = required(exp.turn.clone(), "request Turn")?;
    let (participant, _) = assigned_carrier(&mut rec, &exp).map_err(policy_read)?;
    let participant = required(participant, "request's current carrier")?;
    let work = rec
        .presented_flow_text(&turn)
        .map_err(policy_read)?
        .filter(|work| !work.trim().is_empty())
        .ok_or_else(|| refused("the request's authored Turn is deleted or empty"))?;
    let children = rec.children(expectation).map_err(policy_read)?;
    let scope = picked_scope(&children).unwrap_or(&exp);
    let constraints = object(
        scope.detail_get("constraints").map_err(policy_read)?,
        "constraints",
    )?;
    let routing = object(scope.detail_get("routing").map_err(policy_read)?, "routing")?;
    let repository = scope
        .detail_get("repository")
        .map_err(policy_read)?
        .cloned()
        .filter(Py::truthy);
    let persona = latest_persona(&children).or_else(|| {
        exp.detail_get("persona")
            .ok()
            .flatten()
            .and_then(text)
            .map(str::to_owned)
    });
    let model = optional_field(constraints.as_ref(), "model")?;
    let effort = optional_field(constraints.as_ref(), "effort")?;
    let mut requires = string_list(exp.detail_get("requires").map_err(policy_read)?, "requires")?;
    requires.extend(string_list(
        constraints.as_ref().and_then(|value| value.get("requires")),
        "constraints.requires",
    )?);
    for child in &children {
        if child.is(REASSIGNED) {
            requires.extend(string_list(
                child.detail_get("to_requires").map_err(policy_read)?,
                "to_requires",
            )?);
        }
    }
    requires.retain(|item| !item.is_empty());
    let mut unique = Vec::new();
    for item in requires {
        if !unique.contains(&item) {
            unique.push(item);
        }
    }
    let (runtime, runtime_source, runtime_binding) =
        runtime_binding(&children, constraints.as_ref(), expectation)?;
    let authority = authority_for_start(&mut rec, expectation).map_err(policy_read)?;
    let projection = projection(
        expectation,
        &conversation,
        &turn,
        &participant,
        &work,
        persona.as_deref(),
        runtime.as_deref(),
        runtime_source.as_deref(),
        runtime_binding.as_deref(),
        model.as_deref(),
        effort.as_deref(),
        &unique,
        routing.as_ref(),
        constraints.as_ref(),
        repository.as_ref(),
        &authority,
    );
    Ok(Authored {
        expectation: expectation.to_owned(),
        conversation,
        turn,
        participant,
        work,
        persona,
        runtime,
        runtime_source,
        runtime_binding,
        model,
        effort,
        requires: unique,
        routing,
        constraints,
        repository,
        authority,
        projection,
    })
}

fn picked_scope<'a>(children: &'a [Act]) -> Option<&'a Act> {
    children.iter().rev().find(|act| {
        act.is(ASSIGNED)
            && act
                .detail_get("picked_up_under")
                .ok()
                .flatten()
                .is_some_and(Py::truthy)
    })
}

fn latest_persona(children: &[Act]) -> Option<String> {
    children
        .iter()
        .filter(|act| act.is(ASSIGNED))
        .max_by(|left, right| left.at.total_cmp(&right.at).then(left.seq.cmp(&right.seq)))
        .and_then(|act| act.detail_get("persona").ok().flatten())
        .and_then(text)
        .map(str::to_owned)
}

fn runtime_binding(
    children: &[Act],
    constraints: Option<&Py>,
    expectation: &str,
) -> Result<(Option<String>, Option<String>, Option<String>), WriteError> {
    let retried = children
        .iter()
        .filter(|act| act.is(RETRIED))
        .map(|act| act.at)
        .max_by(f64::total_cmp);
    if let Some(moved) = children
        .iter()
        .filter(|act| {
            act.is(REASSIGNED)
                && retried.is_none_or(|at| act.at > at)
                && act
                    .detail_get("to_runtime")
                    .ok()
                    .flatten()
                    .and_then(text)
                    .is_some()
        })
        .max_by(|left, right| left.at.total_cmp(&right.at).then(left.seq.cmp(&right.seq)))
    {
        return Ok((
            optional_field(Some(&moved.detail), "to_runtime")?,
            Some("reassigned".into()),
            Some(moved.id.clone()),
        ));
    }
    if let Some(runtime) = optional_field(constraints, "runtime")? {
        let source = optional_field(constraints, "source")?.unwrap_or_else(|| "named".into());
        return Ok((Some(runtime), Some(source), None));
    }
    if let Some(bound) = children
        .iter()
        .filter(|act| {
            act.is(RUNTIME_BOUND)
                && act.about_has(expectation).unwrap_or(false)
                && act
                    .detail_get("runtime")
                    .ok()
                    .flatten()
                    .and_then(text)
                    .is_some()
        })
        .max_by(|left, right| left.at.total_cmp(&right.at).then(left.seq.cmp(&right.seq)))
    {
        return Ok((
            optional_field(Some(&bound.detail), "runtime")?,
            optional_field(Some(&bound.detail), "source")?,
            Some(bound.id.clone()),
        ));
    }
    Ok((None, Some("auto".into()), None))
}

#[allow(clippy::too_many_arguments)]
fn projection(
    expectation: &str,
    conversation: &str,
    turn: &str,
    participant: &str,
    work: &str,
    persona: Option<&str>,
    runtime: Option<&str>,
    runtime_source: Option<&str>,
    runtime_binding: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
    requires: &[String],
    routing: Option<&Py>,
    constraints: Option<&Py>,
    repository: Option<&Py>,
    authority: &Py,
) -> Py {
    pyjson::dict([
        ("expectation", Py::str(expectation)),
        ("conversation", Py::str(conversation)),
        ("turn", Py::str(turn)),
        ("participant", Py::str(participant)),
        (
            "work_sha256",
            Py::str(hex(Sha256::digest(work.as_bytes()).as_slice())),
        ),
        ("persona", Py::opt_str(persona)),
        ("runtime", Py::opt_str(runtime)),
        ("runtime_source", Py::opt_str(runtime_source)),
        ("runtime_binding", Py::opt_str(runtime_binding)),
        ("model", Py::opt_str(model)),
        ("effort", Py::opt_str(effort)),
        ("requires", Py::List(requires.iter().map(Py::str).collect())),
        ("routing", routing.cloned().unwrap_or(Py::None)),
        ("constraints", constraints.cloned().unwrap_or(Py::None)),
        ("repository", repository.cloned().unwrap_or(Py::None)),
        ("authority", authority.clone()),
    ])
}

fn object(value: Option<&Py>, name: &str) -> Result<Option<Py>, WriteError> {
    match value {
        None | Some(Py::None) => Ok(None),
        Some(value @ Py::Dict(_)) => Ok(Some(value.clone())),
        Some(_) => Err(refused(format!("the request's {name} is not an object"))),
    }
}

fn optional_field(value: Option<&Py>, name: &str) -> Result<Option<String>, WriteError> {
    match value.and_then(|value| value.get(name)) {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(value)) if value.is_empty() => Ok(None),
        Some(Py::Str(value)) => Ok(Some(value.clone())),
        Some(_) => Err(refused(format!("the request's {name} is not text"))),
    }
}

fn string_list(value: Option<&Py>, name: &str) -> Result<Vec<String>, WriteError> {
    match value {
        None | Some(Py::None) => Ok(Vec::new()),
        Some(Py::List(items)) => items
            .iter()
            .map(|item| match item {
                Py::Str(value) if !value.is_empty() => Ok(value.clone()),
                _ => Err(refused(format!(
                    "the request's {name} contains a non-text value"
                ))),
            })
            .collect(),
        Some(_) => Err(refused(format!("the request's {name} is not a list"))),
    }
}

fn text(value: &Py) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn required(value: Option<String>, name: &str) -> Result<String, WriteError> {
    value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| refused(format!("the native hand-off needs its {name}")))
}

fn policy_read(stop: Stop) -> WriteError {
    match stop {
        Stop::Write(error) => error,
        Stop::Forward(detail) => refused(format!(
            "native dispatch admission could not confirm policy: {detail}"
        )),
    }
}

fn refused(detail: impl Into<String>) -> WriteError {
    WriteError::Refused {
        detail: detail.into(),
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 15) as usize] as char);
    }
    out
}
