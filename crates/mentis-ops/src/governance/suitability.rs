//! Owner standing on model suitability, projected from append-only acts (`mentis/suitability.py`):
//! what `GET /api/suitability` answers, and what the owner's writes decide against. Proposals never
//! stand.

use std::collections::HashSet;

use mentis_record::{Flow, ReadScope};

use crate::acts::Act;
use crate::pyjson::{Py, dict, loads};
use crate::stored::python_says;
use crate::window::collections::PyRow;
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest, act_columns};

use super::answer;

pub const PROPOSED: &str = "suitability-proposed";
pub const ESTABLISHED: &str = "suitability-established";
pub const SUPERSEDED: &str = "suitability-superseded";
pub const DECLINED: &str = "suitability-declined";
/// `ACTS`.
pub const ACTS: [&str; 4] = [PROPOSED, ESTABLISHED, SUPERSEDED, DECLINED];

const HISTORY: &str = concat!(
    "SELECT ",
    act_columns!(),
    " FROM operational WHERE act IN ('suitability-proposed', 'suitability-established', \
     'suitability-superseded', 'suitability-declined') ORDER BY seq"
);

pub const STATEMENTS: &[&str] = &[HISTORY];

/// One act of the history, as far as the projection reads it.
#[derive(Clone, Debug)]
pub struct Said {
    pub id: String,
    pub act: String,
    pub about: Py,
    pub detail: Py,
}

/// `_retired`: the statements something has ended.
fn retired(acts: &[Said]) -> Result<HashSet<String>, OpError> {
    let mut out = HashSet::new();
    for said in acts {
        if !said.detail.is_dict() && said.detail.truthy() {
            return Err(python_says(
                "a suitability act's detail that isn't an object",
            ));
        }
        let mut ended = |id: &Py| match id {
            Py::Str(id) => {
                out.insert(id.clone());
                Ok(())
            }
            id if !id.truthy() => Ok(()),
            _ => Err(python_says("a statement named by what isn't an id")),
        };
        if said.act == SUPERSEDED || said.act == DECLINED {
            match &said.about {
                Py::List(items) => {
                    for item in items {
                        ended(item)?;
                    }
                }
                about if !about.truthy() => {}
                _ => return Err(python_says("an act whose `about` isn't a list")),
            }
        }
        if said.act == ESTABLISHED {
            for name in ["supersedes", "proposal"] {
                if let Some(id) = said.detail.get(name) {
                    ended(id)?;
                }
            }
        }
    }
    Ok(out)
}

/// `_statement`: an act's detail, with its id and where it came from.
fn statement(said: &Said) -> Py {
    let mut out = match &said.detail {
        Py::Dict(fields) => Py::Dict(fields.clone()),
        _ => Py::Dict(Vec::new()),
    };
    out.set("id", Py::str(&said.id));
    out.set(
        "source",
        Py::str(if said.act == ESTABLISHED {
            "owner"
        } else {
            "proposal"
        }),
    );
    out
}

/// `LEGACY_STANDING`: the owner-approved tier table.
fn legacy() -> impl Iterator<Item = (String, Py)> {
    [
        ("claude-haiku-4-5-20251001", "light", false),
        ("claude-sonnet-5", "substantial", false),
        ("claude-opus-5", "deep", true),
        ("claude-fable-5", "deep", true),
        ("gpt-6-luna", "light", false),
        ("gpt-6.1-terra", "substantial", false),
        ("gpt-6.1-sol", "deep", true),
    ]
    .into_iter()
    .map(|(model, level, open)| {
        let id = format!("legacy-tier:{model}");
        let statement = dict([
            ("id", Py::str(&id)),
            ("pattern", Py::str(model)),
            ("runtimes", Py::None),
            ("reasoning_max", Py::str(level)),
            ("open", Py::Bool(open)),
            ("insufficient", Py::Bool(false)),
            ("basis", Py::str("Owner-approved tier table (#1401)")),
            ("evidence", Py::List(Vec::new())),
            ("proposed_by", Py::None),
            ("supersedes", Py::None),
            ("source", Py::str("legacy-tier")),
        ]);
        (id, statement)
    })
}

/// `standing`: what stands now, by id, in Python's order.
pub fn standing(acts: &[Said]) -> Result<Vec<(String, Py)>, OpError> {
    let retired = retired(acts)?;
    let mut out: Vec<(String, Py)> = legacy().filter(|(id, _)| !retired.contains(id)).collect();
    out.extend(
        acts.iter()
            .filter(|said| said.act == ESTABLISHED && !retired.contains(&said.id))
            .map(|said| (said.id.clone(), statement(said))),
    );
    Ok(out)
}

/// `proposals`: what is proposed and neither established nor declined.
pub fn proposals(acts: &[Said]) -> Result<Vec<(String, Py)>, OpError> {
    let retired = retired(acts)?;
    Ok(acts
        .iter()
        .filter(|said| said.act == PROPOSED && !retired.contains(&said.id))
        .map(|said| (said.id.clone(), statement(said)))
        .collect())
}

/// `GET /api/suitability`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Suitability;

impl ReadOp for Suitability {
    type Args = ();
    type Row = PyRow;
    const NAME: &'static str = "suitability";
    /// The position and the history.
    const BUDGET: Budget = Budget { statements: 2 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        _request: &ReadRequest<()>,
    ) -> Result<ReadAnswer<PyRow>, OpError> {
        let as_of = scope.position();
        let mut acts = Vec::new();
        scope.query(HISTORY, &[], &mut |row| {
            acts.push(Act::read(row, 0)?);
            Ok(Flow::Continue)
        })?;
        let mut said = Vec::with_capacity(acts.len());
        let mut history = Vec::with_capacity(acts.len());
        for act in &acts {
            let held = |text: &str| {
                loads(text).ok_or_else(|| python_says("an act's JSON this can't hold"))
            };
            let about = held(act.about()?.text())?;
            let detail = held(act.detail()?.text())?;
            history.push(dict([
                ("id", Py::str(&act.id)),
                ("at", Py::Float(act.at)),
                ("actor", Py::opt_str(act.actor.as_deref())),
                ("act", Py::opt_str(act.act.as_deref())),
                ("conversation", Py::opt_str(act.conversation.as_deref())),
                ("turn", Py::opt_str(act.turn.as_deref())),
                ("execution", Py::opt_str(act.execution.as_deref())),
                ("runtime", Py::opt_str(act.runtime.as_deref())),
                ("because", Py::opt_str(act.because.as_deref())),
                ("caused_by", Py::opt_str(act.caused_by.as_deref())),
                ("about", about.clone()),
                ("detail", detail.clone()),
            ]));
            said.push(Said {
                id: act.id.clone(),
                act: act.act.clone().unwrap_or_default(),
                about,
                detail,
            });
        }
        let values = |rows: Vec<(String, Py)>| Py::List(rows.into_iter().map(|(_, s)| s).collect());
        Ok(answer(
            as_of,
            dict([
                ("standing", values(standing(&said)?)),
                ("proposals", values(proposals(&said)?)),
                ("history", Py::List(history)),
            ]),
        ))
    }
}
