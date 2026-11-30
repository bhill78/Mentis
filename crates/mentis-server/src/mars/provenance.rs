//! What decided a native run's fields: the work's tier routing (`dispatch.routing_now` and what
//! selection decided of it) and field provenance.
//!
//! Where a native run's runtime, model and effort each came from and how each binds
//! (`dispatch.field_provenance`): `{field: {"source", "binding", "basis"?, "supplied_by"?,
//! "declaration"?}}`, recorded on the start as `field_binding`, with `field_sources` (each field's
//! source alone) beside it. The run's end repeats `field_sources`, and
//! `failure_classification` reads it (an option nobody named that MARS says is not offered).
//!
//! OWNER-BOUND IS CLAIMED, FIELD BY FIELD, exactly as Python says it: `owner-bound_claimed` only
//! where that field's source is `named` and that field's own basis is an entry the owner wrote.
//! Nothing reads the basis's wording. Every other named field is `carrier-bound`. A field the
//! selection filled is `tier` (bound `advisory` when an advisory tier decided the work's routing,
//! `routed` otherwise) for a model or effort, `automatic` for a runtime, and `runtime-default`
//! where nothing was chosen and the runtime's own default runs.

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{WriteError, Writer};

/// What the request said about its fields (`execution_scope(...)["constraints"]`), with the owner
/// check already read from the record: the fields whose `constraint_bases` entry is the owner's.
#[derive(Clone, Debug, Default)]
pub struct Said {
    pub constraints: Option<Py>,
    pub owner_bound: Vec<String>,
}

/// The runtime binding the start records (`resolve_runtime`'s answer as the record holds it).
#[derive(Clone, Debug, Default)]
pub struct Binding {
    /// The runtime the work is bound to; `None` when selection chose it.
    pub runtime: Option<String>,
    pub source: Option<String>,
    pub act: Option<String>,
    pub declaration: Option<String>,
}

/// What selection filled: the model and effort it sends (`None`: the runtime's own default) and
/// whether a tier tuple decided them (`selection.inputs.routing.selected_tier`).
#[derive(Clone, Debug, Default)]
pub struct Filled {
    pub runtime: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub tier_met: bool,
}

/// Read, in one transaction, which named fields' bases are the owner's own entries.
pub fn said(writer: &Writer, constraints: Option<&Py>) -> Result<Said, String> {
    let constraints = constraints.filter(|value| matches!(value, Py::Dict(_))).cloned();
    let named: Vec<(String, String)> = constraints
        .as_ref()
        .map(|said| {
            ["runtime", "model", "effort"]
                .into_iter()
                .filter(|field| {
                    said.get("field_sources")
                        .and_then(|sources| sources.get(field))
                        .and_then(Py::as_str)
                        == Some("named")
                })
                .filter_map(|field| {
                    let basis = said
                        .get("constraint_bases")
                        .and_then(|bases| bases.get(field))
                        .filter(|basis| basis.truthy())
                        .and_then(Py::as_str)?;
                    Some((field.to_owned(), basis.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default();
    if named.is_empty() {
        return Ok(Said {
            constraints,
            owner_bound: Vec::new(),
        });
    }
    let owner_bound = writer
        .run(move |tx| {
            let mut rec = crate::artifacts::Rec::new(tx, std::path::Path::new(""));
            let owner = crate::turns::owner(&mut rec).map_err(stop)?;
            let mut bound = Vec::new();
            for (field, basis) in &named {
                let entry = rec.entry(basis).map_err(stop)?;
                if owner.is_some()
                    && entry.is_some_and(|entry| entry.attributed_to == owner)
                {
                    bound.push(field.clone());
                }
            }
            Ok(bound)
        })
        .map_err(|error| format!("the request's field provenance could not be read: {error}"))?;
    Ok(Said {
        constraints,
        owner_bound,
    })
}

fn stop(stop: crate::artifacts::Stop) -> WriteError {
    match stop {
        crate::artifacts::Stop::Write(error) => error,
        crate::artifacts::Stop::Forward(detail) => WriteError::Refused {
            detail: format!("field provenance could not read {detail}"),
        },
    }
}

/// `RUNTIME_BINDS`: how each recorded runtime binds, other than being named for the work.
fn runtime_binds(source: &str) -> &'static str {
    match source {
        "participant-default" => "preference",
        "continued" => "continued-bound",
        "reassigned" => "reassigned-bound",
        _ => "carrier-bound",
    }
}

/// `field_provenance(cv, said, binding, model=, effort=, selection=, routed=)`.
pub fn record(
    said: &Said,
    binding: &Binding,
    named_model: Option<&str>,
    named_effort: Option<&str>,
    filled: &Filled,
    routed: Option<&Py>,
) -> Py {
    let constraints = said.constraints.as_ref();
    let tiered = if routed
        .and_then(|routed| routed.get("tier_sources"))
        .and_then(Py::as_list)
        .is_some_and(|sources| sources.iter().any(|s| s.as_str() == Some("advisory")))
    {
        "advisory"
    } else {
        "routed"
    };
    let named = |field: &str| -> Py {
        let bases = constraints.and_then(|said| said.get("constraint_bases"));
        let basis = bases
            .and_then(|bases| bases.get(field))
            .filter(|basis| basis.truthy())
            .or_else(|| {
                (field == "runtime")
                    .then(|| constraints.and_then(|said| said.get("basis")))
                    .flatten()
                    .filter(|basis| basis.truthy())
            })
            .cloned();
        let owned = said.owner_bound.iter().any(|bound| bound == field);
        let mut out = pyjson::dict([
            ("source", Py::str("named")),
            (
                "binding",
                Py::str(if owned {
                    "owner-bound_claimed"
                } else {
                    "carrier-bound"
                }),
            ),
        ]);
        if let Some(basis) = basis {
            out.set("basis", basis);
        }
        if let Some(by) = constraints
            .and_then(|said| said.get("supplied_by"))
            .filter(|by| by.truthy())
        {
            out.set("supplied_by", by.clone());
        }
        out
    };
    let chosen = |value: Option<&str>, by_tier: bool| -> Py {
        match value.filter(|value| !value.is_empty()) {
            None => pyjson::dict([("source", Py::str("runtime-default")), ("binding", Py::None)]),
            Some(_) if by_tier => {
                pyjson::dict([("source", Py::str("tier")), ("binding", Py::str(tiered))])
            }
            Some(_) => pyjson::dict([
                ("source", Py::str("automatic")),
                ("binding", Py::str("automatic")),
            ]),
        }
    };
    let runtime = match binding.runtime.as_deref().filter(|r| !r.is_empty()) {
        Some(_) => {
            let source = binding
                .source
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("named");
            if source == "named" {
                named("runtime")
            } else {
                let mut out = pyjson::dict([
                    ("source", Py::str(source)),
                    ("binding", Py::str(runtime_binds(source))),
                ]);
                if let Some(act) = binding.act.as_deref().filter(|a| !a.is_empty()) {
                    out.set("basis", Py::str(act));
                }
                if let Some(declaration) = binding.declaration.as_deref().filter(|d| !d.is_empty())
                {
                    out.set("declaration", Py::str(declaration));
                }
                out
            }
        }
        None => chosen(filled.runtime.as_deref(), filled.tier_met),
    };
    let model = match named_model.filter(|m| !m.is_empty()) {
        Some(_) => named("model"),
        None => chosen(filled.model.as_deref(), true),
    };
    let effort = match named_effort.filter(|e| !e.is_empty()) {
        Some(_) => named("effort"),
        None => chosen(filled.effort.as_deref(), true),
    };
    pyjson::dict([("runtime", runtime), ("model", model), ("effort", effort)])
}

/// `{field: provenance["source"]}`: the start's and the end's `field_sources`.
pub fn sources(provenance: &Py) -> Py {
    let Py::Dict(fields) = provenance else {
        return Py::Dict(Vec::new());
    };
    Py::Dict(
        fields
            .iter()
            .map(|(field, value)| {
                (
                    field.clone(),
                    value.get("source").cloned().unwrap_or(Py::None),
                )
            })
            .collect(),
    )
}

/// `routing.DEFAULT_TIER` and its `TARGET_EFFORT`.
const DEFAULT_TIER: &str = "coding";
const DEFAULT_TARGET_EFFORT: &str = "medium";

/// `dispatch.routing_now` for this request, with the default tier filled where nothing
/// structured said anything (`dispatch`: "the default tier, only now"): what the run's start and
/// end record as `routing` before selection adds what it decided ([`decided`]). `stored` is what
/// the request recorded (`execution_scope(...)["routing"]`).
pub fn routing_now(
    writer: &Writer,
    expectation: &str,
    stored: Option<&Py>,
    persona: Option<&str>,
    repository: Option<&Py>,
) -> Result<Py, String> {
    let expectation = expectation.to_owned();
    let stored = stored.filter(|s| matches!(s, Py::Dict(_))).cloned();
    let persona = persona.map(str::to_owned);
    let repository = repository.cloned();
    let routed = writer
        .run(move |tx| {
            let mut rec = crate::artifacts::Rec::new(tx, std::path::Path::new(""));
            let text = |name: &str| -> Option<String> {
                stored
                    .as_ref()
                    .and_then(|s| s.get(name))
                    .filter(|v| v.truthy())
                    .and_then(Py::as_str)
                    .map(str::to_owned)
            };
            let difficulty = text("difficulty");
            let advisory = text("advisory_tier");
            let advisory_by = text("advisory_by");
            let workflow = text("workflow_default_tier");
            let inherited = text("inherited_tier");
            let inherited_from = stored.as_ref().and_then(|s| s.get("inherited_from")).cloned();
            let requirements = stored
                .as_ref()
                .and_then(|s| s.get("requirements"))
                .filter(|r| matches!(r, Py::Dict(_)))
                .cloned();
            let activity = crate::delegate::activity_named(&mut rec, &expectation).map_err(stop)?;
            crate::work_routing::routing_inputs(
                &mut rec,
                &crate::work_routing::Routing {
                    difficulty: difficulty.as_deref(),
                    authority_sensitive: stored
                        .as_ref()
                        .and_then(|s| s.get("authority_sensitive"))
                        .is_some_and(Py::truthy),
                    advisory_tier: advisory.as_deref(),
                    advisory_by: advisory_by.as_deref(),
                    activity: activity.as_deref(),
                    persona: persona.as_deref(),
                    repository: repository.as_ref(),
                    requirements: requirements.as_ref(),
                    workflow_tier: workflow.as_deref(),
                    inherited_tier: inherited.as_deref(),
                    inherited_from: inherited_from.as_ref(),
                },
            )
            .map_err(stop)
        })
        .map_err(|error| format!("the request's routing could not be read: {error}"))?;
    let mut routed = routed.unwrap_or_else(|| Py::Dict(Vec::new()));
    if !routed.get("required_tier").is_some_and(Py::truthy) {
        routed.set("required_tier", Py::str(DEFAULT_TIER));
        routed.set("target_effort", Py::str(DEFAULT_TARGET_EFFORT));
        routed.set("tier_sources", Py::List(vec![Py::str("default")]));
    }
    Ok(routed)
}

/// What native selection decided of the routing, added as Python adds its `selection.inputs
/// ["routing"]` keys (`selected_tier`, `tier_unfulfilled`, `tier_unfulfilled_because`,
/// `effort_floor_unverified`, only where set). Native selection places no tier tuple
/// (`routingModels`), so it never says `selected_tier`, `no_adequate_tuple` or `fixed_binding`.
/// Where no standing statement speaks of any model an eligible runtime offers (and, for
/// exploratory work, none lists a model to explore) the tier is not applied:
/// `no_catalogue_metadata`, in Python's words.
pub fn decided(
    mut routed: Py,
    informed: bool,
    effort_floor_unverified: bool,
    effort_named: bool,
) -> Py {
    if routed.get("required_tier").is_some_and(Py::truthy) && !informed {
        routed.set("tier_unfulfilled", Py::str("no_catalogue_metadata"));
        routed.set(
            "tier_unfulfilled_because",
            Py::str(
                "no standing suitability statement speaks of any model a capability-eligible \
                 runtime offers, so the runtime's own defaults are used",
            ),
        );
    }
    if effort_floor_unverified && !effort_named {
        routed.set("effort_floor_unverified", Py::Bool(true));
    }
    routed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(p: &Py, field: &str) -> (Option<String>, Py) {
        let f = p.get(field).unwrap();
        (
            f.get("source").and_then(Py::as_str).map(str::to_owned),
            f.get("binding").cloned().unwrap_or(Py::None),
        )
    }

    #[test]
    fn automatic_runtime_and_runtime_defaults() {
        let p = record(
            &Said::default(),
            &Binding::default(),
            None,
            None,
            &Filled {
                runtime: Some("claude".into()),
                ..Filled::default()
            },
            None,
        );
        assert_eq!(src(&p, "runtime"), (Some("automatic".into()), Py::str("automatic")));
        assert_eq!(src(&p, "model"), (Some("runtime-default".into()), Py::None));
        assert_eq!(src(&p, "effort"), (Some("runtime-default".into()), Py::None));
        assert_eq!(
            sources(&p),
            pyjson::dict([
                ("runtime", Py::str("automatic")),
                ("model", Py::str("runtime-default")),
                ("effort", Py::str("runtime-default")),
            ])
        );
    }

    #[test]
    fn named_fields_claim_owner_binding_only_for_the_owners_basis() {
        let said = Said {
            constraints: Some(pyjson::dict([
                (
                    "field_sources",
                    pyjson::dict([("runtime", Py::str("named")), ("model", Py::str("named"))]),
                ),
                (
                    "constraint_bases",
                    pyjson::dict([("runtime", Py::str("ent-a")), ("model", Py::str("ent-b"))]),
                ),
                ("supplied_by", Py::str("ent-agent")),
            ])),
            owner_bound: vec!["runtime".into()],
        };
        let p = record(
            &said,
            &Binding {
                runtime: Some("codex".into()),
                source: Some("named".into()),
                act: Some("exp".into()),
                declaration: None,
            },
            Some("gpt-x"),
            None,
            &Filled {
                runtime: Some("codex".into()),
                model: Some("gpt-x".into()),
                effort: Some("high".into()),
                tier_met: false,
            },
            Some(&pyjson::dict([(
                "tier_sources",
                Py::List(vec![Py::str("advisory")]),
            )])),
        );
        let runtime = p.get("runtime").unwrap();
        assert_eq!(runtime.get("binding"), Some(&Py::str("owner-bound_claimed")));
        assert_eq!(runtime.get("basis"), Some(&Py::str("ent-a")));
        assert_eq!(runtime.get("supplied_by"), Some(&Py::str("ent-agent")));
        assert_eq!(p.get("model").unwrap().get("binding"), Some(&Py::str("carrier-bound")));
        assert_eq!(src(&p, "effort"), (Some("tier".into()), Py::str("advisory")));
    }

    #[test]
    fn a_participant_default_binds_as_a_preference_with_its_basis() {
        let p = record(
            &Said::default(),
            &Binding {
                runtime: Some("claude".into()),
                source: Some("participant-default".into()),
                act: Some("opr-bound".into()),
                declaration: Some("ent-decl".into()),
            },
            None,
            None,
            &Filled::default(),
            None,
        );
        let runtime = p.get("runtime").unwrap();
        assert_eq!(runtime.get("source"), Some(&Py::str("participant-default")));
        assert_eq!(runtime.get("binding"), Some(&Py::str("preference")));
        assert_eq!(runtime.get("basis"), Some(&Py::str("opr-bound")));
        assert_eq!(runtime.get("declaration"), Some(&Py::str("ent-decl")));
    }
}
