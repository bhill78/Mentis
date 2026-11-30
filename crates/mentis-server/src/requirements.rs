//! What a piece of work requires of whoever runs it (`mentis/core/requirements.py`,
//! docs/model-selection-contract.md section 2): two structured judgements about the work, each
//! with where it came from, and nothing read from the brief.
//!
//! Pure functions, free of the record, byte for byte with Python's: the stated fields checked
//! ([`check`]), the requirements derived from them and from what the work continues
//! ([`derive`], with the warnings a caller is told), and the need they ask of a model
//! ([`need`]). The lineage that finds what work continues is the caller's to read.

use mentis_record::pyjson::{self, Py};

/// The reasoning demand, least first.
pub const LEVELS: [&str; 3] = ["light", "substantial", "deep"];
/// Whether the solution is known; `open` is the more demanding.
pub const SOLUTIONS: [&str; 2] = ["specified", "open"];
/// How work relates to other work.
pub const RELATIONS: [&str; 5] = ["new", "continues", "revises", "implements", "verifies"];
/// How much of the system the work touches. Informational only.
pub const SCOPES: [&str; 2] = ["narrow", "broad"];
/// Relations that carry the requirements of the work they continue.
pub const INHERITING: [&str; 2] = ["continues", "revises"];
/// The reasoning level nothing stated gets.
pub const SOFT_LEVEL: &str = "substantial";

/// Why a requirement was not taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    /// `requirements.Invalid`: stated in a shape this vocabulary does not hold, in words a
    /// caller can act on.
    Invalid(String),
    /// A value whose `str()` this port does not write: Python's to answer.
    Unread(&'static str),
}

/// `COMPAT.get(difficulty)`: (solution, reasoning) a legacy difficulty word means.
pub fn compat(difficulty: Option<&str>) -> Option<(Option<&'static str>, &'static str)> {
    Some(match difficulty? {
        "mechanical" => (Some("specified"), "light"),
        "bounded" => (None, "substantial"),
        "routine" => (Some("specified"), "substantial"),
        "complex" | "architecture" | "debugging" => (Some("open"), "deep"),
        _ => return None,
    })
}

/// `COMPAT_SCOPE.get(difficulty)`.
pub fn compat_scope(difficulty: Option<&str>) -> Option<&'static str> {
    (difficulty? == "bounded").then_some("narrow")
}

/// `TIER_NEED.get(tier)`: (solution, reasoning).
pub fn tier_need(tier: &str) -> Option<(&'static str, &'static str)> {
    Some(match tier {
        "economy" => ("specified", "light"),
        "coding" => ("specified", "substantial"),
        "frontier" => ("open", "deep"),
        _ => return None,
    })
}

fn rank(order: &[&str], value: &str) -> Option<usize> {
    order.iter().position(|o| *o == value)
}

fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn strip(text: &str) -> &str {
    text.trim_matches(is_py_space)
}

/// `str(value)` of a scalar.
fn py_str(value: &Py) -> Result<String, Stop> {
    Ok(match value {
        Py::Str(text) => text.clone(),
        Py::Int(digits) => digits.clone(),
        Py::Bool(true) => "True".into(),
        Py::Bool(false) => "False".into(),
        Py::None => "None".into(),
        Py::Float(_) | Py::List(_) | Py::Dict(_) => {
            return Err(Stop::Unread("a requirement stated as something Python words"));
        }
    })
}

/// `_text(value)`: `str(value).strip()`, or `None` where that is empty or nothing was given.
fn text(value: Option<&Py>) -> Result<Option<String>, Stop> {
    match value {
        None | Some(Py::None) => Ok(None),
        Some(value) => {
            let said = py_str(value)?;
            let said = strip(&said);
            Ok((!said.is_empty()).then(|| said.to_owned()))
        }
    }
}

fn repr(text: &str) -> Result<String, Stop> {
    pyjson::repr(text).ok_or(Stop::Unread("a value Rust can't quote as Python does"))
}

/// `list(names)` as Python prints it.
fn listed(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("'{n}'")).collect();
    format!("[{}]", quoted.join(", "))
}

/// The stated fields as a call gives them.
#[derive(Clone, Copy, Debug, Default)]
pub struct Asked<'a> {
    pub solution: Option<&'a Py>,
    pub reasoning: Option<&'a Py>,
    pub relation: Option<&'a Py>,
    pub relation_ref: Option<&'a Py>,
    pub exploratory: Option<&'a Py>,
    pub done_when: Option<&'a Py>,
    pub scope: Option<&'a Py>,
}

/// The stated fields, validated: `None` where not stated.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Said {
    pub solution: Option<String>,
    pub reasoning: Option<String>,
    pub relation: Option<String>,
    pub relation_ref: Vec<String>,
    pub exploratory: Option<bool>,
    pub done_when: Option<String>,
    pub scope: Option<String>,
}

/// `requirements.check(...)`.
pub fn check(asked: &Asked<'_>) -> Result<Said, Stop> {
    let solution = text(asked.solution)?;
    let reasoning = text(asked.reasoning)?;
    let relation = text(asked.relation)?;
    let scope = text(asked.scope)?;
    let one_of = |name: &str, names: &[&str], said: &Option<String>| -> Result<(), Stop> {
        match said {
            Some(said) if !names.contains(&said.as_str()) => Err(Stop::Invalid(format!(
                "{name} is one of {}, not {}",
                listed(names),
                repr(said)?
            ))),
            _ => Ok(()),
        }
    };
    one_of("scope", &SCOPES, &scope)?;
    one_of("solution", &SOLUTIONS, &solution)?;
    one_of("reasoning", &LEVELS, &reasoning)?;
    one_of("relation", &RELATIONS, &relation)?;
    let relation_ref: Vec<String> = match asked.relation_ref {
        None | Some(Py::None) => Vec::new(),
        Some(Py::Str(one)) => {
            let one = strip(one);
            if one.is_empty() {
                Vec::new()
            } else {
                vec![one.to_owned()]
            }
        }
        Some(Py::List(many)) => {
            let mut refs: Vec<String> = Vec::new();
            for r in many {
                if *r == Py::None {
                    continue;
                }
                let said = py_str(r)?;
                let said = strip(&said);
                if !said.is_empty() && !refs.iter().any(|x| x == said) {
                    refs.push(said.to_owned());
                }
            }
            refs
        }
        Some(_) => {
            return Err(Stop::Invalid(
                "relation_ref is a record id or a list of them".into(),
            ));
        }
    };
    if !relation_ref.is_empty() && relation.is_none() {
        return Err(Stop::Invalid(
            "relation_ref names what the work relates to; state `relation` with it".into(),
        ));
    }
    if relation.as_deref() == Some("implements") && relation_ref.is_empty() {
        return Err(Stop::Invalid(
            "`implements` names what it implements: give relation_ref, the approved artifact or \
             decision"
                .into(),
        ));
    }
    let exploratory = match asked.exploratory {
        None | Some(Py::None) => None,
        Some(Py::Bool(value)) => Some(*value),
        Some(_) => return Err(Stop::Invalid("exploratory is true or false".into())),
    };
    let done_when = text(asked.done_when)?;
    if exploratory == Some(true) && done_when.is_none() {
        return Err(Stop::Invalid(
            "exploratory work says when it is done: give `done_when`, something a reader can check"
                .into(),
        ));
    }
    if done_when.is_some() && exploratory != Some(true) {
        return Err(Stop::Invalid(
            "done_when is only for exploratory work".into(),
        ));
    }
    Ok(Said {
        solution,
        reasoning,
        relation,
        relation_ref,
        exploratory,
        done_when,
        scope,
    })
}

/// What the record says this work continues, or shows it continues where the caller said
/// otherwise: `{"value", "ref", "found"}`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Continuation {
    pub value: Option<String>,
    pub refs: Vec<String>,
    pub found: Vec<String>,
}

/// What the work it continues required: `{"solution", "reasoning", "from"}`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inherited {
    pub solution: Option<String>,
    pub reasoning: Option<String>,
    pub from: Vec<String>,
}

/// What [`derive`] reads besides the stated fields.
#[derive(Clone, Debug, Default)]
pub struct Lineage {
    /// The legacy `difficulty` word, when one was said.
    pub difficulty: Option<String>,
    /// The capabilities the work requires, each `str()`'d by the caller.
    pub requires: Vec<String>,
    pub continuation: Option<Continuation>,
    pub inherited: Option<Inherited>,
    /// For `implements`: the owner approval its `relation_ref` names, as the record holds it.
    pub approval: Option<Py>,
    pub detected: Option<Continuation>,
}

fn strs(items: &[String]) -> Py {
    Py::List(items.iter().map(Py::str).collect())
}

/// `requirements.derive(...)`, of fields already checked: (the work's requirements, warnings for
/// whoever stated them).
pub fn derive(said: &Said, lineage: &Lineage) -> Result<(Py, Vec<String>), Stop> {
    let mut warnings: Vec<String> = Vec::new();
    let difficulty = lineage.difficulty.as_deref();
    let legacy = compat(difficulty);
    let mut rel_value: String;
    let mut rel_refs: Vec<String>;
    let rel_source: &str;
    let mut rel_found: Option<Vec<String>> = None;
    match (&said.relation, &lineage.continuation) {
        (Some(relation), _) => {
            rel_value = relation.clone();
            rel_refs = said.relation_ref.clone();
            rel_source = "stated";
        }
        (None, Some(continuation))
            if continuation
                .value
                .as_deref()
                .is_some_and(|value| INHERITING.contains(&value)) =>
        {
            rel_value = continuation.value.clone().unwrap_or_default();
            rel_refs = continuation.refs.clone();
            rel_source = "inherited";
            if !continuation.found.is_empty() {
                rel_found = Some(continuation.found.clone());
            }
        }
        _ => {
            rel_value = "new".into();
            rel_refs = Vec::new();
            rel_source = "default";
        }
    }
    let approved = lineage.approval.as_ref().filter(|a| a.truthy());
    let unapproved = rel_value == "implements" && approved.is_none();
    let takes = if INHERITING.contains(&rel_value.as_str()) || unapproved {
        lineage.inherited.clone().unwrap_or_default()
    } else {
        Inherited::default()
    };
    let from_ids = takes.from.clone();
    let mut rel_detected: Option<Py> = None;
    if let Some(detected) = lineage.detected.as_ref().filter(|d| !d.refs.is_empty())
        && rel_source == "stated"
        && !INHERITING.contains(&rel_value.as_str())
        && !unapproved
    {
        // Honoured, and said: the record shows a continuation the caller states this is not.
        let mut shown = pyjson::dict([
            (
                "value",
                Py::str(
                    detected
                        .value
                        .clone()
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| "continues".into()),
                ),
            ),
            ("ref", strs(&detected.refs)),
        ]);
        if !detected.found.is_empty() {
            shown.set("found", strs(&detected.found));
        }
        shown.set("overridden", Py::Bool(true));
        rel_detected = Some(shown);
        let mut said_so = format!(
            "the record shows this continues {}",
            detected.refs.join(", ")
        );
        if !detected.found.is_empty() {
            said_so.push_str(&format!(" ({})", detected.found.join("; ")));
        }
        said_so.push_str(&format!(
            "; relation {} was stated, so nothing is inherited from it. That is recorded \
             (relation.detected, overridden)",
            repr(&rel_value)?
        ));
        warnings.push(said_so);
    }
    let what = if unapproved {
        "work this implements without an owner approval".to_owned()
    } else {
        format!("work this {rel_value}")
    };

    // One requirement field: stated, else the legacy word's, else unstated; then what the work
    // it continues required, which a lower value is raised to.
    let mut one = |name: &str,
                   stated: &Option<String>,
                   legacy_value: Option<&str>,
                   order: &[&str],
                   prior: &Option<String>|
     -> Result<Py, Stop> {
        let (mut value, mut source) = match (stated, legacy_value) {
            (Some(stated), _) => (stated.clone(), "stated"),
            (None, Some(legacy)) => (legacy.to_owned(), "compat"),
            (None, None) => ("unstated".to_owned(), "default"),
        };
        let mut from: Vec<String> = Vec::new();
        let mut raised_from: Option<Py> = None;
        if let Some(prior) = prior.as_deref().filter(|p| order.contains(p)) {
            if value == "unstated" {
                value = prior.to_owned();
                source = "inherited";
                from = from_ids.clone();
            } else if rank(order, &value) < rank(order, prior) {
                let said_how = if source == "compat" {
                    format!(
                        "the legacy difficulty {} reads as",
                        repr(difficulty.unwrap_or(""))?
                    )
                } else {
                    "stated".to_owned()
                };
                let recorded = if from_ids.is_empty() {
                    "recorded".to_owned()
                } else {
                    from_ids.join(", ")
                };
                warnings.push(format!(
                    "{name} {} ({said_how}) is lower than the {} of the {what} ({recorded}), so \
                     it is raised to {}. Work that continues another keeps what that work \
                     needed; state relation `new` if it does not continue it",
                    repr(&value)?,
                    repr(prior)?,
                    repr(prior)?
                ));
                raised_from = Some(pyjson::dict([
                    ("value", Py::str(&value)),
                    ("source", Py::str(source)),
                ]));
                value = prior.to_owned();
                source = "inherited";
                from = from_ids.clone();
            }
        }
        let mut got = pyjson::dict([
            ("value", Py::str(value)),
            ("source", Py::str(source)),
            ("from", strs(&from)),
        ]);
        if let Some(raised) = raised_from {
            got.set("raised_from", raised);
        }
        Ok(got)
    };
    let solution = one(
        "solution",
        &said.solution,
        legacy.and_then(|l| l.0),
        &SOLUTIONS,
        &takes.solution,
    )?;
    let reasoning = one(
        "reasoning",
        &said.reasoning,
        legacy.map(|l| l.1),
        &LEVELS,
        &takes.reasoning,
    )?;

    let scope_said = said.scope.as_deref().or(compat_scope(difficulty));
    let scope = match scope_said {
        Some(scope) => pyjson::dict([
            ("value", Py::str(scope)),
            (
                "source",
                Py::str(if said.scope.is_some() { "stated" } else { "compat" }),
            ),
        ]),
        None => pyjson::dict([("value", Py::str("unstated")), ("source", Py::str("default"))]),
    };
    let mut requires: Vec<String> = Vec::new();
    for r in &lineage.requires {
        if !requires.contains(r) {
            requires.push(r.clone());
        }
    }
    let took: Vec<(&str, String)> = [("solution", &solution), ("reasoning", &reasoning)]
        .into_iter()
        .filter(|(_, got)| got.get("source").and_then(Py::as_str) == Some("inherited"))
        .map(|(name, got)| {
            (
                name,
                got.get("value").and_then(Py::as_str).unwrap_or("").to_owned(),
            )
        })
        .collect();
    let kept = || -> Result<String, Stop> {
        let mut parts = Vec::new();
        for (name, value) in &took {
            parts.push(format!("{name} {}", repr(value)?));
        }
        Ok(parts.join(" and "))
    };
    if !took.is_empty() && rel_source == "inherited" {
        // Not stated by the caller, so said to it: what the record found this continues.
        let mut said_so = format!("the record shows this continues {}", rel_refs.join(", "));
        if let Some(found) = rel_found.as_ref().filter(|f| !f.is_empty()) {
            said_so.push_str(&format!(" ({})", found.join("; ")));
        }
        said_so.push_str(&format!(
            "; it keeps {} from that work. State relation `new` if it does not continue it",
            kept()?
        ));
        warnings.push(said_so);
    }
    if unapproved {
        let tail = if took.is_empty() {
            "it keeps whatever the work it names required (nothing was recorded for it)".to_owned()
        } else {
            format!(
                "this keeps {} from the work it names ({})",
                kept()?,
                from_ids.join(", ")
            )
        };
        warnings.push(format!(
            "`implements` takes its own requirements only when relation_ref names an owner \
             approval the record holds: an owner decision the owner answered, the owner's verdict \
             accepting the result, or a Turn the owner wrote (cite the owner's words). {} is none \
             of these, so {tail}",
            rel_refs.join(", ")
        ));
    }

    let mut rel = pyjson::dict([
        ("value", Py::str(std::mem::take(&mut rel_value))),
        ("ref", strs(&std::mem::take(&mut rel_refs))),
        ("source", Py::str(rel_source)),
    ]);
    if let Some(found) = rel_found {
        rel.set("found", strs(&found));
    }
    if rel.get("value").and_then(Py::as_str) == Some("implements")
        && let Some(approval) = approved
    {
        rel.set("approval", approval.clone());
    }
    if let Some(detected) = rel_detected {
        rel.set("detected", detected);
    }
    let req = pyjson::dict([
        ("solution", solution),
        ("reasoning", reasoning),
        ("relation", rel),
        (
            "exploratory",
            pyjson::dict([
                ("value", Py::Bool(said.exploratory == Some(true))),
                ("done_when", Py::opt_str(said.done_when.as_deref())),
                (
                    "source",
                    Py::str(if said.exploratory.is_some() {
                        "stated"
                    } else {
                        "default"
                    }),
                ),
            ]),
        ),
        ("scope", scope),
        ("requires", strs(&requires)),
    ]);
    Ok((req, warnings))
}

/// The suitability work needs (`requirements.need`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Need {
    pub level: String,
    pub open: bool,
    pub soft: bool,
    pub sources: Vec<String>,
}

fn once(items: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

/// `f"{value}"` of a source a requirement recorded: its text, or Python's `None`.
fn source_word(field: Option<&Py>) -> String {
    match field.and_then(|f| f.get("source")) {
        Some(Py::Str(source)) => source.clone(),
        Some(Py::None) | None => "None".into(),
        Some(other) => other.dumps(),
    }
}

/// `requirements.need(req, forced=forced, floors=floors)`: `forced` names what forces the need
/// whatever else is said; `floors` are `(source, tier)` pairs that can only raise it.
pub fn need(req: Option<&Py>, forced: &[&str], floors: &[(&str, Option<&str>)]) -> Need {
    let forced: Vec<String> = forced
        .iter()
        .filter(|f| !f.is_empty())
        .map(|f| (*f).to_owned())
        .collect();
    if !forced.is_empty() {
        return Need {
            level: "deep".into(),
            open: true,
            soft: false,
            sources: forced,
        };
    }
    let field = |name: &str| req.and_then(|r| r.get(name)).filter(|f| f.truthy());
    let (rea, sol) = (field("reasoning"), field("solution"));
    let rea_value = rea
        .and_then(|r| r.get("value"))
        .and_then(Py::as_str)
        .filter(|v| LEVELS.contains(v));
    let mut stated = rea_value.is_some();
    let mut level = rea_value.unwrap_or(SOFT_LEVEL).to_owned();
    let mut open = sol.and_then(|s| s.get("value")).and_then(Py::as_str) == Some("open");
    let mut sources: Vec<String> = Vec::new();
    if stated {
        sources.push(format!("reasoning:{}", source_word(rea)));
    }
    if open {
        sources.push(format!("solution:{}", source_word(sol)));
    }
    let floors: Vec<(&str, (&str, &str))> = floors
        .iter()
        .filter_map(|(source, tier)| Some((*source, tier_need((*tier)?)?)))
        .collect();
    // A legacy difficulty word yields to the floors, as it always did.
    let sol_source = sol.and_then(|s| s.get("source"));
    let legacy_only = stated
        && rea.and_then(|r| r.get("source")).and_then(Py::as_str) == Some("compat")
        && (matches!(sol_source, None | Some(Py::None))
            || matches!(
                sol_source.and_then(Py::as_str),
                Some("compat" | "default")
            ));
    if legacy_only && !floors.is_empty() {
        stated = false;
        open = false;
        sources.clear();
    }
    let level_rank = |level: &str| rank(&LEVELS, level).unwrap_or(0);
    if !stated && !floors.is_empty() {
        // Nothing stated the reasoning, so the floors are what is said: the strongest of them.
        let top = floors.iter().map(|(_, f)| level_rank(f.1)).max().unwrap_or(0);
        level = LEVELS[top].to_owned();
        for (source, floor) in &floors {
            if level_rank(floor.1) == top {
                sources.push((*source).to_owned());
            }
        }
        if floors.iter().any(|(_, f)| f.0 == "open") && !open {
            open = true;
            for (source, floor) in &floors {
                if floor.0 == "open" && !sources.iter().any(|s| s == source) {
                    sources.push((*source).to_owned());
                }
            }
        }
        return Need {
            level,
            open,
            soft: false,
            sources: once(sources),
        };
    }
    for (source, floor) in &floors {
        let raises_level = level_rank(floor.1) > level_rank(&level);
        let raises_open = floor.0 == "open" && !open;
        if raises_level {
            level = floor.1.to_owned();
        }
        if raises_open {
            open = true;
        }
        if raises_level || raises_open {
            sources.push((*source).to_owned());
        }
    }
    let soft = !stated && !open;
    Need {
        level,
        open,
        soft,
        sources: if soft {
            vec!["default".into()]
        } else {
            once(sources)
        },
    }
}

/// `requirements.tier_sources(need)`: the old `routing.tier_sources` words for what decided it.
pub fn tier_sources(need: &Need) -> Vec<String> {
    once(
        need.sources
            .iter()
            .map(|s| match s.split_once(':') {
                Some((_, "compat")) => "difficulty".to_owned(),
                Some((_, word @ ("inherited" | "stated" | "default"))) => word.to_owned(),
                Some(_) => s.clone(),
                None => s.clone(),
            })
            .collect(),
    )
}

/// `requirements.tier_of(need)`: the legacy tier a need corresponds to.
pub fn tier_of(need: &Need) -> &'static str {
    if need.open || need.level == "deep" {
        "frontier"
    } else if need.level == "light" {
        "economy"
    } else {
        "coding"
    }
}

/// `requirements.effort_floor(level)`.
pub fn effort_floor(level: &str) -> Option<&'static str> {
    Some(match level {
        "light" => "low",
        "substantial" => "medium",
        "deep" => "high",
        _ => return None,
    })
}

/// `requirements.demand(req)`: what a recorded requirement asks for, for inheritance.
pub fn demand(req: Option<&Py>) -> (Option<String>, Option<String>) {
    let value = |name: &str, order: &[&str]| {
        req.and_then(|r| r.get(name))
            .filter(|f| f.truthy())
            .and_then(|f| f.get("value"))
            .and_then(Py::as_str)
            .filter(|v| order.contains(v))
            .map(str::to_owned)
    };
    (value("solution", &SOLUTIONS), value("reasoning", &LEVELS))
}

/// `requirements.strongest(demands)`: the most demanding of several, field by field.
pub fn strongest(demands: &[(Option<String>, Option<String>)]) -> (Option<String>, Option<String>) {
    // `max(.., key=rank)`: the first of the greatest.
    let top = |order: &[&str], values: Vec<&String>| -> Option<String> {
        values
            .into_iter()
            .fold(None::<&String>, |best, v| match best {
                Some(b) if rank(order, b) >= rank(order, v) => Some(b),
                _ => Some(v),
            })
            .cloned()
    };
    (
        top(&SOLUTIONS, demands.iter().filter_map(|d| d.0.as_ref()).collect()),
        top(&LEVELS, demands.iter().filter_map(|d| d.1.as_ref()).collect()),
    )
}

/// `requirements.from_routing(routing)`: the requirements an older record implies, from its
/// `routing` fields (`difficulty`, `inherited_tier`), or what it recorded itself. `None` when it
/// implies nothing.
pub fn from_routing(routing: Option<&Py>) -> Option<Py> {
    let routing = routing.filter(|r| r.truthy())?;
    if let Some(recorded @ Py::Dict(_)) = routing.get("requirements") {
        return Some(recorded.clone());
    }
    let difficulty = routing.get("difficulty").and_then(Py::as_str);
    let legacy = compat(difficulty);
    let inherited = routing
        .get("inherited_tier")
        .and_then(Py::as_str)
        .and_then(tier_need);
    let (pick, source, from): ((Option<&str>, &str), &str, Py) = match (legacy, inherited) {
        (Some(legacy), _) => (legacy, "compat", Py::List(Vec::new())),
        (None, Some(inherited)) => (
            (Some(inherited.0), inherited.1),
            "inherited",
            match routing.get("inherited_from") {
                Some(Py::List(ids)) => Py::List(ids.clone()),
                _ => Py::List(Vec::new()),
            },
        ),
        (None, None) => return None,
    };
    let one = |value: Option<&str>| match value {
        Some(value) => pyjson::dict([
            ("value", Py::str(value)),
            ("source", Py::str(source)),
            ("from", from.clone()),
        ]),
        None => pyjson::dict([
            ("value", Py::str("unstated")),
            ("source", Py::str("default")),
            ("from", Py::List(Vec::new())),
        ]),
    };
    let scope = legacy.and_then(|_| compat_scope(difficulty));
    Some(pyjson::dict([
        ("solution", one(pick.0)),
        ("reasoning", one(Some(pick.1))),
        (
            "relation",
            pyjson::dict([
                ("value", Py::str("new")),
                ("ref", Py::List(Vec::new())),
                ("source", Py::str("default")),
            ]),
        ),
        (
            "exploratory",
            pyjson::dict([
                ("value", Py::Bool(false)),
                ("done_when", Py::None),
                ("source", Py::str("default")),
            ]),
        ),
        (
            "scope",
            match scope {
                Some(scope) => {
                    pyjson::dict([("value", Py::str(scope)), ("source", Py::str("compat"))])
                }
                None => pyjson::dict([
                    ("value", Py::str("unstated")),
                    ("source", Py::str("default")),
                ]),
            },
        ),
        ("requires", Py::List(Vec::new())),
    ]))
}
