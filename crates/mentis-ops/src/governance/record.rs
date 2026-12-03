//! Durable record surfaces shared by `/api/provenance` and entry detail.

use mentis_record::{Flow, Param, ReadScope};

use crate::pyjson::{Py, dict, loads};
use crate::window::collections::PyRow;
use crate::window::reads::{number, text};
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest, act_columns};

use super::answer;
use super::records::{Entry, Records};

const DEFINITION: &str = "SELECT body FROM entry WHERE family='definition' AND def_name=?1 \
    AND def_version=?2 ORDER BY seq LIMIT 1";
const CURRENT_DEFINITION: &str = "SELECT body FROM entry WHERE family='definition' AND def_name=?1 \
    ORDER BY def_version DESC, seq DESC LIMIT 1";
macro_rules! operational_sql {
    ($where:literal, $order:literal) => {
        concat!(
            "SELECT ",
            act_columns!(),
            " FROM operational ",
            $where,
            " ORDER BY seq ",
            $order
        )
    };
}
const OP_ALL_ASC: &str = operational_sql!("", "ASC");
const OP_ALL_DESC: &str = operational_sql!("", "DESC");
const OP_CONVERSATION_ASC: &str = operational_sql!("WHERE conversation=?1", "ASC");
const OP_CONVERSATION_DESC: &str = operational_sql!("WHERE conversation=?1", "DESC");
const OP_TURN_ASC: &str = operational_sql!("WHERE turn=?1", "ASC");
const OP_TURN_DESC: &str = operational_sql!("WHERE turn=?1", "DESC");
const OP_ACTOR_ASC: &str = operational_sql!("WHERE actor=?1", "ASC");
const OP_ACTOR_DESC: &str = operational_sql!("WHERE actor=?1", "DESC");
const OP_ACT_ASC: &str = operational_sql!("WHERE act=?1", "ASC");
const OP_ACT_DESC: &str = operational_sql!("WHERE act=?1", "DESC");
const TOPICS_IN: &str =
    "SELECT id, link_from FROM entry WHERE link_relation='topic-of' AND link_to=?1 ORDER BY seq";

pub const STATEMENTS: &[&str] = &[
    DEFINITION,
    CURRENT_DEFINITION,
    OP_ALL_ASC,
    OP_ALL_DESC,
    OP_CONVERSATION_ASC,
    OP_CONVERSATION_DESC,
    OP_TURN_ASC,
    OP_TURN_DESC,
    OP_ACTOR_ASC,
    OP_ACTOR_DESC,
    OP_ACT_ASC,
    OP_ACT_DESC,
    TOPICS_IN,
];

#[derive(Clone, Debug, Default)]
pub struct ProvenanceArgs {
    pub entry: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Provenance;

#[derive(Clone, Debug, Default)]
pub struct NeighborhoodArgs {
    pub entry: Option<String>,
    pub closure: bool,
    pub bound: i128,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Neighborhood;

#[derive(Clone)]
pub struct WhoArgs {
    pub participant: String,
    pub window: std::sync::Arc<crate::window::Window>,
    pub working: crate::working::WorkingArgs,
    pub working_unavailable: bool,
    pub runtimes_known: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Who;

#[derive(Clone, Debug, Default)]
pub struct OperationalArgs {
    pub conversation: Option<String>,
    pub actor: Option<String>,
    pub turn: Option<String>,
    pub act: Option<String>,
    pub newest: bool,
    pub limit: i128,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Operational;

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

impl ReadOp for Neighborhood {
    type Args = NeighborhoodArgs;
    type Row = PyRow;

    const NAME: &'static str = "record-neighborhood";
    const BUDGET: Budget = Budget { statements: 10_000 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<NeighborhoodArgs>,
    ) -> Result<ReadAnswer<PyRow>, OpError> {
        let as_of = scope.position();
        let mut rec = Records::new(scope);
        let entry = request.args.entry.as_deref();
        let value = if request.args.closure {
            closure(&mut rec, entry, request.args.bound)?
        } else {
            neighborhood(&mut rec, entry, request.args.bound)?
        };
        Ok(answer(as_of, value))
    }
}

impl ReadOp for Who {
    type Args = WhoArgs;
    type Row = PyRow;

    const NAME: &'static str = "record-who";
    const BUDGET: Budget = Budget {
        statements: u32::MAX,
    };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<WhoArgs>,
    ) -> Result<ReadAnswer<PyRow>, OpError> {
        let as_of = scope.position();
        let value = who(scope, &request.args)?;
        Ok(answer(as_of, value))
    }
}

impl ReadOp for Operational {
    type Args = OperationalArgs;
    type Row = PyRow;

    const NAME: &'static str = "record-operational";
    const BUDGET: Budget = Budget {
        statements: u32::MAX,
    };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<OperationalArgs>,
    ) -> Result<ReadAnswer<PyRow>, OpError> {
        let as_of = scope.position();
        let value = operational(scope, &request.args)?;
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
    let summary = fields
        .iter()
        .find_map(|field| {
            let name = field.as_str()?;
            let value = body.get(name)?.as_str()?;
            (!value.trim().is_empty()).then(|| Py::str(value))
        })
        .unwrap_or(Py::None);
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
        None => rec.of_relation("produced")?,
    };
    if made_by.is_empty() {
        return Ok(dict([
            ("entry", shown_id),
            ("product", product),
            ("produced_by", Py::List(Vec::new())),
            (
                "why_not",
                Py::str("no act claims to have produced this, so nothing here says anything did"),
            ),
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
                rec.act(cause)
                    .ok()
                    .flatten()
                    .and_then(|held| held.act.turn.clone())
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
            (
                "caused_by",
                Py::List(chain.into_iter().map(Py::Str).collect()),
            ),
        ]));
    }
    Ok(dict([
        ("entry", shown_id),
        ("product", product),
        ("produced_by", Py::List(rows)),
    ]))
}

fn current_inverse(rec: &mut Records<'_>, relation: Option<&str>) -> Result<Py, OpError> {
    let Some(relation) = relation.filter(|value| !value.is_empty()) else {
        return Ok(Py::None);
    };
    let mut inverse = Py::None;
    rec.scope
        .query(CURRENT_DEFINITION, &[Param::Text(relation)], &mut |row| {
            if let Some(body) = text(row, 0)?.as_deref().and_then(loads) {
                inverse = body.get("inverse").cloned().unwrap_or(Py::None);
            }
            Ok(Flow::Stop)
        })?;
    Ok(inverse)
}

fn edge(rec: &mut Records<'_>, link: &Entry, direction: &str, other: &str) -> Result<Py, OpError> {
    let mut meaning = Py::None;
    if let (Some(relation), Some(version)) = (link.kind.as_deref(), link.version) {
        rec.scope.query(
            DEFINITION,
            &[Param::Text(relation), Param::Integer(version)],
            &mut |row| {
                if let Some(body) = text(row, 0)?.as_deref().and_then(loads) {
                    meaning = body.get("meaning").cloned().unwrap_or(Py::None);
                }
                Ok(Flow::Stop)
            },
        )?;
    }
    let reason = link.field("reason")?;
    let inverse = current_inverse(rec, link.kind.as_deref())?;
    Ok(dict([
        ("link", Py::str(&link.id)),
        (
            "relation",
            Py::opt_str(link.kind.as_deref().or(link.relation.as_deref())),
        ),
        ("inverse", inverse),
        ("meaning", meaning),
        ("direction", Py::str(direction)),
        ("reason", reason),
        ("asserted_by", Py::opt_str(link.attributed_to.as_deref())),
        ("at", link.at.clone()),
        ("other", Py::str(other)),
        ("relation_version", link.version.map_or(Py::None, Py::int)),
    ]))
}

fn unreadable(id: &str) -> Py {
    dict([
        ("entry", Py::str(id)),
        ("kind", Py::None),
        ("family", Py::None),
        ("summary", Py::None),
        ("meaning", Py::None),
        ("fields", Py::List(Vec::new())),
        ("body", Py::Dict(Vec::new())),
        ("unreadable", Py::Bool(true)),
    ])
}

fn neighborhood(rec: &mut Records<'_>, id: Option<&str>, limit: i128) -> Result<Py, OpError> {
    let shown_id = id.map_or(Py::None, Py::str);
    let id = id.unwrap_or_default();
    let focus = describe(rec, id)?;
    if focus == Py::None {
        return Ok(dict([
            ("entry", shown_id),
            ("focus", Py::None),
            ("semantic", Py::List(Vec::new())),
            ("produced_by", Py::List(Vec::new())),
            ("produced", Py::List(Vec::new())),
            ("neighbours", Py::Dict(Vec::new())),
            ("omitted", Py::int(0)),
            ("why_not", Py::str("this brain cannot read that entry")),
        ]));
    }
    let incoming = rec.links_to(id)?;
    let outgoing = rec.links_from(id)?;
    let total = incoming.len() + outgoing.len();
    let mut semantic = Vec::new();
    let mut made_by = Vec::new();
    let mut made = Vec::new();
    let mut omitted = 0usize;
    for (links, direction) in [(incoming, "in"), (outgoing, "out")] {
        for link in links.iter() {
            if link.source() == link.target() {
                continue;
            }
            let other = if direction == "in" {
                link.source()
            } else {
                link.target()
            };
            let row = edge(rec, link, direction, other)?;
            if link.relation.as_deref() == Some("produced") {
                if direction == "in" {
                    made_by.push(row);
                } else {
                    made.push(row);
                }
            } else if (semantic.len() as i128) >= limit {
                omitted += 1;
            } else {
                semantic.push(row);
            }
        }
    }
    let mut wanted: Vec<String> = semantic
        .iter()
        .filter_map(|row| {
            row.get("other")
                .and_then(Py::as_str)
                .filter(|id| id.starts_with("ent-"))
                .map(str::to_owned)
        })
        .collect();
    let mut seen = std::collections::HashSet::new();
    wanted.retain(|id| seen.insert(id.clone()));
    let mut neighbours = Vec::new();
    for other in wanted {
        let seen = describe(rec, &other)?;
        neighbours.push((
            other.clone(),
            if seen == Py::None {
                unreadable(&other)
            } else {
                seen
            },
        ));
    }
    let semantic_count = semantic.len();
    let provenance_count = made_by.len();
    Ok(dict([
        ("entry", Py::str(id)),
        ("focus", focus),
        ("semantic", Py::List(semantic)),
        ("produced_by", Py::List(made_by)),
        ("produced", Py::List(made)),
        ("neighbours", Py::Dict(neighbours)),
        ("omitted", Py::int(omitted as i64)),
        (
            "counts",
            dict([
                ("semantic", Py::int(semantic_count as i64)),
                ("provenance", Py::int(provenance_count as i64)),
                ("total_links", Py::int(total as i64)),
            ]),
        ),
    ]))
}

fn with_distance(value: Py, distance: usize) -> Py {
    match value {
        Py::Dict(mut fields) => {
            fields.push(("distance".to_owned(), Py::int(distance as i64)));
            Py::Dict(fields)
        }
        other => other,
    }
}

fn closure(rec: &mut Records<'_>, id: Option<&str>, cap: i128) -> Result<Py, OpError> {
    use std::collections::HashSet;
    let shown_id = id.map_or(Py::None, Py::str);
    let id = id.unwrap_or_default();
    let focus = describe(rec, id)?;
    if focus == Py::None {
        return Ok(dict([
            ("entry", shown_id),
            ("focus", Py::None),
            ("nodes", Py::Dict(Vec::new())),
            ("edges", Py::List(Vec::new())),
            ("exhausted", Py::Bool(true)),
            ("omitted", Py::int(0)),
            ("why_not", Py::str("this brain cannot read that entry")),
        ]));
    }
    let mut nodes = vec![(id.to_owned(), with_distance(focus.clone(), 0))];
    let mut known: HashSet<String> = [id.to_owned()].into_iter().collect();
    let mut seen_links = HashSet::new();
    let mut frontier = vec![id.to_owned()];
    let mut edges = Vec::new();
    let mut distance = 0usize;
    let mut omitted = 0usize;
    while !frontier.is_empty() {
        distance += 1;
        let mut next = Vec::new();
        for here in frontier {
            let incoming = rec.links_to(&here)?;
            let outgoing = rec.links_from(&here)?;
            for (links, direction) in [(incoming, "in"), (outgoing, "out")] {
                for link in links.iter() {
                    if link.source() == link.target()
                        || link.relation.as_deref() == Some("produced")
                    {
                        continue;
                    }
                    let other = if direction == "in" {
                        link.source()
                    } else {
                        link.target()
                    };
                    if !other.starts_with("ent-") || !seen_links.insert(link.id.clone()) {
                        continue;
                    }
                    let mut row = edge(rec, link, direction, other)?;
                    if let Py::Dict(fields) = &mut row {
                        fields.push(("from".to_owned(), Py::str(&here)));
                    }
                    edges.push(row);
                    if known.contains(other) {
                        continue;
                    }
                    if (nodes.len() as i128) >= cap {
                        omitted += 1;
                        continue;
                    }
                    let seen = describe(rec, other)?;
                    let shown = if seen == Py::None {
                        unreadable(other)
                    } else {
                        seen
                    };
                    known.insert(other.to_owned());
                    nodes.push((other.to_owned(), with_distance(shown, distance)));
                    next.push(other.to_owned());
                }
            }
        }
        frontier = next;
    }
    let reach = nodes
        .iter()
        .filter_map(|(_, node)| match node.get("distance") {
            Some(Py::Int(value)) => value.parse::<i64>().ok(),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    Ok(dict([
        ("entry", Py::str(id)),
        ("focus", focus),
        ("nodes", Py::Dict(nodes)),
        ("edges", Py::List(edges)),
        ("exhausted", Py::Bool(omitted == 0)),
        ("omitted", Py::int(omitted as i64)),
        ("reach", Py::int(reach)),
    ]))
}

fn who(scope: &mut dyn ReadScope, args: &WhoArgs) -> Result<Py, OpError> {
    let id = args.participant.as_str();
    let resolved = match crate::resolve::read_one(scope, id) {
        Ok(row) => row,
        Err(OpError::NotFound { .. }) => {
            return Ok(dict([
                ("ref", Py::str(id)),
                ("known", Py::Bool(false)),
                (
                    "why_not",
                    Py::str("this corpus holds no entry with that reference"),
                ),
            ]));
        }
        Err(error) => return Err(error),
    };
    let encoded = serde_json::to_string(&resolved)
        .map_err(|_| crate::stored::python_says("a resolved name this cannot encode"))?;
    let Py::Dict(base) = loads(&encoded)
        .ok_or_else(|| crate::stored::python_says("a resolved name this cannot read"))?
    else {
        unreachable!("a resolved value is an object")
    };
    let mut out = Vec::with_capacity(base.len() + 10);
    for (at, (key, value)) in base.into_iter().enumerate() {
        out.push((key, value));
        if at == 0 {
            out.push(("known".to_owned(), Py::Bool(true)));
        }
    }

    // Surface.history(participant=pid, limit=60): use the native history reader itself so alias,
    // erasure marking, ordering and the indexed actor scope cannot drift from that surface.
    let history = crate::history::History.read(
        scope,
        &ReadRequest {
            args: crate::history::HistoryArgs {
                participant: Some(id.to_owned()),
                ..Default::default()
            },
            cursor: None,
            limit: Some(60),
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(30),
        },
    )?;
    let page = history
        .rows
        .into_iter()
        .next()
        .ok_or_else(|| crate::stored::python_says("history returned no page"))?;
    let mut runtimes = Vec::new();
    let mut models = Vec::new();
    let mut recent = Vec::new();
    for act in page.acts.iter().filter(|act| {
        act.execution.as_deref().is_some_and(|execution| !execution.is_empty())
    }) {
        if let Some(runtime) = act.runtime.as_ref().filter(|runtime| !runtime.is_empty())
            && !runtimes.contains(runtime)
        {
            runtimes.push(runtime.clone());
        }
        if let Some(detail) = loads(act.detail.text())
            && let Some(model) = detail.get("observed_model").and_then(Py::as_str)
            && !model.is_empty()
            && !models.iter().any(|held| held == model)
        {
            models.push(model.to_owned());
        }
        if recent.len() < 6 {
            let encoded = serde_json::to_string(act)
                .map_err(|_| crate::stored::python_says("a history row this cannot encode"))?;
            recent.push(
                loads(&encoded)
                    .ok_or_else(|| crate::stored::python_says("a history row this cannot read"))?,
            );
        }
    }

    let mut open_runs = Vec::new();
    if let Ok(view) = crate::working::working(scope, &args.working, 0)
        && let Some(rows) = view.get("open").and_then(Py::as_list)
    {
        for row in rows {
            if row.get("actor").and_then(Py::as_str) != Some(id) {
                continue;
            }
            let mut shown = Vec::new();
            for key in [
                "run",
                "instance",
                "runtime",
                "state",
                "words",
                "at",
                "source",
                "held_here",
                "conversation",
                "turn",
            ] {
                shown.push((key.to_owned(), row.get(key).cloned().unwrap_or(Py::None)));
            }
            let mut shown = Py::Dict(shown);
            if args.working_unavailable {
                shown.set("state", Py::str("unknown"));
                shown.set(
                    "words",
                    Py::str("execution open; what this process holds could not be asked (AttributeError: 'NoneType' object has no attribute 'agents_runs')"),
                );
                shown.set("source", Py::str("unknown"));
                shown.set("held_here", Py::Bool(false));
            }
            open_runs.push(shown);
        }
    }
    let live = open_runs
        .iter()
        .filter_map(|row| {
            row.get("held_here").filter(|value| value.truthy())?;
            row.get("instance").cloned()
        })
        .collect();
    out.push(("working_now".to_owned(), Py::List(live)));
    out.push(("open_runs".to_owned(), Py::List(open_runs)));
    out.push((
        "runtimes_observed".to_owned(),
        Py::List(runtimes.into_iter().map(Py::Str).collect()),
    ));
    out.push((
        "models_observed".to_owned(),
        Py::List(models.into_iter().map(Py::Str).collect()),
    ));

    let now = crate::lists::participants_now(scope)?;
    let rows = now
        .into_iter()
        .filter_map(|(participant, body)| {
            (participant == id).then(|| {
                (
                    participant,
                    body.get("alias").cloned().unwrap_or(Py::None),
                    body.get("about").cloned().unwrap_or(Py::None),
                )
            })
        })
        .collect::<Vec<_>>();
    if !rows.is_empty() {
        let profile = crate::lists::api_participants(scope, Some(&args.window), rows, 1)?;
        if let Some(row) = profile
            .get("participants")
            .and_then(Py::as_list)
            .and_then(|rows| rows.first())
        {
            for key in [
                "avatar",
                "runtime",
                "default_runtime",
                "runtime_mode",
                "runtime_declaration",
                "designated_persona",
            ] {
                if let Some(value) = row.get(key) {
                    out.push((key.to_owned(), value.clone()));
                }
            }
        }
    }
    out.push((
        "runtimes_known".to_owned(),
        Py::List(args.runtimes_known.iter().cloned().map(Py::Str).collect()),
    ));
    out.push(("recent".to_owned(), Py::List(recent)));
    out.push(("acts_seen".to_owned(), Py::int(page.acts.len() as i64)));
    Ok(Py::Dict(out))
}

fn operational(scope: &mut dyn ReadScope, args: &OperationalArgs) -> Result<Py, OpError> {
    let (statement, param) = if let Some(value) = args.conversation.as_deref() {
        (
            if args.newest {
                OP_CONVERSATION_DESC
            } else {
                OP_CONVERSATION_ASC
            },
            Some(value),
        )
    } else if let Some(value) = args.turn.as_deref() {
        (
            if args.newest {
                OP_TURN_DESC
            } else {
                OP_TURN_ASC
            },
            Some(value),
        )
    } else if let Some(value) = args.actor.as_deref() {
        (
            if args.newest {
                OP_ACTOR_DESC
            } else {
                OP_ACTOR_ASC
            },
            Some(value),
        )
    } else if let Some(value) = args.act.as_deref() {
        (
            if args.newest { OP_ACT_DESC } else { OP_ACT_ASC },
            Some(value),
        )
    } else {
        (if args.newest { OP_ALL_DESC } else { OP_ALL_ASC }, None)
    };
    let params = param.map_or_else(Vec::new, |value| vec![Param::Text(value)]);
    let mut acts: Vec<Py> = Vec::new();
    let mut bad_json = false;
    scope.query(statement, &params, &mut |row| {
        let same = |at, wanted: Option<&String>| -> Result<bool, mentis_record::RecordError> {
            match wanted {
                Some(wanted) => Ok(text(row, at)?.as_deref() == Some(wanted)),
                None => Ok(true),
            }
        };
        if !same(4, args.conversation.as_ref())?
            || !same(3, args.actor.as_ref())?
            || !same(5, args.turn.as_ref())?
            || !same(1, args.act.as_ref())?
        {
            return Ok(Flow::Continue);
        }
        if args.limit > 0 && (acts.len() as i128) >= args.limit {
            return Ok(Flow::Stop);
        }
        let Some(about) = text(row, 10)?.as_deref().and_then(loads) else {
            bad_json = true;
            return Ok(Flow::Stop);
        };
        let Some(detail) = text(row, 11)?.as_deref().and_then(loads) else {
            bad_json = true;
            return Ok(Flow::Stop);
        };
        acts.push(dict([
            ("id", Py::opt_str(text(row, 0)?.as_deref())),
            ("at", number(row, 2)?),
            ("actor", Py::opt_str(text(row, 3)?.as_deref())),
            ("act", Py::opt_str(text(row, 1)?.as_deref())),
            ("conversation", Py::opt_str(text(row, 4)?.as_deref())),
            ("turn", Py::opt_str(text(row, 5)?.as_deref())),
            ("execution", Py::opt_str(text(row, 6)?.as_deref())),
            ("runtime", Py::opt_str(text(row, 7)?.as_deref())),
            ("because", Py::opt_str(text(row, 8)?.as_deref())),
            ("caused_by", Py::opt_str(text(row, 9)?.as_deref())),
            ("about", about),
            ("detail", detail),
        ]));
        Ok(Flow::Continue)
    })?;
    if bad_json {
        return Err(crate::stored::python_says(
            "an operational act this cannot read",
        ));
    }

    let mut rec = Records::new(scope);
    let mut topic_order = Vec::new();
    if let Some(conversation) = args.conversation.as_deref() {
        rec.scope
            .query(TOPICS_IN, &[Param::Text(conversation)], &mut |row| {
                if let (Some(link), Some(topic)) = (text(row, 0)?, text(row, 1)?) {
                    topic_order.push((link, topic));
                }
                Ok(Flow::Continue)
            })?;
        let links: Vec<String> = topic_order.iter().map(|(link, _)| link.clone()).collect();
        rec.stand(&links)?;
        topic_order.retain(|(link, _)| rec.stands(link).is_ok_and(|s| s.superseded_by.is_empty()));
    }
    let has_named_turn = acts
        .iter()
        .any(|act| act.get("turn").and_then(Py::as_str).is_some_and(|turn| !turn.is_empty()));
    for act in &mut acts {
        let id = act
            .get("id")
            .and_then(Py::as_str)
            .unwrap_or_default()
            .to_owned();
        let mut produced = Vec::new();
        for link in rec.from_by("produced", &id)? {
            let mut product = describe(&mut rec, link.target())?;
            if product == Py::None {
                product = unreadable(link.target());
            }
            product.set("why", link.field("reason")?);
            produced.push(product);
        }
        produced.sort_by(|a, b| {
            let at = |v: &Py| v.get("at").map(crate::window::reads::as_f64).unwrap_or(0.0);
            at(a).total_cmp(&at(b)).then_with(|| {
                a.get("entry")
                    .and_then(Py::as_str)
                    .cmp(&b.get("entry").and_then(Py::as_str))
            })
        });
        act.set("produced", Py::List(produced));
        if !has_named_turn {
            continue;
        }
        let Some(turn) = act.get("turn").and_then(Py::as_str).map(str::to_owned) else {
            act.set("turn_number", Py::None);
            act.set("turn_root", Py::None);
            if args.conversation.is_some() {
                act.set("turn_topics", Py::List(Vec::new()));
            }
            continue;
        };
        let home = rec.conversation_of(&turn)?;
        act.set("turn_number", rec.turn_number(&turn)?);
        let root = match home.as_deref() {
            Some(home) => Py::str(crate::turn_parts::thread_root_of(rec.scope, &turn, home)?),
            None => Py::None,
        };
        act.set("turn_root", root);
        if args.conversation.is_some() {
            let filings = rec.from_by("about-topic", &turn)?;
            let mut topics = Vec::new();
            for (_, topic) in &topic_order {
                for filing in &filings {
                    if filing.target() == topic
                        && rec.stands(&filing.id)?.superseded_by.is_empty()
                        && !topics.contains(topic)
                    {
                        topics.push(topic.clone());
                    }
                }
            }
            act.set(
                "turn_topics",
                Py::List(topics.into_iter().map(Py::Str).collect()),
            );
        }
    }
    Ok(dict([("operational", Py::List(acts))]))
}
