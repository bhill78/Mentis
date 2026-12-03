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
const CURRENT_DEFINITION: &str = "SELECT body, def_version FROM entry WHERE family='definition' AND def_name=?1 \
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
// Naming the complete INTEGER PRIMARY KEY range makes SQLite walk the rowid index instead of
// choosing a whole-table scan. It excludes nothing: every SQLite INTEGER is in this range, and
// `seq` is the table's non-null INTEGER PRIMARY KEY.
const OP_ALL_ASC: &str = operational_sql!("WHERE seq>=-9223372036854775808", "ASC");
const OP_ALL_DESC: &str = operational_sql!("WHERE seq>=-9223372036854775808", "DESC");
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

#[derive(Clone, Debug)]
pub struct EntryArgs {
    pub entry: String,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct EntryDetail;

#[derive(Clone, Copy, Debug, Default)]
pub struct EntryActivities;

impl ReadOp for Provenance {
    type Args = ProvenanceArgs;
    type Row = PyRow;

    const NAME: &'static str = "record-provenance";
    const BUDGET: Budget = Budget { statements: 10_000 };
    const READS_ERASED: bool = true;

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
    const READS_ERASED: bool = true;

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
    const READS_ERASED: bool = true;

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
    const READS_ERASED: bool = true;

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

impl ReadOp for EntryDetail {
    type Args = EntryArgs;
    type Row = PyRow;

    const NAME: &'static str = "record-entry";
    const BUDGET: Budget = Budget {
        statements: u32::MAX,
    };
    const READS_ERASED: bool = true;

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<EntryArgs>,
    ) -> Result<ReadAnswer<PyRow>, OpError> {
        let as_of = scope.position();
        let mut rec = Records::new(scope);
        let value = entry_detail(&mut rec, &request.args.entry)?;
        Ok(answer(as_of, value))
    }
}

impl ReadOp for EntryActivities {
    type Args = EntryArgs;
    type Row = PyRow;

    const NAME: &'static str = "record-entry-activities";
    const BUDGET: Budget = Budget {
        statements: u32::MAX,
    };
    const READS_ERASED: bool = true;

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<EntryArgs>,
    ) -> Result<ReadAnswer<PyRow>, OpError> {
        let as_of = scope.position();
        let value = entry_activities(scope, &request.args.entry)?;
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

fn strings(ids: impl IntoIterator<Item = String>) -> Py {
    Py::List(ids.into_iter().map(Py::Str).collect())
}

fn proposed_supersessions(rec: &mut Records<'_>, id: &str) -> Result<Py, OpError> {
    let Some(relation) = rec.vocabulary()?.proposal_relation()? else {
        return Ok(Py::None);
    };
    let mut sides = Vec::new();
    for (links, incoming) in [
        (rec.to_by(&relation, id)?, true),
        (rec.from_by(&relation, id)?, false),
    ] {
        let mut kept = Vec::new();
        let mut withdrawn = 0usize;
        for link in links {
            if rec.stands(&link.id)?.superseded_by.is_empty() {
                kept.push(link);
            } else {
                withdrawn += 1;
            }
        }
        kept.sort_by(|a, b| b.recorded_at.total_cmp(&a.recorded_at));
        let total = kept.len();
        let mut items = Vec::new();
        for link in kept.into_iter().take(50) {
            let other = if incoming { link.source() } else { link.target() };
            let (kind, summary) = super::facts::kind_and_words(rec, other)?;
            let standing = rec.stands(other)?;
            let state = crate::vocabulary::standing_state(&standing);
            items.push(dict([
                ("entry", Py::str(other)),
                ("link", Py::str(&link.id)),
                ("reason", link.field("reason")?),
                ("attributed_to", Py::opt_str(link.attributed_to.as_deref())),
                ("written_by", Py::opt_str(link.written_by.as_deref())),
                ("at", link.at.clone()),
                ("kind", Py::opt_str(kind.as_deref())),
                ("summary", Py::opt_str(summary.as_deref())),
                ("by_alias", rec.shown_alias(link.attributed_to.as_deref())?),
                ("stands", Py::Bool(standing.stands)),
                ("state", Py::str(state)),
            ]));
        }
        sides.push(dict([
            ("items", Py::List(items)),
            ("total", Py::int(total)),
            ("omitted", Py::int(total.saturating_sub(50))),
            ("withdrawn", Py::int(withdrawn)),
        ]));
    }
    Ok(dict([
        ("entry", Py::str(id)),
        ("relation", Py::str(&relation)),
        ("successors", sides.remove(0)),
        ("predecessors", sides.remove(0)),
        (
            "confers",
            Py::str(
                "nothing. Every predecessor named here stands exactly as it stood; only an owner establishing a successor replaces anything, and that writes its own link.",
            ),
        ),
    ]))
}

fn versions_view(rec: &mut Records<'_>, entry: &Entry) -> Result<(Py, Py), OpError> {
    if !entry.is_node() {
        return Ok((
            dict([
                ("entry", Py::str(&entry.id)),
                ("versions", Py::List(Vec::new())),
                ("current", Py::None),
                ("deleted", Py::None),
            ]),
            Py::None,
        ));
    }
    let asked = mentis_record::Id(entry.id.clone());
    let root = mentis_rules::history_of(rec.scope, &asked)?
        .into_iter()
        .next()
        .unwrap_or_else(|| entry.id.clone());
    let root = mentis_record::Id(root);
    let lines = mentis_rules::lines_of(rec.scope, std::slice::from_ref(&root))?;
    let Some(line) = lines.get(&root) else {
        return Err(crate::stored::python_says("an entry's version line this cannot read"));
    };
    let relation = rec.vocabulary()?.superseding_relation()?;
    let mut rows = Vec::new();
    for (at, version) in line.versions.iter().enumerate() {
        let held = rec
            .entry(&version.id)?
            .ok_or_else(|| crate::stored::python_says("a version this cannot read"))?;
        let because = if at == 0 {
            Py::None
        } else {
            let older = &line.versions[at - 1].id;
            rec.from_by(&relation, &held.id)?
                .into_iter()
                .find(|link| link.target() == older)
                .map(|link| link.field("reason"))
                .transpose()?
                .unwrap_or(Py::None)
        };
        rows.push(dict([
            ("entry", Py::str(&held.id)),
            ("version", Py::int(at + 1)),
            ("body", held.body.clone()),
            ("at", held.at.clone()),
            ("by", Py::opt_str(held.attributed_to.as_deref())),
            ("by_alias", rec.alias_or_none(held.attributed_to.as_deref())?),
            ("written_by", Py::opt_str(held.written_by.as_deref())),
            ("because", because),
            (
                "current",
                Py::Bool(at + 1 == line.versions.len() && line.deletion.is_none()),
            ),
        ]));
    }
    let deleted = match &line.deletion {
        None => Py::None,
        Some(deletion) => {
            let held = rec
                .entry(&deletion.id)?
                .ok_or_else(|| crate::stored::python_says("a deletion this cannot read"))?;
            dict([
                ("record", Py::str(&held.id)),
                ("at", held.at.clone()),
                ("by", Py::opt_str(held.attributed_to.as_deref())),
                ("by_alias", rec.alias_or_none(held.attributed_to.as_deref())?),
                (
                    "because",
                    held.get("reason")?
                        .filter(|reason| reason.truthy())
                        .cloned()
                        .unwrap_or(Py::None),
                ),
            ])
        }
    };
    let presented_deleted = match &line.deletion {
        None => Py::None,
        Some(deletion) => {
            let held = rec
                .entry(&deletion.id)?
                .ok_or_else(|| crate::stored::python_says("a deletion this cannot read"))?;
            dict([
                ("record", Py::str(&held.id)),
                ("at", held.at.clone()),
                ("by", Py::opt_str(held.attributed_to.as_deref())),
                (
                    "because",
                    held.get("reason")?
                        .filter(|reason| reason.truthy())
                        .cloned()
                        .unwrap_or(Py::None),
                ),
            ])
        }
    };
    let current = line
        .versions
        .last()
        .map_or(Py::None, |entry| Py::str(&entry.id));
    Ok((
        dict([
            ("entry", Py::str(&entry.id)),
            ("versions", Py::List(rows)),
            ("current", current),
            ("deleted", deleted),
        ]),
        presented_deleted,
    ))
}

const NOT_EDITABLE: &[&str] = &[
    "conversation", "participant", "anchor", "reaction", "response-set", "answer",
    "marked-ready", "own-words", "interpretation", "interpretation-reply", "timer-mark",
];
const NOT_DELETABLE: &[&str] = &[
    "conversation", "participant", "topic", "deletion", "anchor", "response-set", "answer",
    "marked-ready", "own-words", "interpretation", "interpretation-reply", "timer-mark",
];

fn offers(rec: &mut Records<'_>, entry: &Entry, deleted: bool) -> Result<Py, OpError> {
    let no = |why: &str| {
        dict([
            ("edit", Py::Bool(false)),
            ("delete", Py::Bool(false)),
            ("edit_mode", Py::None),
            ("why_not", Py::str(why)),
        ])
    };
    if !entry.is_node() {
        return Ok(no("not an entry of a Kind"));
    }
    if deleted {
        return Ok(no(
            "that was deleted. It has no current standing or effect and is not used as new support or provenance; if its content is wanted again, write it again as new material",
        ));
    }
    if super::facts::is_deletion(entry) {
        return Ok(no(
            "that is the record of a deletion, not material; it cannot be established, replaced, edited or used as support",
        ));
    }
    let kind = entry.kind.as_deref().unwrap_or_default();
    let asked = mentis_record::Id(entry.id.clone());
    let root = mentis_rules::history_of(rec.scope, &asked)?
        .into_iter()
        .next()
        .unwrap_or_else(|| entry.id.clone());
    let root = mentis_record::Id(root);
    let line = mentis_rules::lines_of(rec.scope, std::slice::from_ref(&root))?;
    let head = line
        .get(&root)
        .and_then(|line| line.versions.last())
        .map(|entry| entry.id.as_str())
        .unwrap_or(entry.id.as_str());
    let root_identity = matches!(kind, "contribution" | "topic" | "conversation" | "participant");
    if head != entry.id && !root_identity {
        let mut out = no("a later version replaced this one");
        out.set("current", Py::str(head));
        return Ok(out);
    }
    let kinds = rec.kinds()?;
    let definition = kinds.get(kind);
    let knowing = definition
        .and_then(|definition| definition.knowing.string().ok().flatten());
    let gated = knowing.as_deref() == Some("how")
        || (kind != "topic" && !definition.is_some_and(|d| d.standing_apt.text() == "false"));
    let stands = rec.stands(head)?.stands;
    let mode = if gated && stands {
        "proposed"
    } else if gated {
        "candidate"
    } else {
        "edited"
    };
    let editable = !NOT_EDITABLE.contains(&kind);
    let why = match kind {
        "anchor" => Some("an anchor names a place in one immutable version and is never edited; anchor the new place instead"),
        "reaction" => Some("a reaction is a historical occurrence and is never edited; change it with a new reaction that names it in `changes`, or withdraw it"),
        "response-set" => Some("a response set names one block of one Turn and is never edited"),
        "answer" => Some("an answer is what somebody gave and is never edited; answer again, naming the answer it replaces"),
        "marked-ready" => Some("marking ready is a historical occurrence and is never edited; mark ready again"),
        "own-words" => Some("own words are kept exactly as written and are never edited here; write a new version naming the one it replaces"),
        "interpretation" => Some("an interpretation is what somebody read into these words and is never edited; propose again"),
        "interpretation-reply" => Some("confirming, changing or declining an interpretation is a historical occurrence and is never edited"),
        "timer-mark" => Some("a timer mark is when somebody started or stopped and is never edited; correct a stop with a new stop that names the one it replaces"),
        _ => None,
    };
    Ok(dict([
        ("edit", Py::Bool(editable)),
        ("delete", Py::Bool(!NOT_DELETABLE.contains(&kind))),
        ("edit_mode", if editable { Py::str(mode) } else { Py::None }),
        ("why_not", why.map_or(Py::None, Py::str)),
    ]))
}

fn authoring_placeable(kind: &str, definition: Option<&crate::vocabulary::KindDefinition>) -> bool {
    if let Some(definition) = definition
        && let Some(Py::Dict(fields)) = loads(definition.authoring.text())
    {
        let section = fields
            .iter()
            .find(|(key, _)| key == "section")
            .and_then(|(_, value)| value.as_str());
        let door = fields
            .iter()
            .find(|(key, _)| key == "door")
            .and_then(|(_, value)| value.as_str())
            .unwrap_or("entry");
        let valid = section.is_some_and(|section| {
            section != "start"
                && section.len() <= 40
                && section.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
                && section.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
        if valid && door == "entry" {
            return !fields
                .iter()
                .find(|(key, _)| key == "placeable")
                .is_some_and(|(_, value)| value == &Py::Bool(false));
        }
    }
    matches!(kind, "conversation-instruction" | "rule" | "decision" | "lesson")
}

fn placement_rows(rec: &mut Records<'_>, id: &str, from: bool) -> Result<Vec<Py>, OpError> {
    let links = if from {
        rec.from_by("scoped-to", id)?
    } else {
        rec.to_by("scoped-to", id)?
    };
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for link in links {
        if !rec.stands(&link.id)?.superseded_by.is_empty() {
            continue;
        }
        let other = if from { link.target() } else { link.source() };
        if seen.contains(&other.to_owned()) {
            continue;
        }
        let Some(held) = rec.entry(other)? else { continue };
        seen.push(other.to_owned());
        if from {
            out.push(dict([
                ("where", Py::str(other)),
                ("name", held.get("name")?.cloned().unwrap_or(Py::None)),
                ("whole_brain", Py::Bool(held.kind.as_deref() == Some("whole-brain"))),
                ("persona", Py::Bool(held.kind.as_deref() == Some("persona"))),
                ("link", Py::str(&link.id)),
                ("reason", link.field("reason")?),
                ("at", link.at.clone()),
            ]));
        } else {
            let name = held
                .get("name")?
                .filter(|v| v.truthy())
                .cloned()
                .or_else(|| {
                    held.get("text")
                        .ok()
                        .flatten()
                        .and_then(Py::as_str)
                        .map(|text| Py::str(text.chars().take(80).collect::<String>()))
                })
                .unwrap_or(Py::str(""));
            out.push(dict([
                ("entry", Py::str(other)),
                ("kind", Py::opt_str(held.kind.as_deref())),
                ("name", name),
                ("stands", Py::Bool(rec.stands(other)?.stands)),
                ("link", Py::str(&link.id)),
                ("at", link.at.clone()),
            ]));
        }
    }
    Ok(out)
}

fn governance_actions(
    rec: &mut Records<'_>,
    entry: &Entry,
    may: &Py,
) -> Result<Py, OpError> {
    let standing = rec.stands(&entry.id)?;
    // Python's surface asks `versions.inert_refusal`, not whether this is a node. Links are
    // ordinarily disputable too; only a deletion record/link, a deleted lineage, or an anchor
    // into deleted material is inert. Reuse the composer's native erasure reach and the shared
    // anchor projection so erased content cannot become actionable through this read.
    let inert = if entry.is_node() && entry.kind.as_deref() == Some("anchor") {
        crate::annotations::anchor_view(rec.scope, &entry.id)?
            .and_then(|view| view.get("deleted").cloned())
            .is_some_and(|deleted| deleted.truthy())
    } else {
        crate::compose::reader::Reader::new(rec.scope).inert(&entry.id)?
    };
    let live = standing.superseded_by.is_empty() && !inert;
    let kinds = rec.kinds()?;
    let definition = entry.kind.as_deref().and_then(|kind| kinds.get(kind));
    let standing_apt = definition.is_some_and(|definition| definition.standing_apt.is_true());
    let directs = definition
        .and_then(|definition| definition.knowing.string().ok().flatten())
        .as_deref()
        == Some("how");
    let placeable = entry
        .kind
        .as_deref()
        .is_some_and(|kind| authoring_placeable(kind, definition));
    let placements = placement_rows(rec, &entry.id, true)?;
    let carries = placement_rows(rec, &entry.id, false)?;
    Ok(dict([
        ("edit", Py::Bool(live && may.get("edit").is_some_and(Py::truthy))),
        ("edit_mode", may.get("edit_mode").cloned().unwrap_or(Py::None)),
        ("delete", Py::Bool(live && may.get("delete").is_some_and(Py::truthy))),
        ("establish", Py::Bool(live && !standing.stands && standing_apt)),
        ("dispute", Py::Bool(live)),
        ("supersede", Py::Bool(live && standing_apt)),
        ("set_aside", Py::Bool(live && standing.stands)),
        ("place", Py::Bool(live && placeable)),
        ("place_whole_brain", Py::Bool(live && placeable && standing.stands && directs)),
        (
            "whole_brain_why_not",
            if live && standing.stands && directs {
                Py::None
            } else {
                Py::str("only standing material whose Kind directs how work is done can be placed on the whole Brain")
            },
        ),
        ("unplace", Py::Bool(live && !placements.is_empty())),
        ("placements", Py::List(placements)),
        ("carries", Py::List(carries)),
    ]))
}

fn form_fields(form: &Py, input: &str) -> Vec<String> {
    let Py::Dict(items) = form else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|(name, declaration)| {
            (declaration.is_dict()
                && declaration.get("input").and_then(Py::as_str) == Some(input))
            .then(|| name.clone())
        })
        .collect()
}

fn named_activity_ref(
    reader: &mut crate::compose::reader::Reader<'_>,
    reference: &str,
) -> Result<Py, OpError> {
    let Some(entry) = reader.entry(reference)? else {
        return Ok(dict([
            ("entry", Py::str(reference)),
            ("name", Py::None),
            ("held", Py::Bool(false)),
            ("stands", Py::Bool(false)),
        ]));
    };
    if entry.kind.as_deref() == Some("participant") {
        let current = reader.current_of(reference)?;
        let head = current.entry.as_deref().unwrap_or(reference);
        let alias = reader.alias(reference)?;
        let stands = reader.stands(head)?.0;
        return Ok(dict([
            ("entry", Py::str(reference)),
            ("name", Py::str(alias)),
            ("held", Py::Bool(true)),
            ("stands", Py::Bool(stands)),
        ]));
    }
    let name = entry
        .body
        .get("alias")
        .filter(|value| value.truthy())
        .or_else(|| entry.body.get("name"))
        .cloned()
        .unwrap_or(Py::None);
    Ok(dict([
        ("entry", Py::str(reference)),
        ("name", name),
        ("held", Py::Bool(true)),
        ("stands", Py::Bool(reader.stands(reference)?.0)),
    ]))
}

fn discipline_activity_ref(
    reader: &mut crate::compose::reader::Reader<'_>,
    pinned: &str,
) -> Result<Py, OpError> {
    let current = reader.current_of(pinned)?;
    let reference = current.entry.as_deref().unwrap_or(pinned);
    let mut named = named_activity_ref(reader, reference)?;
    let mut requires = Vec::new();
    if let Some(id) = current.entry.as_deref()
        && let Some(entry) = reader.entry(id)?
    {
        let (_, form) = reader.rendering(entry.kind_of())?;
        for field in form_fields(&form, "capabilities") {
            if let Some(Py::List(values)) = entry.body.get(&field) {
                for value in values.iter().filter_map(Py::as_str) {
                    if !requires.iter().any(|held| held == value) {
                        requires.push(value.to_owned());
                    }
                }
            }
        }
    }
    named.set("pinned", Py::str(pinned));
    named.set("stands", Py::Bool(current.stands));
    named.set("why", current.why.map_or(Py::None, Py::str));
    named.set(
        "requires",
        Py::List(requires.into_iter().map(Py::Str).collect()),
    );
    Ok(named)
}

fn requirements_of(
    reader: &mut crate::compose::reader::Reader<'_>,
    entry: &crate::compose::reader::Entry,
    activities: &[Py],
) -> Result<Py, OpError> {
    let mut entries = vec![entry.clone()];
    let mut named = Vec::new();
    for row in activities {
        if let Some(Py::List(disciplines)) = row.get("disciplines") {
            for pinned in disciplines.iter().filter_map(Py::as_str) {
                let current = reader.current_of(pinned)?;
                if let Some(id) = current.entry.filter(|_| current.stands)
                    && id != entry.id
                    && !named.contains(&id)
                {
                    named.push(id);
                }
            }
        }
    }
    for id in named {
        if let Some(entry) = reader.entry(&id)? {
            entries.push(entry);
        }
    }
    let mut out: Vec<(String, Py)> = Vec::new();
    for entry in entries {
        let (_, form) = reader.rendering(entry.kind_of())?;
        for field in form_fields(&form, "capabilities") {
            let Some(Py::List(values)) = entry.body.get(&field) else {
                continue;
            };
            for capability in values.iter().filter_map(Py::as_str) {
                match out.iter_mut().find(|(name, _)| name == capability) {
                    Some((_, Py::List(ids))) => {
                        if !ids.iter().any(|id| id.as_str() == Some(&entry.id)) {
                            ids.push(Py::str(&entry.id));
                        }
                    }
                    Some(_) => unreachable!("requirements are lists"),
                    None => out.push((capability.to_owned(), Py::List(vec![Py::str(&entry.id)]))),
                }
            }
        }
    }
    Ok(Py::Dict(out))
}

fn entry_activities(scope: &mut dyn ReadScope, id: &str) -> Result<Py, OpError> {
    let mut reader = crate::compose::reader::Reader::new(scope);
    let Some(entry) = reader.entry(id)? else {
        return Ok(dict([
            ("entry", Py::str(id)),
            ("missing", Py::Bool(true)),
        ]));
    };
    let kind = entry.kind.clone();
    let (_, form) = reader.rendering(entry.kind_of())?;
    let activity_fields = form_fields(&form, "activities");
    if activity_fields.is_empty() {
        return Ok(dict([
            ("entry", Py::str(id)),
            ("kind", Py::opt_str(kind.as_deref())),
            ("activities", Py::None),
            ("why", Py::str("this Kind declares no activities")),
        ]));
    }
    let activities = reader.activities_of(&entry)?;
    let first = |input: &str,
                 reader: &mut crate::compose::reader::Reader<'_>|
     -> Result<Py, OpError> {
        let fields = form_fields(&form, input);
        let value = fields
            .first()
            .and_then(|field| entry.body.get(field))
            .and_then(Py::as_str);
        match value.filter(|value| !value.is_empty()) {
            Some(value) => named_activity_ref(reader, value),
            None => Ok(Py::None),
        }
    };
    let carrier = first("participant", &mut reader)?;
    let persona = first("persona", &mut reader)?;
    let mut rows = Vec::new();
    for row in &activities {
        let who = row.get("who").filter(|value| value.is_dict());
        let persona_ref = who
            .and_then(|who| who.get("persona"))
            .and_then(Py::as_str)
            .filter(|value| !value.is_empty());
        let participant_ref = who
            .and_then(|who| who.get("participant"))
            .and_then(Py::as_str)
            .filter(|value| !value.is_empty());
        let role = who
            .and_then(|who| who.get("role"))
            .and_then(Py::as_str)
            .unwrap_or_default();
        let mut disciplines = Vec::new();
        if let Some(Py::List(values)) = row.get("disciplines") {
            for pinned in values.iter().filter_map(Py::as_str) {
                disciplines.push(discipline_activity_ref(&mut reader, pinned)?);
            }
        }
        rows.push(dict([
            ("key", row.get("key").cloned().unwrap_or(Py::None)),
            (
                "what",
                Py::str(row.get("what").and_then(Py::as_str).unwrap_or_default()),
            ),
            (
                "who",
                dict([
                    ("role", Py::str(role)),
                    (
                        "persona",
                        match persona_ref {
                            Some(reference) => named_activity_ref(&mut reader, reference)?,
                            None => Py::None,
                        },
                    ),
                    (
                        "participant",
                        match participant_ref {
                            Some(reference) => named_activity_ref(&mut reader, reference)?,
                            None => Py::None,
                        },
                    ),
                ]),
            ),
            ("disciplines", Py::List(disciplines)),
            (
                "done_when",
                Py::str(
                    row.get("done_when")
                        .and_then(Py::as_str)
                        .unwrap_or_default(),
                ),
            ),
            (
                "coordinates",
                Py::Bool(row.get("coordinates").is_some_and(Py::truthy)),
            ),
            (
                "default_tier",
                row.get("default_tier")
                    .filter(|value| value.truthy())
                    .cloned()
                    .unwrap_or(Py::None),
            ),
            (
                "authority_sensitive",
                Py::Bool(row.get("authority_sensitive").is_some_and(Py::truthy)),
            ),
        ]));
    }
    let requires = requirements_of(&mut reader, &entry, &activities)?;
    let decisions = match entry.body.get("decisions") {
        Some(Py::List(values)) => Py::List(
            values
                .iter()
                .filter_map(Py::as_str)
                .map(Py::str)
                .collect(),
        ),
        _ => Py::List(Vec::new()),
    };
    let coordinates = rows.iter().any(|row| {
        row.get("coordinates")
            .is_some_and(Py::truthy)
    });
    Ok(dict([
        ("entry", Py::str(id)),
        ("kind", Py::opt_str(kind.as_deref())),
        (
            "name",
            Py::str(entry.body.get("name").and_then(Py::as_str).unwrap_or_default()),
        ),
        (
            "about",
            Py::str(entry.body.get("about").and_then(Py::as_str).unwrap_or_default()),
        ),
        ("stands", Py::Bool(reader.stands(id)?.0)),
        ("carrier", carrier),
        ("persona", persona),
        ("activities", Py::List(rows)),
        ("decisions", decisions),
        (
            "done_when",
            Py::str(
                entry
                    .body
                    .get("done_when")
                    .and_then(Py::as_str)
                    .unwrap_or_default(),
            ),
        ),
        ("requires", requires),
        ("coordinates", Py::Bool(coordinates)),
        (
            "note",
            Py::str(
                "read from the record; naming this for a request grants nothing and starts nothing by itself",
            ),
        ),
    ]))
}

fn entry_detail(rec: &mut Records<'_>, id: &str) -> Result<Py, OpError> {
    let Some(entry) = rec.entry(id)? else {
        return Ok(dict([("id", Py::str(id)), ("missing", Py::Bool(true))]));
    };
    let standing = rec.stands(id)?;
    let description = describe(rec, id)?;
    let mut standing_apt = Py::None;
    let mut standing_version = Py::None;
    if let Some(kind) = entry.kind.as_deref() {
        rec.scope
            .query(CURRENT_DEFINITION, &[Param::Text(kind)], &mut |row| {
                if let Some(body) = text(row, 0)?.as_deref().and_then(loads) {
                    standing_apt = body.get("standing_apt").cloned().unwrap_or(Py::None);
                }
                if let mentis_record::Value::Integer(version) = row.value(1)? {
                    standing_version = Py::int(version);
                }
                Ok(Flow::Stop)
            })?;
    }
    let proposed = proposed_supersessions(rec, id)?;
    let (versions, line_deleted) = versions_view(rec, &entry)?;
    let deleted = if super::facts::is_deletion(&entry) {
        Py::None
    } else {
        line_deleted
    };
    let is_deleted = deleted.truthy();
    let may = offers(rec, &entry, is_deleted)?;
    let actions = governance_actions(rec, &entry, &may)?;
    let provenance = provenance(rec, Some(id))?;
    Ok(dict([
        ("id", Py::str(id)),
        ("kind", Py::opt_str(entry.kind.as_deref())),
        ("version", entry.version.map_or(Py::None, Py::int)),
        ("family", Py::str(&entry.family)),
        ("body", entry.body.clone()),
        ("attributed_to", Py::opt_str(entry.attributed_to.as_deref())),
        ("author_alias", rec.alias_or_none(entry.attributed_to.as_deref())?),
        ("written_by", Py::opt_str(entry.written_by.as_deref())),
        ("origin", Py::opt_str(entry.origin.as_deref())),
        ("at", entry.at.clone()),
        ("stands", Py::Bool(standing.stands)),
        ("standing_apt", standing_apt),
        ("standing_apt_from", Py::str("current-kind-definition")),
        ("standing_apt_kind_version", standing_version),
        ("established_by", strings(standing.established_by.into_iter().map(|id| id.0))),
        ("superseded_by", strings(standing.superseded_by.into_iter().map(|id| id.0))),
        (
            "incoming",
            Py::Dict(
                standing
                    .incoming
                    .into_iter()
                    .map(|(relation, ids)| (relation, strings(ids.into_iter().map(|id| id.0))))
                    .collect(),
            ),
        ),
        ("proposed", proposed),
        ("versions", versions),
        ("deleted", deleted),
        ("is_deletion", Py::Bool(super::facts::is_deletion(&entry))),
        ("may", may),
        ("governance_actions", actions),
        (
            "fields",
            description.get("fields").cloned().unwrap_or_else(|| Py::List(Vec::new())),
        ),
        (
            "properties",
            description.get("properties").cloned().unwrap_or_else(|| Py::Dict(Vec::new())),
        ),
        ("meaning", description.get("meaning").cloned().unwrap_or(Py::None)),
        ("provenance", provenance),
    ]))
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
