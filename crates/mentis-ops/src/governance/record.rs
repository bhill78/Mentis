//! Durable record surfaces shared by `/api/provenance` and entry detail.

use mentis_record::{Flow, Param, ReadScope};

use crate::pyjson::{Py, dict, loads};
use crate::window::collections::PyRow;
use crate::window::reads::text;
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest};

use super::answer;
use super::records::{Entry, Records};

const DEFINITION: &str = "SELECT body FROM entry WHERE family='definition' AND def_name=?1 \
    AND def_version=?2 ORDER BY seq LIMIT 1";

pub const STATEMENTS: &[&str] = &[DEFINITION];

#[derive(Clone, Debug, Default)]
pub struct ProvenanceArgs {
    pub entry: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Provenance;

impl ReadOp for Provenance {
    type Args = ProvenanceArgs;
    type Row = PyRow;

    const NAME: &'static str = "record-provenance";
    const BUDGET: Budget = Budget { statements: 10_000 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<ProvenanceArgs>,
    ) -> Result<ReadAnswer<PyRow>, OpError> {
        let as_of = scope.position();
        let mut rec = Records::new(scope);
        let value = provenance(&mut rec, request.args.entry.as_deref())?;
        Ok(answer(as_of, value))
    }
}

pub(crate) fn describe(rec: &mut Records<'_>, id: &str) -> Result<Py, OpError> {
    let Some(entry) = rec.entry(id)? else {
        return Ok(Py::None);
    };
    let mut properties = Vec::new();
    let mut declared = None;
    if let (Some(kind), Some(version)) = (entry.kind.as_deref(), entry.version) {
        let mut body = None;
        rec.scope.query(
            DEFINITION,
            &[Param::Text(kind), Param::Integer(version)],
            &mut |row| {
                body = text(row, 0)?.as_deref().and_then(loads);
                Ok(Flow::Stop)
            },
        )?;
        if let Some(Py::Dict(fields)) = body {
            for (key, value) in fields {
                match key.as_str() {
                    "fields" => declared = value.as_list().map(|items| items.to_vec()),
                    "kind" | "relation" | "inverse" | "directed" | "substrate_role" => {}
                    _ => properties.push((key, value)),
                }
            }
        }
    }
    let body = if entry.body.truthy() {
        entry.body.clone()
    } else {
        Py::Dict(Vec::new())
    };
    let fields = if let Some(declared) = declared {
        declared
    } else if entry.family == "admission" {
        vec![Py::str("locator"), Py::str("source")]
    } else {
        let mut names: Vec<String> = match &body {
            Py::Dict(items) => items.iter().map(|(key, _)| key.clone()).collect(),
            _ => Vec::new(),
        };
        names.sort();
        names.into_iter().map(Py::Str).collect()
    };
    let summary = fields.iter().find_map(|field| {
        let name = field.as_str()?;
        let value = body.get(name)?.as_str()?;
        (!value.trim().is_empty()).then(|| Py::str(value))
    }).unwrap_or(Py::None);
    let meaning = properties
        .iter()
        .find(|(key, _)| key == "meaning")
        .map_or(Py::None, |(_, value)| value.clone());
    Ok(dict([
        ("entry", Py::str(id)),
        ("family", Py::str(&entry.family)),
        ("kind", Py::opt_str(entry.kind.as_deref())),
        ("version", entry.version.map_or(Py::None, Py::int)),
        ("meaning", meaning),
        ("properties", Py::Dict(properties)),
        ("fields", Py::List(fields)),
        ("body", body),
        ("summary", summary),
        ("attributed_to", Py::opt_str(entry.attributed_to.as_deref())),
        ("written_by", Py::opt_str(entry.written_by.as_deref())),
        ("at", entry.at.clone()),
    ]))
}

pub(crate) fn provenance(rec: &mut Records<'_>, id: Option<&str>) -> Result<Py, OpError> {
    let shown_id = id.map_or(Py::None, Py::str);
    let product = match id {
        Some(id) => describe(rec, id)?,
        None => Py::None,
    };
    let made_by = match id {
        Some(id) => rec.to_by("produced", id)?,
        None => Vec::new(),
    };
    if made_by.is_empty() {
        return Ok(dict([
            ("entry", shown_id),
            ("product", product),
            ("produced_by", Py::List(Vec::new())),
            ("why_not", Py::str("no act claims to have produced this, so nothing here says anything did")),
        ]));
    }
    let mut rows = Vec::with_capacity(made_by.len());
    for link in made_by {
        let aid = link.source();
        let Some(written) = rec.act(aid)? else {
            rows.push(dict([("act", Py::str(aid)), ("missing", Py::Bool(true))]));
            continue;
        };
        let act = &written.act;
        let mut chain = Vec::new();
        let mut seen = vec![aid.to_owned()];
        let mut at = act.caused_by.clone();
        while let Some(cause) = at.filter(|cause| !seen.contains(cause)) {
            seen.push(cause.clone());
            chain.push(cause.clone());
            at = rec.act(&cause)?.and_then(|held| held.act.caused_by.clone());
        }
        let turn = act.turn.clone().or_else(|| {
            chain.iter().find_map(|cause| {
                rec.act(cause).ok().flatten().and_then(|held| held.act.turn.clone())
            })
        });
        chain.reverse();
        let actor_alias = rec.shown_alias(act.actor.as_deref())?;
        let turn_number = match turn.as_deref() {
            Some(turn) => rec.turn_number(turn)?,
            None => Py::None,
        };
        rows.push(dict([
            ("act", Py::str(aid)),
            ("act_type", Py::opt_str(act.act.as_deref())),
            ("actor", Py::opt_str(act.actor.as_deref())),
            ("actor_alias", actor_alias),
            ("because", Py::opt_str(act.because.as_deref())),
            ("at", Py::Float(act.at)),
            ("execution", Py::opt_str(act.execution.as_deref())),
            ("runtime", Py::opt_str(act.runtime.as_deref())),
            ("conversation", Py::opt_str(act.conversation.as_deref())),
            ("turn", turn.map_or(Py::None, Py::Str)),
            ("turn_number", turn_number),
            ("caused_by", Py::List(chain.into_iter().map(Py::Str).collect())),
        ]));
    }
    Ok(dict([
        ("entry", shown_id),
        ("product", product),
        ("produced_by", Py::List(rows)),
    ]))
}
