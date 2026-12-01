//! Agent proposals about runtime/model suitability, on the M2 writer.
//!
//! A proposal is governance input, never standing. The caller's grant supplies its identity and
//! record context; the arguments supply only the statement. Validation and evidence existence are
//! decided in the same keyed transaction as `suitability-proposed`.

use mentis_record::pyjson::{self, Py};

use crate::artifacts::{Grant, R, Rec, repr};
use crate::leases::{Answer, is_py_space, plain_refusal};
use crate::turns::{World, act, who};

const LEVELS: [&str; 3] = ["light", "substantial", "deep"];

fn refused(words: &str) -> R<Answer> {
    Ok(plain_refusal(words.to_owned()))
}

/// `suitability.validate(body, cv)`: the checked copy, or its `ValueError`'s words.
pub(crate) fn validate(rec: &mut Rec<'_, '_>, body: &Py) -> R<Result<Py, String>> {
    let said = |words: &str| Ok(Err(words.to_owned()));
    let Some(pattern) = body.get("pattern").and_then(Py::as_str) else {
        return said("pattern must be non-empty");
    };
    if pattern.trim_matches(is_py_space).is_empty() {
        return said("pattern must be non-empty");
    }
    let Some(reasoning_max) = body.get("reasoning_max").and_then(Py::as_str) else {
        return said("reasoning_max is one of ('light', 'substantial', 'deep')");
    };
    if !LEVELS.contains(&reasoning_max) {
        return said("reasoning_max is one of ('light', 'substantial', 'deep')");
    }
    let runtimes = match body.get("runtimes") {
        None | Some(Py::None) => Py::None,
        Some(Py::List(items))
            if items.iter().all(|runtime| {
                runtime
                    .as_str()
                    .is_some_and(|name| !name.trim_matches(is_py_space).is_empty())
            }) =>
        {
            Py::List(items.clone())
        }
        Some(_) => {
            return said("runtimes is a list of non-empty runtime names or null");
        }
    };
    let open = match body.get("open") {
        None => false,
        Some(Py::Bool(value)) => *value,
        Some(_) => return said("open is a boolean"),
    };
    let insufficient = match body.get("insufficient") {
        None => false,
        Some(Py::Bool(value)) => *value,
        Some(_) => return said("insufficient is a boolean"),
    };
    let Some(basis) = body.get("basis").and_then(Py::as_str) else {
        return said("basis must say what the statement rests on");
    };
    if basis.trim_matches(is_py_space).is_empty() {
        return said("basis must say what the statement rests on");
    }
    let evidence = match body.get("evidence") {
        None => Vec::new(),
        Some(Py::List(items))
            if items
                .iter()
                .all(|item| item.as_str().is_some_and(|reference| !reference.is_empty())) =>
        {
            items
                .iter()
                .filter_map(Py::as_str)
                .map(str::to_owned)
                .collect()
        }
        Some(_) => return said("evidence is a list of act or entry ids"),
    };
    for reference in &evidence {
        if rec.act(Some(reference))?.is_none() && rec.entry(reference)?.is_none() {
            return Ok(Err(format!("evidence {} does not exist", repr(reference)?)));
        }
    }
    let supersedes = match body.get("supersedes") {
        None | Some(Py::None) => Py::None,
        Some(Py::Str(id)) if !id.is_empty() => Py::str(id),
        Some(_) => return said("supersedes is a statement id or null"),
    };
    Ok(Ok(pyjson::dict([
        ("pattern", Py::str(pattern)),
        ("runtimes", runtimes),
        ("reasoning_max", Py::str(reasoning_max)),
        ("open", Py::Bool(open)),
        ("insufficient", Py::Bool(insufficient)),
        ("basis", Py::str(basis)),
        ("evidence", Py::List(evidence.iter().map(Py::str).collect())),
        ("proposed_by", body.get("proposed_by").cloned().unwrap_or(Py::None)),
        ("supersedes", supersedes),
    ])))
}

/// `suitability.validate({**args, "proposed_by": actor}, cv)` followed by the proposal act.
pub(crate) fn propose_suitability(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let w = who(grant)?;
    let mut proposed_body = match args {
        Py::Dict(_) => args.clone(),
        _ => Py::Dict(Vec::new()),
    };
    proposed_body.set("proposed_by", Py::str(&w.actor));
    let detail = match validate(rec, &proposed_body)? {
        Ok(detail) => detail,
        Err(words) => return refused(&words),
    };
    let basis = detail.get("basis").and_then(Py::as_str).unwrap_or_default().to_owned();
    let evidence: Vec<Py> = detail
        .get("evidence")
        .and_then(Py::as_list)
        .unwrap_or_default()
        .to_vec();
    let proposed = act(
        rec,
        world,
        &w.actor,
        "suitability-proposed",
        w.here.as_deref(),
        None,
        Some((&grant.execution, &grant.runtime)),
        Py::str(&basis.chars().take(400).collect::<String>()),
        w.parent.as_deref(),
        evidence,
        detail,
    )?;
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("ok", Py::Bool(true)),
            ("act", Py::str(&proposed)),
            ("stands", Py::Bool(false)),
            (
                "note",
                Py::str("Proposed for the owner; suitability is unchanged"),
            ),
        ]),
    })
}
