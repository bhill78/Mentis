//! Native model/effort suitability for M4 dispatch.
//!
//! MARS owns discovery: this module consumes one backend's advertised catalogue. Mentis owns
//! suitability: standing owner statements are handed in from the record and matched with the same
//! precedence as `mentis.suitability.verdict`. No runtime name implies a model or an effort.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use mentis_record::write::{Txn, WriteError};
use mentis_record::{Flow, Row};

const LEVELS: [&str; 3] = ["light", "substantial", "deep"];
const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
pub const STANDING_READ: &str = "SELECT id, act, about, detail FROM operational \
    WHERE act IN ('suitability-established', 'suitability-superseded', \
                  'suitability-declined') ORDER BY seq";

#[derive(Clone, Debug)]
struct StandingAct {
    id: String,
    act: String,
    about: Value,
    detail: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Need {
    pub level: String,
    pub open: bool,
    pub soft: bool,
    pub sources: Vec<String>,
}

impl Need {
    pub fn validate(&self) -> Result<(), String> {
        if !LEVELS.contains(&self.level.as_str()) {
            return Err("model suitability needs light, substantial or deep reasoning".into());
        }
        Ok(())
    }

    pub fn effort_floor(&self) -> &'static str {
        match self.level.as_str() {
            "light" => "low",
            "substantial" => "medium",
            "deep" => "high",
            _ => unreachable!("validated need"),
        }
    }
}

/// Current owner standing, projected from the append-only record inside the writer transaction.
/// Proposals never stand. Superseded/declined statements and the proposal/supersedes fields of an
/// establishment retire their targets exactly as Python `mentis.suitability.standing` does.
pub fn standing(tx: &mut Txn<'_>) -> Result<Vec<Value>, WriteError> {
    let mut acts = Vec::new();
    tx.query(STANDING_READ, &[], &mut |row| {
        acts.push(read_standing_act(row)?);
        Ok(Flow::Continue)
    })?;
    project_standing(acts).map_err(|detail| WriteError::Refused { detail })
}

fn read_standing_act(row: &dyn Row) -> Result<StandingAct, mentis_record::RecordError> {
    let text = |column| -> Result<Option<String>, mentis_record::RecordError> {
        Ok(row.value(column)?.text().map(str::to_owned))
    };
    let parse = |column| -> Result<Value, mentis_record::RecordError> {
        let Some(raw) = row.value(column)?.text() else {
            return Ok(Value::Null);
        };
        serde_json::from_str(raw).map_err(|error| mentis_record::RecordError::Sqlite {
            detail: format!("unreadable operational JSON: {error}"),
        })
    };
    Ok(StandingAct {
        id: text(0)?.unwrap_or_default(),
        act: text(1)?.unwrap_or_default(),
        about: parse(2)?,
        detail: parse(3)?,
    })
}

fn project_standing(acts: Vec<StandingAct>) -> Result<Vec<Value>, String> {
    let mut retired = BTreeSet::new();
    for act in &acts {
        match act.act.as_str() {
            "suitability-superseded" | "suitability-declined" => {
                for id in act.about.as_array().into_iter().flatten() {
                    if let Some(id) = id.as_str() {
                        retired.insert(id.to_owned());
                    }
                }
            }
            "suitability-established" => {
                for name in ["supersedes", "proposal"] {
                    if let Some(id) = act.detail.get(name).and_then(Value::as_str) {
                        retired.insert(id.to_owned());
                    }
                }
            }
            _ => return Err("the suitability standing query returned another act".into()),
        }
    }
    let mut out: Vec<Value> = legacy_standing()
        .into_iter()
        .filter(|statement| {
            statement
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| !retired.contains(id))
        })
        .collect();
    for act in acts {
        if act.act != "suitability-established" || retired.contains(&act.id) {
            continue;
        }
        let Some(mut statement) = act.detail.as_object().cloned() else {
            return Err(format!(
                "standing suitability statement {} has no object detail",
                act.id
            ));
        };
        validate_statement(&act.id, &statement)?;
        statement.insert("id".into(), Value::String(act.id));
        statement.insert("source".into(), Value::String("owner".into()));
        out.push(Value::Object(statement));
    }
    Ok(out)
}

fn validate_statement(id: &str, statement: &serde_json::Map<String, Value>) -> Result<(), String> {
    if !statement
        .get("pattern")
        .and_then(Value::as_str)
        .is_some_and(|pattern| !pattern.trim().is_empty())
    {
        return Err(format!(
            "standing suitability statement {id} has no pattern"
        ));
    }
    if !statement
        .get("reasoning_max")
        .and_then(Value::as_str)
        .is_some_and(|level| LEVELS.contains(&level))
    {
        return Err(format!(
            "standing suitability statement {id} has no reasoning maximum"
        ));
    }
    if statement
        .get("open")
        .is_some_and(|value| !value.is_boolean())
        || statement
            .get("insufficient")
            .is_some_and(|value| !value.is_boolean())
    {
        return Err(format!(
            "standing suitability statement {id} has a non-boolean verdict"
        ));
    }
    if let Some(runtimes) = statement.get("runtimes").filter(|value| !value.is_null()) {
        if !runtimes.as_array().is_some_and(|runtimes| {
            runtimes.iter().all(|runtime| {
                runtime
                    .as_str()
                    .is_some_and(|runtime| !runtime.trim().is_empty())
            })
        }) {
            return Err(format!(
                "standing suitability statement {id} has invalid runtimes"
            ));
        }
    }
    Ok(())
}

/// The owner-approved tier table as standing statements (`suitability.LEGACY_STANDING`).
pub(crate) fn legacy_standing() -> Vec<Value> {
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
        serde_json::json!({
            "id": format!("legacy-tier:{model}"), "pattern": model, "runtimes": null,
            "reasoning_max": level, "open": open, "insufficient": false,
            "basis": "Owner-approved tier table (#1401)", "evidence": [],
            "proposed_by": null, "supersedes": null, "source": "legacy-tier"
        })
    })
    .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Candidate {
    pub runtime: String,
    pub model: Option<String>,
    pub aliases: Vec<String>,
    pub efforts: Option<Vec<String>>,
    pub effort_in_id: bool,
    pub status: String,
    pub group: Option<String>,
    pub order: usize,
    pub source: String,
    pub tools: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Verdict {
    pub verdict: String,
    pub by: Option<String>,
    pub statement: Option<String>,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Judged {
    #[serde(flatten)]
    pub candidate: Candidate,
    pub effort: Option<String>,
    pub send_effort: Option<String>,
    pub effort_verified: bool,
    pub verdict: String,
    pub by: Option<String>,
    pub statement: Option<String>,
    pub strength: (i8, bool),
    pub usable: bool,
    pub why: String,
    pub effort_floor_unverified: bool,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub need: Need,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// A fixed runtime is never replaced because its model standing is weak or unknown.
    pub runtime_named: bool,
    /// Already validated structured exploratory work with a bounded `done_when`.
    pub exploratory: bool,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Decision {
    /// What is sent to MARS; `None` means the runtime's own default.
    pub model: Option<String>,
    /// What is sent to MARS; `None` means its own default or effort embedded in the model id.
    pub effort: Option<String>,
    pub effective_model: Option<String>,
    pub selected_effort: Option<String>,
    pub attempt: Option<&'static str>,
    pub exploratory: bool,
    pub effort_floor_unverified: bool,
    pub verdict: Option<String>,
    pub by: Option<String>,
    pub statement: Option<String>,
    pub why: String,
    /// Internal least-sufficient ordering; serialized evidence uses the candidate fields above.
    #[serde(skip)]
    pub rank: (u8, i8, bool, usize),
}

impl Judged {
    /// Python `_sel.rank`: verified effort, weaker sufficient statement, lesser effort.
    pub fn rank(&self) -> (u8, i8, bool, usize) {
        (
            u8::from(!self.effort_verified),
            self.strength.0,
            self.strength.1,
            self.effort
                .as_deref()
                .and_then(effort_rank)
                .unwrap_or(EFFORTS.len()),
        )
    }
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn canonical_efforts(value: Option<&Value>) -> Option<Vec<String>> {
    let values = value?.as_array()?;
    let present: BTreeSet<&str> = values.iter().filter_map(Value::as_str).collect();
    Some(
        EFFORTS
            .iter()
            .filter(|effort| present.contains(**effort))
            .map(|effort| (*effort).to_owned())
            .collect(),
    )
}

pub fn default_model(backend: &Value) -> Option<&str> {
    backend
        .get("effectiveDefaultModel")
        .and_then(Value::as_str)
        .filter(|model| !model.is_empty())
}

/// Python `selection.candidates_of`, including alias collapsing and the runtime-default row.
pub fn candidates_of(backend: &Value) -> Vec<Candidate> {
    let runtime = backend
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let tags: Vec<(&str, &Value)> = backend
        .get("routingModels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| Some((row.get("id")?.as_str()?, row)))
        .filter(|(id, _)| !id.is_empty())
        .collect();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut add = |model: String,
                   aliases: Vec<String>,
                   efforts: Option<Vec<String>>,
                   effort_in_id: bool,
                   status: String,
                   group: Option<String>,
                   source: &str,
                   tools: String| {
        if !seen.insert(Some(model.clone())) {
            return;
        }
        let efforts = efforts.or_else(|| {
            // A model tagged twice is read from its last tag, as Python's mapping keeps it.
            tags.iter()
                .rev()
                .find(|(id, _)| *id == model)
                .map(|(_, tag)| *tag)
                .and_then(|tag| canonical_efforts(tag.get("efforts")))
        });
        out.push(Candidate {
            runtime: runtime.clone(),
            model: Some(model),
            aliases,
            efforts,
            effort_in_id,
            status,
            group,
            order: out.len(),
            source: source.to_owned(),
            tools,
        });
    };

    let catalogue = backend
        .get("modelCatalogue")
        .filter(|value| value.get("models").is_some_and(Value::is_array));
    if let Some(models) = catalogue
        .and_then(|value| value.get("models"))
        .and_then(Value::as_array)
    {
        let mut alias_of: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for row in models {
            if let (Some(id), Some(target)) = (
                row.get("id").and_then(Value::as_str),
                row.get("aliasOf").and_then(Value::as_str),
            ) && !id.is_empty()
                && !target.is_empty()
            {
                alias_of.entry(target).or_default().push(id.to_owned());
            }
        }
        for row in models {
            let Some(id) = row
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            else {
                continue;
            };
            if row.get("aliasOf").and_then(Value::as_str).is_some() {
                continue;
            }
            let mut aliases = strings(row.get("aliases"));
            aliases.extend(alias_of.remove(id).unwrap_or_default());
            aliases.retain(|alias| !alias.is_empty());
            add(
                id.to_owned(),
                aliases,
                canonical_efforts(row.get("efforts")),
                row.get("effortInId") == Some(&Value::Bool(true)),
                row.get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned(),
                row.get("quotaGroup")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                "catalogue",
                row.get("capabilities")
                    .and_then(|value| value.get("tools"))
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned(),
            );
        }
    } else {
        for (id, _) in &tags {
            add(
                (*id).to_owned(),
                vec![],
                None,
                false,
                "listed".into(),
                None,
                "routingModels",
                "unknown".into(),
            );
        }
        for row in backend
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let id = row
                .as_str()
                .or_else(|| row.get("id").and_then(Value::as_str));
            if let Some(id) = id.filter(|id| !id.is_empty()) {
                add(
                    id.to_owned(),
                    vec![],
                    None,
                    names_efforts_in_models(backend) && effort_suffix(id).is_some(),
                    "listed".into(),
                    None,
                    "models",
                    "unknown".into(),
                );
            }
        }
    }
    if out.is_empty() {
        out.push(Candidate {
            runtime,
            model: None,
            aliases: vec![],
            efforts: None,
            effort_in_id: false,
            status: "unknown".into(),
            group: None,
            order: 0,
            source: "runtime-default".into(),
            tools: "unknown".into(),
        });
    }
    out
}

fn level_rank(level: &str) -> Option<usize> {
    LEVELS.iter().position(|known| *known == level)
}

fn effort_rank(effort: &str) -> Option<usize> {
    EFFORTS.iter().position(|known| *known == effort)
}

fn effort_suffix(model: &str) -> Option<&'static str> {
    EFFORTS
        .iter()
        .find(|effort| model.ends_with(&format!("-{effort}")))
        .copied()
}

fn names_efforts_in_models(backend: &Value) -> bool {
    backend
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| {
            row.as_str()
                .or_else(|| row.get("id").and_then(Value::as_str))
        })
        .any(|model| effort_suffix(model).is_some())
}

pub fn effort_conflicts(backend: &Value, model: Option<&str>, effort: Option<&str>) -> bool {
    let Some(effort) = effort else { return false };
    if !names_efforts_in_models(backend) {
        return false;
    }
    let Some(model) = model else { return true };
    effort_suffix(model).is_some_and(|suffix| suffix != effort)
}

/// Python `suitability.verdict`: exact precedes patterns, patterns precede legacy; newest wins
/// within equal specificity. The input order is the record order used by Python.
pub fn verdict(
    statements: &[Value],
    runtime: &str,
    model: &str,
    aliases: &[String],
    need: &Need,
) -> Result<Verdict, String> {
    need.validate()?;
    let mut matches = Vec::new();
    for (index, statement) in statements.iter().enumerate() {
        let Some(pattern) = statement.get("pattern").and_then(Value::as_str) else {
            continue;
        };
        if let Some(runtimes) = statement.get("runtimes").filter(|value| !value.is_null()) {
            if !runtimes
                .as_array()
                .into_iter()
                .flatten()
                .any(|value| value.as_str() == Some(runtime))
            {
                continue;
            }
        }
        if !std::iter::once(model)
            .chain(aliases.iter().map(String::as_str))
            .any(|name| fnmatch(pattern, name))
        {
            continue;
        }
        let by = if statement.get("source").and_then(Value::as_str) == Some("legacy-tier") {
            "legacy"
        } else if pattern.contains(['*', '?', '[']) {
            "pattern"
        } else {
            "direct"
        };
        let specificity = match by {
            "legacy" => 0,
            "pattern" => 1,
            _ => 2,
        };
        matches.push((specificity, index, by, statement));
    }
    let Some((_, _, by, statement)) = matches.into_iter().max_by_key(|row| (row.0, row.1)) else {
        return Ok(Verdict {
            verdict: "unknown".into(),
            by: None,
            statement: None,
            why: "No standing suitability statement matches this runtime and model".into(),
        });
    };
    let (result, why) = if statement.get("insufficient") == Some(&Value::Bool(true)) {
        (
            "insufficient",
            "The owner explicitly states this model is insufficient",
        )
    } else {
        let max = statement
            .get("reasoning_max")
            .and_then(Value::as_str)
            .and_then(level_rank);
        let covers = max.is_some_and(|max| max >= level_rank(&need.level).unwrap())
            && (!need.open || statement.get("open") == Some(&Value::Bool(true)));
        if covers {
            (
                "established",
                "Standing suitability covers the required reasoning and solution",
            )
        } else {
            (
                "unknown",
                "The matching statement does not establish suitability for this need",
            )
        }
    };
    Ok(Verdict {
        verdict: result.into(),
        by: Some(by.into()),
        statement: statement
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned),
        why: why.into(),
    })
}

/// Python `selection.judge` for one catalogue candidate.
pub fn judge(
    backend: &Value,
    candidate: Candidate,
    need: &Need,
    statements: &[Value],
    effort: Option<&str>,
) -> Result<Judged, String> {
    need.validate()?;
    let subject = candidate
        .model
        .as_deref()
        .or_else(|| default_model(backend));
    let found = if let Some(subject) = subject {
        verdict(
            statements,
            &candidate.runtime,
            subject,
            &candidate.aliases,
            need,
        )?
    } else {
        Verdict {
            verdict: "unknown".into(),
            by: None,
            statement: None,
            why: "the runtime does not say which model it runs".into(),
        }
    };
    let statement = found.statement.as_deref().and_then(|id| {
        statements
            .iter()
            .find(|row| row.get("id").and_then(Value::as_str) == Some(id))
    });
    let strength = if found.verdict == "established" {
        statement.map_or((-1, false), |row| {
            (
                row.get("reasoning_max")
                    .and_then(Value::as_str)
                    .and_then(level_rank)
                    .map_or(-1, |rank| rank as i8),
                row.get("open") == Some(&Value::Bool(true)),
            )
        })
    } else {
        (-1, false)
    };
    let mut row = Judged {
        candidate,
        effort: None,
        send_effort: None,
        effort_verified: false,
        verdict: found.verdict,
        by: found.by,
        statement: found.statement,
        strength,
        usable: true,
        why: found.why,
        effort_floor_unverified: false,
    };
    if row.candidate.status == "refused" {
        row.usable = false;
        row.why = "MARS saw the runtime refuse this model".into();
        return Ok(row);
    }
    if row.candidate.tools == "unsupported" {
        row.usable = false;
        row.why = "the runtime reports this model cannot use tools".into();
        return Ok(row);
    }
    let Some(model) = row.candidate.model.as_deref() else {
        if let Some(effort) = effort {
            row.effort = Some(effort.into());
            row.send_effort = Some(effort.into());
        }
        return Ok(row);
    };
    let suffix = row
        .candidate
        .effort_in_id
        .then(|| effort_suffix(model))
        .flatten();
    if let Some(asked) = effort {
        if let Some(suffix) = suffix {
            if suffix != asked {
                row.usable = false;
                row.why = format!("its id says effort {suffix}, not the named {asked}");
                return Ok(row);
            }
            row.effort = Some(asked.into());
            row.send_effort = Some(asked.into());
            row.effort_verified = true;
            return Ok(row);
        }
        let Some(efforts) = row.candidate.efforts.as_ref() else {
            row.usable = false;
            row.why = format!("whether it takes the named effort '{asked}' is not known");
            return Ok(row);
        };
        if !efforts.iter().any(|effort| effort == asked)
            || effort_conflicts(backend, Some(model), Some(asked))
        {
            row.usable = false;
            row.why = format!("it does not advertise the named effort '{asked}'");
            return Ok(row);
        }
        row.effort = Some(asked.into());
        row.send_effort = Some(asked.into());
        row.effort_verified = true;
        return Ok(row);
    }
    if let Some(suffix) = suffix {
        if effort_rank(suffix).unwrap() < effort_rank(need.effort_floor()).unwrap() {
            row.usable = false;
            row.why = format!(
                "its effort {suffix} is below the {} this needs",
                need.effort_floor()
            );
            return Ok(row);
        }
        row.effort = Some(suffix.into());
        row.effort_verified = true;
        return Ok(row);
    }
    let Some(efforts) = row.candidate.efforts.as_ref() else {
        row.effort_floor_unverified = true;
        return Ok(row);
    };
    let enough = efforts.iter().find(|effort| {
        effort_rank(effort).is_some_and(|rank| rank >= effort_rank(need.effort_floor()).unwrap())
            && !effort_conflicts(backend, Some(model), Some(effort))
    });
    let Some(enough) = enough else {
        row.usable = false;
        row.why = format!(
            "it advertises no effort at or above {}",
            need.effort_floor()
        );
        return Ok(row);
    };
    row.effort = Some(enough.clone());
    row.send_effort = Some(enough.clone());
    row.effort_verified = true;
    Ok(row)
}

/// Every candidate judged and ordered exactly as Python `_sel.order`.
pub fn judged(
    backend: &Value,
    statements: &[Value],
    need: &Need,
    named_model: Option<&str>,
    named_effort: Option<&str>,
) -> Result<Vec<Judged>, String> {
    let default = default_model(backend);
    let mut rows = Vec::new();
    for mut candidate in candidates_of(backend) {
        if let Some(named) = named_model {
            if candidate.model.as_deref() != Some(named)
                && !candidate.aliases.iter().any(|alias| alias == named)
            {
                continue;
            }
            if candidate.model.as_deref() != Some(named) {
                if let Some(model) = candidate.model.replace(named.to_owned()) {
                    candidate.aliases.insert(0, model);
                    let mut seen = BTreeSet::new();
                    candidate.aliases.retain(|alias| seen.insert(alias.clone()));
                }
            }
        }
        rows.push(judge(backend, candidate, need, statements, named_effort)?);
    }
    rows.sort_by(|left, right| {
        left.rank()
            .cmp(&right.rank())
            .then_with(|| {
                let left_default = left.candidate.model.as_deref() == default;
                let right_default = right.candidate.model.as_deref() == default;
                right_default.cmp(&left_default)
            })
            .then_with(|| left.candidate.order.cmp(&right.candidate.order))
    });
    Ok(rows)
}

/// Choose model and effort inside an already-selected runtime.
///
/// This is the Python selector's suitability/unknown policy without capacity (capacity belongs to
/// node/runtime placement and its model-group layer). Named fields are never substituted. Unknown
/// models are automatic only for validated exploratory work, soft/light fallback, or a demanding
/// non-critical unverified attempt from MARS's discovered catalogue. Review and authority-sensitive
/// work never automatically runs on unknown standing.
pub fn select(
    backend: &Value,
    statements: &[Value],
    request: &Request,
) -> Result<Decision, String> {
    select_with_holds(backend, statements, request, &[])
}

pub fn select_with_holds(
    backend: &Value,
    statements: &[Value],
    request: &Request,
    held_models: &[String],
) -> Result<Decision, String> {
    request.need.validate()?;
    let runtime = backend
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if runtime.is_empty() {
        return Err("model selection needs the selected runtime's catalogue".into());
    }
    if effort_conflicts(backend, request.model.as_deref(), request.effort.as_deref()) {
        return Err("the named model and effort conflict on the selected runtime; refused, and nothing was substituted".into());
    }
    let mut rows = judged(
        backend,
        statements,
        &request.need,
        request.model.as_deref(),
        request.effort.as_deref(),
    )?;
    if let Some(model) = request.model.as_deref() {
        let row = rows.first();
        let (effort, selected_effort, floor) = row.map_or(
            (request.effort.clone(), request.effort.clone(), false),
            |row| {
                let fill = if row.usable && row.verdict == "established" {
                    row.send_effort.clone()
                } else {
                    request.effort.clone()
                };
                (
                    request.effort.clone().or(fill),
                    row.effort.clone(),
                    row.effort_floor_unverified,
                )
            },
        );
        let recorded = row.filter(|row| row.usable && row.verdict == "established");
        return Ok(decision(
            Some(model.to_owned()),
            effort,
            Some(model.to_owned()),
            selected_effort,
            None,
            false,
            floor,
            recorded,
            "model was requested explicitly; run exactly as named, not substituted",
        ));
    }

    let models_existed = rows.iter().any(|row| row.candidate.model.is_some());
    rows.retain(|row| {
        row.candidate
            .model
            .as_ref()
            .is_none_or(|model| !held_models.contains(model))
    });

    let forced = request
        .need
        .sources
        .iter()
        .any(|source| matches!(source.as_str(), "review" | "authority_sensitive"));
    let models_exist = models_existed;
    let unknown =
        |row: &&Judged| row.candidate.model.is_some() && row.verdict == "unknown" && row.usable;
    let (picked, attempt, exploratory, why): (Option<&Judged>, _, _, &str) = if request.exploratory
        && !forced
        && !(request.need.level == "deep" && request.need.open)
    {
        if let Some(row) = rows.iter().find(unknown) {
            (
                Some(row),
                None,
                true,
                "not established; preferred for exploratory work (D2)",
            )
        } else {
            (
                established_route(&rows),
                None,
                false,
                "established and chosen",
            )
        }
    } else if let Some(row) = established_route(&rows) {
        (Some(row), None, false, "established and chosen")
    } else if forced && models_exist {
        return Err(format!(
            "{} work is never run automatically where no model has established suitability",
            request
                .need
                .sources
                .iter()
                .filter(|source| matches!(source.as_str(), "review" | "authority_sensitive"))
                .cloned()
                .collect::<Vec<_>>()
                .join(" and ")
        ));
    } else if request.need.soft || (request.need.level == "light" && !request.need.open) {
        (
            rows.iter().find(unknown),
            Some("unverified"),
            false,
            "suitability not established; fallback for soft or light work",
        )
    } else {
        let discovered = rows.iter().find(|row| {
            unknown(row)
                && row.by.is_none()
                && row.candidate.source == "catalogue"
                && row.candidate.model.is_some()
        });
        if discovered.is_none() && models_exist {
            return Err("no model with established suitability survives, and no discovered model nothing is established for can be tried; the need is not lowered".into());
        }
        (
            discovered,
            discovered.map(|_| "unverified"),
            false,
            "unverified attempt: no model with established suitability for this need was available",
        )
    };
    let Some(row) = picked else {
        // An older runtime that advertises no model retains its own default. There is nothing to
        // judge and Python records `no_catalogue_metadata` rather than inventing a selector.
        if !models_exist {
            return Ok(Decision {
                model: None,
                effort: request.effort.clone(),
                effective_model: default_model(backend).map(str::to_owned),
                selected_effort: request.effort.clone(),
                attempt: None,
                exploratory: false,
                effort_floor_unverified: false,
                verdict: None,
                by: None,
                statement: None,
                why: "no catalogue model can be judged; the runtime's own default is used".into(),
                rank: (u8::MAX, i8::MAX, true, usize::MAX),
            });
        }
        return Err("no usable model survives native suitability and effort policy".into());
    };
    decision_from_row(backend, row, attempt, exploratory, why)
}

fn decision_from_row(
    backend: &Value,
    row: &Judged,
    attempt: Option<&'static str>,
    exploratory: bool,
    why: &str,
) -> Result<Decision, String> {
    let model = row.candidate.model.clone();
    Ok(decision(
        model.clone(),
        row.send_effort.clone(),
        model.or_else(|| default_model(backend).map(str::to_owned)),
        row.effort.clone(),
        attempt,
        exploratory,
        row.effort_floor_unverified,
        Some(row),
        why,
    ))
}

#[allow(clippy::too_many_arguments)]
fn decision(
    model: Option<String>,
    effort: Option<String>,
    effective_model: Option<String>,
    selected_effort: Option<String>,
    attempt: Option<&'static str>,
    exploratory: bool,
    effort_floor_unverified: bool,
    row: Option<&Judged>,
    why: &str,
) -> Decision {
    Decision {
        model,
        effort,
        effective_model,
        selected_effort,
        attempt,
        exploratory,
        effort_floor_unverified,
        verdict: row.map(|row| row.verdict.clone()),
        by: row.and_then(|row| row.by.clone()),
        statement: row.and_then(|row| row.statement.clone()),
        why: why.into(),
        rank: row
            .map(Judged::rank)
            .unwrap_or((u8::MAX, i8::MAX, true, usize::MAX)),
    }
}

/// The best established, usable tuple on this backend. Unknown handling remains a separate
/// production-policy step because exploratory, soft fallback and unverified attempts differ.
pub fn established_route<'a>(rows: &'a [Judged]) -> Option<&'a Judged> {
    rows.iter()
        .find(|row| row.verdict == "established" && row.usable)
}

fn fnmatch(pattern: &str, text: &str) -> bool {
    fn class_matches(class: &[char], value: char) -> bool {
        let (negated, class) = match class.first() {
            Some('!' | '^') => (true, &class[1..]),
            _ => (false, class),
        };
        let mut found = false;
        let mut at = 0;
        while at < class.len() {
            if at + 2 < class.len() && class[at + 1] == '-' {
                found |= class[at] <= value && value <= class[at + 2];
                at += 3;
            } else {
                found |= class[at] == value;
                at += 1;
            }
        }
        found != negated
    }
    fn go(
        pattern: &[char],
        text: &[char],
        memo: &mut BTreeMap<(usize, usize), bool>,
        p: usize,
        t: usize,
    ) -> bool {
        if let Some(result) = memo.get(&(p, t)) {
            return *result;
        }
        let result = if p == pattern.len() {
            t == text.len()
        } else {
            match pattern[p] {
                '*' => {
                    go(pattern, text, memo, p + 1, t)
                        || (t < text.len() && go(pattern, text, memo, p, t + 1))
                }
                '?' => t < text.len() && go(pattern, text, memo, p + 1, t + 1),
                '[' => {
                    let end = pattern[p + 1..]
                        .iter()
                        .position(|ch| *ch == ']')
                        .map(|at| p + 1 + at);
                    if let Some(end) = end {
                        t < text.len()
                            && class_matches(&pattern[p + 1..end], text[t])
                            && go(pattern, text, memo, end + 1, t + 1)
                    } else {
                        t < text.len() && text[t] == '[' && go(pattern, text, memo, p + 1, t + 1)
                    }
                }
                literal => {
                    t < text.len() && text[t] == literal && go(pattern, text, memo, p + 1, t + 1)
                }
            }
        };
        memo.insert((p, t), result);
        result
    }
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    go(&pattern, &text, &mut BTreeMap::new(), 0, 0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn need() -> Need {
        Need {
            level: "substantial".into(),
            open: false,
            soft: false,
            sources: vec!["stated".into()],
        }
    }

    #[test]
    fn exact_owner_standing_supersedes_a_pattern_and_legacy() {
        let statements = vec![
            json!({"id":"legacy", "source":"legacy-tier", "pattern":"m-1", "runtimes":null,
                   "reasoning_max":"deep", "open":true}),
            json!({"id":"pattern", "source":"owner", "pattern":"m-*", "runtimes":["r"],
                   "reasoning_max":"deep", "open":true}),
            json!({"id":"exact", "source":"owner", "pattern":"m-1", "runtimes":["r"],
                   "reasoning_max":"light", "open":false}),
        ];
        let got = verdict(&statements, "r", "m-1", &[], &need()).unwrap();
        assert_eq!(got.verdict, "unknown");
        assert_eq!(got.statement.as_deref(), Some("exact"));
        assert_eq!(got.by.as_deref(), Some("direct"));
    }

    #[test]
    fn aliases_collapse_and_the_least_verified_effort_is_selected() {
        let backend = json!({"id":"r", "effectiveDefaultModel":"m-2", "modelCatalogue":{"models":[
            {"id":"alias", "aliasOf":"m-2"},
            {"id":"m-2", "aliases":["latest"], "efforts":["high","medium"], "status":"listed",
             "capabilities":{"tools":"supported"}},
            {"id":"m-1", "efforts":null, "status":"listed"}
        ]}});
        let statements = vec![
            json!({"id":"s", "source":"owner", "pattern":"m-*", "runtimes":["r"],
            "reasoning_max":"substantial", "open":false}),
        ];
        let rows = judged(&backend, &statements, &need(), None, None).unwrap();
        assert_eq!(rows[0].candidate.model.as_deref(), Some("m-2"));
        assert_eq!(rows[0].candidate.aliases, vec!["latest", "alias"]);
        assert_eq!(rows[0].effort.as_deref(), Some("medium"));
        assert_eq!(rows[1].effort, None);
        assert!(rows[1].effort_floor_unverified);
    }

    #[test]
    fn refused_and_tool_less_models_are_never_usable_automatically() {
        let backend = json!({"id":"r", "modelCatalogue":{"models":[
            {"id":"refused", "status":"refused", "efforts":["medium"]},
            {"id":"tool-less", "status":"listed", "efforts":["medium"],
             "capabilities":{"tools":"unsupported"}}
        ]}});
        let statement = json!({"id":"s", "source":"owner", "pattern":"*", "runtimes":null,
            "reasoning_max":"deep", "open":true});
        let rows = judged(&backend, &[statement], &need(), None, None).unwrap();
        assert!(rows.iter().all(|row| !row.usable));
        assert!(established_route(&rows).is_none());
    }

    #[test]
    fn a_model_quota_hold_keeps_an_eligible_sibling_available() {
        let backend = json!({"id":"r", "modelCatalogue":{"models":[
            {"id":"held", "status":"listed", "efforts":["medium"]},
            {"id":"open", "status":"listed", "efforts":["medium"]}
        ]}});
        let statements = vec![json!({
            "id":"s", "source":"owner", "pattern":"*", "runtimes":["r"],
            "reasoning_max":"substantial", "open":false
        })];
        let got = select_with_holds(
            &backend,
            &statements,
            &Request {
                need: need(),
                model: None,
                effort: None,
                runtime_named: false,
                exploratory: false,
            },
            &["held".into()],
        )
        .unwrap();
        assert_eq!(got.model.as_deref(), Some("open"));
    }

    #[test]
    fn standing_retires_owner_and_legacy_statements_in_record_order() {
        let acts = vec![
            StandingAct {
                id: "opr-one".into(),
                act: "suitability-established".into(),
                about: Value::Null,
                detail: json!({"pattern":"new-*", "runtimes":["codex"],
                    "reasoning_max":"deep", "open":true, "insufficient":false,
                    "basis":"measured", "evidence":[], "supersedes":"legacy-tier:gpt-6-luna"}),
            },
            StandingAct {
                id: "opr-two".into(),
                act: "suitability-declined".into(),
                about: json!(["opr-one"]),
                detail: json!({}),
            },
        ];
        let got = project_standing(acts).unwrap();
        assert!(!got.iter().any(|row| row["id"] == "opr-one"));
        assert!(!got.iter().any(|row| row["id"] == "legacy-tier:gpt-6-luna"));
        assert_eq!(got.len(), 6);
    }

    #[test]
    fn unknown_models_are_bounded_by_exploration_need_and_owner_standing() {
        let backend = json!({"id":"codex", "effectiveDefaultModel":"new-default",
        "modelCatalogue":{"models":[
            {"id":"new-default", "status":"listed", "efforts":["low","medium","high"]},
            {"id":"known", "status":"listed", "efforts":["medium","high"]}
        ]}});
        let standing = vec![
            json!({"id":"known-rule", "source":"owner", "pattern":"known",
            "runtimes":["codex"], "reasoning_max":"substantial", "open":false}),
        ];
        let base = Request {
            need: need(),
            model: None,
            effort: None,
            runtime_named: false,
            exploratory: false,
        };
        let ordinary = select(&backend, &standing, &base).unwrap();
        assert_eq!(ordinary.model.as_deref(), Some("known"));
        assert_eq!(ordinary.attempt, None);

        let exploratory = select(
            &backend,
            &standing,
            &Request {
                exploratory: true,
                ..base.clone()
            },
        )
        .unwrap();
        assert_eq!(exploratory.model.as_deref(), Some("new-default"));
        assert!(exploratory.exploratory);
        assert_eq!(exploratory.attempt, None);

        let unverified = select(
            &backend,
            &[],
            &Request {
                need: Need {
                    level: "deep".into(),
                    open: false,
                    soft: false,
                    sources: vec!["stated".into()],
                },
                ..base.clone()
            },
        )
        .unwrap();
        assert_eq!(unverified.model.as_deref(), Some("new-default"));
        assert_eq!(unverified.attempt, Some("unverified"));

        let critical = select(
            &backend,
            &[],
            &Request {
                need: Need {
                    level: "deep".into(),
                    open: true,
                    soft: false,
                    sources: vec!["review".into()],
                },
                ..base
            },
        )
        .unwrap_err();
        assert!(critical.contains("never run automatically"));
    }

    #[test]
    fn named_model_and_effort_are_kept_or_refused_never_substituted() {
        let backend = json!({"id":"antigravity", "models":["m-low","m-high"],
        "modelCatalogue":{"models":[
            {"id":"m-low", "status":"refused", "efforts":null, "effortInId":true},
            {"id":"m-high", "status":"listed", "efforts":null, "effortInId":true}
        ]}});
        let request = Request {
            need: need(),
            model: Some("m-low".into()),
            effort: Some("low".into()),
            runtime_named: true,
            exploratory: false,
        };
        let got = select(&backend, &[], &request).unwrap();
        assert_eq!(got.model.as_deref(), Some("m-low"));
        assert_eq!(got.effort.as_deref(), Some("low"));
        let conflict = select(
            &backend,
            &[],
            &Request {
                effort: Some("high".into()),
                ..request
            },
        )
        .unwrap_err();
        assert!(conflict.contains("conflict"));
    }
}
