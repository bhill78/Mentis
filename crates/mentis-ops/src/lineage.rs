//! Lineage totals for one piece of work: what it took, read from the record.
//!
//! Port of `mentis/operational/lineage.py`, byte for byte. A Work's lineage is the request and
//! what the record attributes to it: requests delegated under it (reviews among them), later
//! requests whose recorded relation continues, revises or verifies it (or that review it by
//! `repository.review_of`), and later requests that regard it (`regards` to it, its Turn, a
//! claim about it or a claim's reply Turn). Followed forward from every member; nothing is
//! inferred from words.
//!
//! Read-only and not a score. Every request is a member once and every run is counted under the
//! request that started it. A measure no run reported is `None`, never zero, and `coverage`
//! says how many runs reported each. Costs are totalled per currency and basis, never across.
//!
//! Bounded ([`MOST_REQUESTS`]) and index-only: an act by id, the acts a node caused
//! (`caused_by`), the requests the reference index says name a member, the `regards` links to a
//! member's targets. Its cost follows the lineage, never the record.

use std::collections::{HashMap, HashSet};

use mentis_record::pyjson::{self, Py};
use mentis_record::{Flow, Param, ReadScope};

use crate::OpError;
use crate::evidence::{
    OpAct, SQL_ACT_BY_ID, SQL_ACTS_BY_CAUSED_BY, naming_in_ref_index, query_acts,
};

const EXPECTATION: &str = "expectation-recorded";
const RUN_START: &str = "execution-started";
const RUN_ENDS: [&str; 3] = ["result-returned", "delivery-failed", "result-recovered"];
const DELEGATED: &str = "work-delegated";
const RESUMED: &str = "work-resumed";
const CLAIMED: &str = "outcome-claimed";
const REVIEW_VERDICT: &str = "review-verdict";
const RESULT_VERDICT: &str = "result-verdict";
const REGARDS: &str = "regards";

/// The most requests one lineage reads.
pub const MOST_REQUESTS: usize = 200;
/// The token counts MARS passes on, in this order.
pub const TOKEN_KEYS: [&str; 6] = [
    "input",
    "output",
    "cached_read",
    "cached_write",
    "reasoning",
    "total",
];
const ROLES: [&str; 5] = ["original", "delegated", "review", "correction", "continuation"];
const MEASURES: [&str; 10] = [
    "elapsed",
    "tokens",
    "input",
    "output",
    "cached_read",
    "cached_write",
    "reasoning",
    "total",
    "tokens_by_model",
    "cost",
];
const UNKNOWN_IS: &str = "a measure no run reported is null, never zero; coverage says how many \
     runs reported each and how many did not";

/// What `regards` any of the targets, in append order.
pub const SQL_REGARDING: &str = "SELECT link_from FROM entry WHERE link_relation IS NOT NULL \
     AND link_relation = ?1 AND link_to IN (SELECT value FROM json_each(?2)) ORDER BY seq";
/// What one record regards, in append order.
pub const SQL_REGARDED: &str = "SELECT link_to FROM entry WHERE link_relation IS NOT NULL \
     AND link_relation = ?1 AND link_from = ?2 ORDER BY seq";

/// Every statement this module adds (`door_query_plans`).
pub const STATEMENTS: [&str; 2] = [SQL_REGARDING, SQL_REGARDED];

fn relation_role(value: &str) -> Option<&'static str> {
    Some(match value {
        "continues" => "continuation",
        "revises" => "correction",
        "verifies" => "review",
        _ => return None,
    })
}

/// A number as Python's `sum` keeps it: an int until a float joins.
#[derive(Clone, Copy, Debug)]
enum Num {
    Int(i128),
    Float(f64),
}

impl Num {
    fn of(v: Option<&Py>) -> Option<Num> {
        match v? {
            Py::Int(digits) => digits.parse::<i128>().ok().map(Num::Int),
            Py::Float(x) => Some(Num::Float(*x)),
            _ => None,
        }
    }

    fn plus(self, other: Num) -> Num {
        match (self, other) {
            (Num::Int(a), Num::Int(b)) => Num::Int(a + b),
            (Num::Int(a), Num::Float(b)) => Num::Float(a as f64 + b),
            (Num::Float(a), Num::Int(b)) => Num::Float(a + b as f64),
            (Num::Float(a), Num::Float(b)) => Num::Float(a + b),
        }
    }

    fn py(self) -> Py {
        match self {
            Num::Int(n) => Py::int(n),
            Num::Float(x) => Py::Float(x),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Sum {
    value: Num,
    runs: usize,
}

impl Default for Sum {
    fn default() -> Self {
        Sum {
            value: Num::Int(0),
            runs: 0,
        }
    }
}

impl Sum {
    fn add(&mut self, v: Num) {
        self.value = self.value.plus(v);
        self.runs += 1;
    }

    fn get(&self) -> Py {
        if self.runs == 0 { Py::None } else { self.value.py() }
    }
}

fn opt(s: Option<&str>) -> Py {
    s.map_or(Py::None, Py::str)
}

fn text_of<'a>(d: &'a Py, key: &str) -> Option<&'a str> {
    match d {
        Py::Dict(_) => d.get(key).and_then(Py::as_str),
        _ => None,
    }
}

fn dict_of<'a>(d: &'a Py, key: &str) -> Option<&'a Py> {
    match d {
        Py::Dict(_) => d.get(key).filter(|v| matches!(v, Py::Dict(_))),
        _ => None,
    }
}

/// (value, refs) of the relation a request recorded.
fn relation(a: &OpAct) -> (Option<String>, Vec<String>) {
    let req = dict_of(&a.detail, "routing")
        .and_then(|r| dict_of(r, "requirements"))
        .or_else(|| dict_of(&a.detail, "requirements"));
    let Some(rel) = req.and_then(|r| dict_of(r, "relation")) else {
        return (None, Vec::new());
    };
    let value = rel.get("value").and_then(Py::as_str).map(str::to_owned);
    let refs = match rel.get("ref") {
        Some(Py::List(items)) => items.iter().filter_map(Py::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    (value, refs)
}

fn review_of(a: &OpAct) -> Option<&str> {
    dict_of(&a.detail, "repository").and_then(|r| r.get("review_of")).and_then(Py::as_str)
}

fn is_work_request(a: &OpAct) -> bool {
    a.act == EXPECTATION && text_of(&a.detail, "expects") != Some("decision")
}

fn act_by_id(scope: &mut dyn ReadScope, id: &str) -> Result<Option<OpAct>, OpError> {
    Ok(query_acts(scope, SQL_ACT_BY_ID, &[Param::Text(id)])?.pop())
}

/// The request's own acts, level by level in write order, listing (not entering) expectations.
fn own(scope: &mut dyn ReadScope, request: &str) -> Result<Vec<OpAct>, OpError> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::from([request.to_owned()]);
    let mut frontier = vec![request.to_owned()];
    while !frontier.is_empty() {
        let mut next = Vec::new();
        for parent in &frontier {
            for a in query_acts(scope, SQL_ACTS_BY_CAUSED_BY, &[Param::Text(parent)])? {
                if !seen.insert(a.id.clone()) {
                    continue;
                }
                if a.act != EXPECTATION {
                    next.push(a.id.clone());
                }
                out.push(a);
            }
        }
        frontier = next;
    }
    Ok(out)
}

fn texts(scope: &mut dyn ReadScope, sql: &'static str, params: &[Param<'_>]) -> Result<Vec<String>, OpError> {
    let mut out = Vec::new();
    scope.query(sql, params, &mut |row| {
        if let Some(t) = row.value(0)?.text() {
            out.push(t.to_owned());
        }
        Ok(Flow::Continue)
    })?;
    Ok(out)
}

fn regarding(scope: &mut dyn ReadScope, targets: &HashSet<String>) -> Result<Vec<String>, OpError> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let mut sorted: Vec<&String> = targets.iter().collect();
    sorted.sort();
    let json = serde_json::to_string(&sorted).map_err(|e| crate::stored::python_says(&e.to_string()))?;
    let mut out: Vec<String> = Vec::new();
    for frm in texts(scope, SQL_REGARDING, &[Param::Text(REGARDS), Param::Text(&json)])? {
        if !frm.is_empty() && !out.contains(&frm) {
            out.push(frm);
        }
    }
    Ok(out)
}

struct Member {
    request: String,
    role: &'static str,
    via: Option<String>,
    of: Option<String>,
}

#[derive(Default)]
struct Verdicts {
    review_pass: i64,
    review_block: i64,
    review_other: i64,
    owner_accepted: i64,
    owner_rejected: i64,
}

/// The lineage totals of `work`, or `None` when the record holds no such request.
pub fn lineage(scope: &mut dyn ReadScope, work: &str) -> Result<Option<Py>, OpError> {
    let Some(root) = act_by_id(scope, work)? else {
        return Ok(None);
    };
    if root.act != EXPECTATION {
        return Ok(None);
    }
    let mut members: Vec<Member> = Vec::new();
    let mut known: HashSet<String> = HashSet::new();
    let mut queue: std::collections::VecDeque<(String, &'static str, Option<String>, Option<String>)> =
        std::collections::VecDeque::from([(work.to_owned(), "original", None, None)]);
    let mut truncated = false;
    let mut starts: Vec<(OpAct, Option<OpAct>)> = Vec::new();
    let (mut resumptions, mut retries, mut not_started) = (0i64, 0i64, 0i64);
    let mut verdicts = Verdicts::default();
    let mut last_at = root.at;
    while let Some((rid, role, via, of)) = queue.pop_front() {
        if known.contains(&rid) {
            continue;
        }
        if members.len() >= MOST_REQUESTS {
            truncated = true;
            break;
        }
        known.insert(rid.clone());
        members.push(Member {
            request: rid.clone(),
            role,
            via,
            of,
        });
        let a = if rid == work { Some(root.clone()) } else { act_by_id(scope, &rid)? };
        let own = own(scope, &rid)?;
        for x in &own {
            if x.at > last_at {
                last_at = x.at;
            }
        }
        let delegated: Vec<&str> = own
            .iter()
            .filter(|x| x.act == DELEGATED && x.caused_by.as_deref() == Some(rid.as_str()))
            .filter_map(|x| x.about.first().map(String::as_str))
            .collect();
        let mut ends: HashMap<&str, &OpAct> = HashMap::new();
        let mut runs: Vec<&OpAct> = Vec::new();
        let mut claims: Vec<&OpAct> = Vec::new();
        for x in &own {
            let act = x.act.as_str();
            if act == RUN_START && x.caused_by.as_deref() == Some(rid.as_str()) {
                runs.push(x);
            } else if RUN_ENDS.contains(&act) {
                match x.caused_by.as_deref() {
                    Some(c) if c == rid => not_started += 1,
                    Some(c) => {
                        let keep = ends.get(c).is_none_or(|held| held.at <= x.at);
                        if keep {
                            ends.insert(c, x);
                        }
                    }
                    None => {}
                }
            } else if act == RESUMED {
                resumptions += 1;
            } else if act == CLAIMED && x.caused_by.as_deref() == Some(rid.as_str()) {
                claims.push(x);
            } else if act == REVIEW_VERDICT {
                match text_of(&x.detail, "verdict") {
                    Some("pass") => verdicts.review_pass += 1,
                    Some("block") => verdicts.review_block += 1,
                    _ => verdicts.review_other += 1,
                }
            }
        }
        retries += runs.len().saturating_sub(1) as i64;
        for s in &runs {
            starts.push(((*s).clone(), ends.get(s.id.as_str()).map(|e| (*e).clone())));
        }
        let kinds = [format!("act:{RESULT_VERDICT}")];
        let kinds: Vec<&str> = kinds.iter().map(String::as_str).collect();
        for v in naming_in_ref_index(scope, &rid, &kinds)? {
            match text_of(&v.detail, "verdict") {
                Some("accepted") => verdicts.owner_accepted += 1,
                Some("rejected") => verdicts.owner_rejected += 1,
                _ => {}
            }
        }
        for x in &own {
            if x.act != EXPECTATION || !delegated.contains(&x.id.as_str()) || !is_work_request(x) {
                continue;
            }
            let kind = if review_of(x).is_some_and(|r| known.contains(r)) {
                "review"
            } else {
                "delegated"
            };
            queue.push_back((x.id.clone(), kind, Some(DELEGATED.into()), Some(rid.clone())));
        }
        for x in naming_in_ref_index(scope, &rid, &["detail:expectation-recorded"])? {
            if x.id == rid || !is_work_request(&x) {
                continue;
            }
            let (value, refs) = relation(&x);
            match value.as_deref().and_then(relation_role) {
                Some(role) if refs.contains(&rid) => {
                    queue.push_back((x.id.clone(), role, value.clone(), Some(rid.clone())));
                }
                _ => {
                    if review_of(&x) == Some(rid.as_str()) {
                        queue.push_back((
                            x.id.clone(),
                            "review",
                            Some("review_of".into()),
                            Some(rid.clone()),
                        ));
                    }
                }
            }
        }
        let mut targets: HashSet<String> = HashSet::from([rid.clone()]);
        if let Some(turn) = a.as_ref().and_then(|a| a.turn.clone()).filter(|t| !t.is_empty()) {
            targets.insert(turn);
        }
        for c in &claims {
            targets.insert(c.id.clone());
            if let Some(reply) = text_of(&c.detail, "reply_turn").filter(|r| !r.is_empty()) {
                targets.insert(reply.to_owned());
            }
        }
        for frm in regarding(scope, &targets)? {
            if frm == rid || !frm.starts_with("opr-") {
                continue;
            }
            if act_by_id(scope, &frm)?.is_some_and(|f| is_work_request(&f)) {
                queue.push_back((frm, "correction", Some(REGARDS.into()), Some(rid.clone())));
            }
        }
    }
    let follows = follows(scope, &root)?;
    Ok(Some(totals(
        &root,
        &members,
        &starts,
        truncated,
        (resumptions, retries, not_started),
        &verdicts,
        last_at,
        follows,
    )))
}

fn follows(scope: &mut dyn ReadScope, root: &OpAct) -> Result<Py, OpError> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let (value, refs) = relation(root);
    if let Some(value) = value.filter(|v| relation_role(v).is_some()) {
        for r in refs {
            if seen.insert(r.clone()) {
                out.push(pyjson::dict([("request", Py::str(r)), ("via", Py::str(&value))]));
            }
        }
    }
    for to in texts(scope, SQL_REGARDED, &[Param::Text(REGARDS), Param::Text(&root.id)])? {
        if !to.is_empty() && seen.insert(to.clone()) {
            out.push(pyjson::dict([("request", Py::str(to)), ("via", Py::str(REGARDS))]));
        }
    }
    Ok(Py::List(out))
}

#[allow(clippy::too_many_arguments)]
fn totals(
    root: &OpAct,
    members: &[Member],
    starts: &[(OpAct, Option<OpAct>)],
    truncated: bool,
    (resumptions, retries, not_started): (i64, i64, i64),
    verdicts: &Verdicts,
    last_at: f64,
    follows: Py,
) -> Py {
    let mut by_role = [0i64; 5];
    for m in members {
        if let Some(i) = ROLES.iter().position(|r| *r == m.role) {
            by_role[i] += 1;
        }
    }
    let n = starts.len();
    let ended = starts.iter().filter(|(_, e)| e.is_some()).count();
    let mut reported = [0usize; 10];
    let measure = |name: &str| MEASURES.iter().position(|m| *m == name).unwrap_or(0);
    let mut tokens = [Sum::default(); 6];
    let mut by_model: Vec<(String, HashSet<String>, [Sum; 6])> = Vec::new();
    let mut costs: Vec<((Option<String>, String), Sum)> = Vec::new();
    let mut main_loop = 0i64;
    let mut execution = Sum::default();
    let mut spans: Vec<(f64, f64)> = Vec::new();
    for (s, e) in starts {
        match e {
            None => spans.push((s.at, last_at)),
            Some(e) => {
                spans.push((s.at, e.at));
                execution.add(Num::Float(e.at - s.at));
                reported[measure("elapsed")] += 1;
            }
        }
        let Some(e) = e else { continue };
        let d = &e.detail;
        if let Some(t) = dict_of(d, "tokens")
            && TOKEN_KEYS.iter().any(|k| Num::of(t.get(k)).is_some())
        {
            reported[measure("tokens")] += 1;
            for (i, k) in TOKEN_KEYS.iter().enumerate() {
                if let Some(v) = Num::of(t.get(k)) {
                    tokens[i].add(v);
                    reported[measure(k)] += 1;
                }
            }
            if text_of(d, "tokens_cover") == Some("main-loop") {
                main_loop += 1;
            }
        }
        let rows: Vec<&Py> = match d {
            Py::Dict(_) => match d.get("tokens_by_model") {
                Some(Py::List(rows)) => rows
                    .iter()
                    .filter(|r| {
                        matches!(r, Py::Dict(_))
                            && r.get("model").and_then(Py::as_str).is_some_and(|m| !m.is_empty())
                            && matches!(r.get("tokens"), Some(Py::Dict(_)))
                    })
                    .collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        if !rows.is_empty() {
            reported[measure("tokens_by_model")] += 1;
            for r in rows {
                let model = r.get("model").and_then(Py::as_str).unwrap_or_default();
                let at = match by_model.iter().position(|(m, _, _)| m == model) {
                    Some(i) => i,
                    None => {
                        by_model.push((model.to_owned(), HashSet::new(), [Sum::default(); 6]));
                        by_model.len() - 1
                    }
                };
                let entry = &mut by_model[at];
                entry.1.insert(s.id.clone());
                let t = r.get("tokens").expect("filtered to rows with tokens");
                for (i, k) in TOKEN_KEYS.iter().enumerate() {
                    if let Some(v) = Num::of(t.get(k)) {
                        entry.2[i].add(v);
                    }
                }
            }
        }
        if let Some(cost) = dict_of(d, "cost")
            && let Some(amount) = Num::of(cost.get("amount"))
        {
            reported[measure("cost")] += 1;
            let currency = cost.get("currency").and_then(Py::as_str).filter(|c| !c.is_empty());
            let basis = cost
                .get("basis")
                .and_then(Py::as_str)
                .filter(|b| !b.is_empty())
                .unwrap_or("reported");
            let key = (currency.map(str::to_owned), basis.to_owned());
            match costs.iter_mut().find(|(k, _)| *k == key) {
                Some((_, sum)) => sum.add(amount),
                None => {
                    let mut sum = Sum::default();
                    sum.add(amount);
                    costs.push((key, sum));
                }
            }
        }
    }
    // the time some run was executing: the union of the runs' spans
    spans.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut covered: Num = Num::Int(0);
    let mut end_of: Option<f64> = None;
    for (a, b) in &spans {
        match end_of {
            Some(e) if *a <= e => {
                if *b > e {
                    covered = covered.plus(Num::Float(b - e));
                    end_of = Some(*b);
                }
            }
            _ => {
                covered = covered.plus(Num::Float(b - a));
                end_of = Some(*b);
            }
        }
    }
    let elapsed = last_at - root.at;
    let waiting = if spans.is_empty() {
        Py::None
    } else {
        let covered = match covered {
            Num::Int(n) => n as f64,
            Num::Float(x) => x,
        };
        let w = elapsed - covered;
        Py::Float(if w < 0.0 { 0.0 } else { w })
    };
    let member_rows: Vec<Py> = members
        .iter()
        .map(|m| {
            pyjson::dict([
                ("request", Py::str(&m.request)),
                ("role", Py::str(m.role)),
                ("via", opt(m.via.as_deref())),
                ("of", opt(m.of.as_deref())),
            ])
        })
        .collect();
    let mut requests = vec![("total".to_owned(), Py::int(members.len()))];
    for (i, r) in ROLES.iter().enumerate() {
        requests.push(((*r).to_owned(), Py::int(by_role[i])));
    }
    let token_dict = |sums: &[Sum; 6]| {
        Py::Dict(
            TOKEN_KEYS
                .iter()
                .enumerate()
                .map(|(i, k)| ((*k).to_owned(), sums[i].get()))
                .collect(),
        )
    };
    let by_model_rows: Vec<Py> = by_model
        .iter()
        .map(|(model, runs, sums)| {
            pyjson::dict([
                ("model", Py::str(model)),
                ("runs", Py::int(runs.len())),
                ("tokens", token_dict(sums)),
            ])
        })
        .collect();
    let cost_rows: Vec<Py> = costs
        .iter()
        .map(|((currency, basis), sum)| {
            pyjson::dict([
                ("currency", opt(currency.as_deref())),
                ("basis", Py::str(basis)),
                ("amount", sum.value.py()),
                ("runs", Py::int(sum.runs)),
            ])
        })
        .collect();
    let counts = |f: &dyn Fn(usize) -> usize| {
        Py::Dict(
            MEASURES
                .iter()
                .enumerate()
                .map(|(i, m)| ((*m).to_owned(), Py::int(f(reported[i]))))
                .collect(),
        )
    };
    pyjson::dict([
        ("requests", Py::Dict(requests)),
        ("members", Py::List(member_rows)),
        ("truncated", Py::Bool(truncated)),
        ("follows", follows),
        (
            "runs",
            pyjson::dict([
                ("total", Py::int(n)),
                ("ended", Py::int(ended)),
                ("open", Py::int(n - ended)),
                ("retries", Py::int(retries)),
                ("resumptions", Py::int(resumptions)),
                ("failed_before_start", Py::int(not_started)),
            ]),
        ),
        ("corrective_cycles", Py::int(by_role[3])),
        (
            "verdicts",
            pyjson::dict([
                ("review_pass", Py::int(verdicts.review_pass)),
                ("review_block", Py::int(verdicts.review_block)),
                ("review_other", Py::int(verdicts.review_other)),
                ("owner_accepted", Py::int(verdicts.owner_accepted)),
                ("owner_rejected", Py::int(verdicts.owner_rejected)),
            ]),
        ),
        (
            "time",
            pyjson::dict([
                ("started_at", Py::Float(root.at)),
                ("last_at", Py::Float(last_at)),
                ("elapsed_s", Py::Float(elapsed)),
                ("execution_s", execution.get()),
                ("waiting_s", waiting),
            ]),
        ),
        ("tokens", token_dict(&tokens)),
        ("tokens_by_model", Py::List(by_model_rows)),
        ("cost", Py::List(cost_rows)),
        (
            "coverage",
            pyjson::dict([
                ("runs", Py::int(n)),
                ("ended", Py::int(ended)),
                ("reported", counts(&|r| r)),
                ("missing", counts(&|r| n - r)),
                ("main_loop_only", Py::int(main_loop)),
            ]),
        ),
        ("unknown_is", Py::str(UNKNOWN_IS)),
    ])
}
