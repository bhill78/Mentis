//! Model evidence report and attempt classification.
//!
//! Port of `mentis/evidence.py` (`report`, `per_execution`, `_attempts`, `classify`,
//! `failure_class`, `substantive_failure`), with byte-for-byte oracle parity, index-only
//! reads, and tenfold-history cost invariance.
//!
//! Preserves D1: counts facts per runtime × model × requirement profile, "no scores",
//! and never changes suitability standing.

use std::collections::{BTreeSet, HashMap, HashSet};

use mentis_record::pyjson::{self, Py};
use mentis_record::pyunicode::{is_word, isspace};
use mentis_record::{Flow, Param, ReadScope};

use crate::stored::python_says;
use crate::views::ViewRow;
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest};

pub const RESULT_VERDICT: &str = "result-verdict";
pub const REVIEW_VERDICT: &str = "review-verdict";

pub const LEVELS: [&str; 6] = [
    "claimed",
    "recorded",
    "verified",
    "owner_accepted",
    "owner_rejected",
    "no_claim",
];

pub const FAILURE_CLASSES: [&str; 9] = [
    "substantive",
    "infrastructure",
    "quota",
    "permission",
    "cancelled",
    "interrupted",
    "capability_missing",
    "no_claim",
    "unclassified",
];

pub const ALL_LEVELS: [&str; 7] = [
    "claimed",
    "recorded",
    "verified",
    "owner_accepted",
    "owner_rejected",
    "no_claim",
    "none",
];

pub const CAUSE_KINDS: [&str; 10] = [
    "model_suitability", "runtime", "tooling", "context", "workflow",
    "coordination", "environment", "requirements", "verification", "unknown",
];

pub const CAUSE_CERTAINTIES: [&str; 2] = ["finding", "hypothesis"];

pub const ACTS_FILTER: [&str; 10] = [
    "expectation-recorded",
    "execution-started",
    "delivery-failed",
    "result-returned",
    "result-recovered",
    "outcome-claimed",
    "expectation-met",
    "review-verdict",
    "result-verdict",
    "execution-stop-asked",
];

pub const FACTS: [&str; 6] = [
    "outcome-claimed",
    "expectation-met",
    "delivery-failed",
    "result-returned",
    "result-recovered",
    "execution-stop-asked",
];

pub const SQL_WHOLE_ACTS: &str = "SELECT seq, id, at, actor, act, conversation, turn, execution, runtime, because, caused_by, about, detail \
    FROM operational WHERE act IN ( \
        'expectation-recorded', 'execution-started', 'delivery-failed', 'result-returned', \
        'result-recovered', 'outcome-claimed', 'expectation-met', 'review-verdict', \
        'result-verdict', 'execution-stop-asked' \
    ) ORDER BY seq ASC";

pub const SQL_ACT_BY_ID: &str = "SELECT seq, id, at, actor, act, conversation, turn, execution, runtime, because, caused_by, about, detail \
    FROM operational WHERE id = ?1";

pub const SQL_STARTS_BY_CAUSED_BY: &str = "SELECT seq, id, at, actor, act, conversation, turn, execution, runtime, because, caused_by, about, detail \
    FROM operational WHERE caused_by = ?1 AND act = 'execution-started' ORDER BY seq";

pub const SQL_ACTS_BY_CAUSED_BY: &str = "SELECT seq, id, at, actor, act, conversation, turn, execution, runtime, because, caused_by, about, detail \
    FROM operational WHERE caused_by = ?1 ORDER BY seq";

pub const SQL_CHILD_DELEGATED: &str = "SELECT seq, id, at, actor, act, conversation, turn, execution, runtime, because, caused_by, about, detail \
    FROM operational WHERE caused_by = ?1 AND act = 'work-delegated' ORDER BY seq";

pub const SQL_STARTS_ON_HANDLE: &str = "SELECT seq, id, at, actor, act, conversation, turn, execution, runtime, because, caused_by, about, detail \
    FROM operational WHERE execution = ?1 AND act = 'execution-started' ORDER BY seq";

pub const SQL_FACTS_ON_HANDLE: &str = "SELECT seq, id, at, actor, act, conversation, turn, execution, runtime, because, caused_by, about, detail \
    FROM operational WHERE execution = ?1 AND act IN ( \
        'outcome-claimed', 'expectation-met', 'delivery-failed', 'result-returned', \
        'result-recovered', 'execution-stop-asked', 'result-verdict' \
    ) ORDER BY seq";

pub const SQL_NAMING_REF_INDEX_MANY: &str = "SELECT o.seq, o.id, o.at, o.actor, o.act, o.conversation, o.turn, o.execution, o.runtime, o.because, o.caused_by, o.about, o.detail \
    FROM ref_index r JOIN operational o ON o.id = r.src \
    WHERE r.target = ?1 AND r.kind IN (SELECT value FROM json_each(?2)) ORDER BY o.seq";

pub const SQL_ENTRY_BODY_BY_ID: &str = "SELECT body FROM entry WHERE id = ?1 AND link_relation IS NULL";

pub const SQL_VERDICTS_BY_CAUSED_BY: &str = "SELECT seq, id, at, actor, act, conversation, turn, execution, runtime, because, caused_by, about, detail \
    FROM operational WHERE caused_by = ?1 AND act = 'review-verdict' ORDER BY seq";

pub const STATEMENTS: &[&str] = &[
    SQL_WHOLE_ACTS,
    SQL_ACT_BY_ID,
    SQL_STARTS_BY_CAUSED_BY,
    SQL_ACTS_BY_CAUSED_BY,
    SQL_CHILD_DELEGATED,
    SQL_STARTS_ON_HANDLE,
    SQL_FACTS_ON_HANDLE,
    SQL_NAMING_REF_INDEX_MANY,
    SQL_ENTRY_BODY_BY_ID,
    SQL_VERDICTS_BY_CAUSED_BY,
];

#[derive(Clone, Debug, PartialEq)]
pub struct OpAct {
    pub seq: i64,
    pub id: String,
    pub at: f64,
    pub actor: String,
    pub act: String,
    pub conversation: Option<String>,
    pub turn: Option<String>,
    pub execution: Option<String>,
    pub runtime: Option<String>,
    pub because: Option<String>,
    pub caused_by: Option<String>,
    pub about: Vec<String>,
    pub detail: Py,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RequirementProfile {
    pub solution: String,
    pub reasoning: String,
    pub relation: String,
    pub exploratory: bool,
    pub requires: Vec<String>,
}

impl RequirementProfile {
    pub fn to_py(&self) -> Py {
        pyjson::dict([
            ("solution", Py::str(&self.solution)),
            ("reasoning", Py::str(&self.reasoning)),
            ("relation", Py::str(&self.relation)),
            ("exploratory", Py::Bool(self.exploratory)),
            (
                "requires",
                Py::List(self.requires.iter().map(Py::str).collect()),
            ),
        ])
    }

    pub fn to_canonical_json_string(&self) -> String {
        // Python's json.dumps(r["requirements"], sort_keys=True)
        serde_json::json!({
            "exploratory": self.exploratory,
            "reasoning": self.reasoning,
            "relation": self.relation,
            "requires": self.requires,
            "solution": self.solution,
        })
        .to_string()
    }
}

pub fn requirement_profile(request: Option<&OpAct>, start: Option<&OpAct>) -> RequirementProfile {
    let rd = request.map(|r| &r.detail);
    let sd = start.map(|s| &s.detail);

    let rd_routing = rd.and_then(|d| d.get("routing"));
    let sd_routing = sd.and_then(|d| d.get("routing"));

    let rd_req = rd.and_then(|d| d.get("requirements"));
    let sd_req = sd.and_then(|d| d.get("requirements"));

    let routing_req = sd_routing
        .and_then(|r| r.get("requirements"))
        .or_else(|| rd_routing.and_then(|r| r.get("requirements")));

    let req = sd_req.or(routing_req).or(rd_req);

    let difficulty = sd_routing
        .and_then(|r| r.get("difficulty"))
        .or_else(|| rd_routing.and_then(|r| r.get("difficulty")))
        .or_else(|| rd.and_then(|d| d.get("difficulty")))
        .and_then(Py::as_str);

    let (compat_sol, compat_reas) = match difficulty {
        Some("mechanical") => ("specified", "light"),
        Some("bounded") => ("unstated", "substantial"),
        Some("routine") => ("specified", "substantial"),
        Some("complex") => ("open", "deep"),
        Some("architecture") => ("open", "deep"),
        Some("debugging") => ("open", "deep"),
        _ => ("unstated", "unstated"),
    };

    let get_val = |key: &str, default: &str| -> String {
        if let Some(r) = req
            && let Some(v) = r.get(key) {
                if let Py::Dict(_) = v {
                    if let Some(inner) = v.get("value")
                        && let Some(s) = inner.as_str() {
                            return s.to_owned();
                        }
                    return default.to_owned();
                }
                if let Some(s) = v.as_str() {
                    return s.to_owned();
                }
            }
        default.to_owned()
    };

    let get_bool = |key: &str, default: bool| -> bool {
        if let Some(r) = req
            && let Some(v) = r.get(key) {
                if let Py::Dict(_) = v {
                    if let Some(inner) = v.get("value")
                        && let Py::Bool(b) = inner {
                            return *b;
                        }
                    return default;
                }
                if let Py::Bool(b) = v {
                    return *b;
                }
            }
        default
    };

    let solution = get_val("solution", compat_sol);
    let reasoning = get_val("reasoning", compat_reas);
    let relation = get_val("relation", "new");
    let exploratory = get_bool("exploratory", false);

    let mut requires_set = BTreeSet::new();
    let requires_src = req
        .and_then(|r| r.get("requires"))
        .or_else(|| sd_routing.and_then(|r| r.get("requires")))
        .or_else(|| rd_routing.and_then(|r| r.get("requires")))
        .or_else(|| rd.and_then(|d| d.get("requires")));

    if let Some(Py::List(items)) = requires_src {
        for item in items {
            if let Some(s) = item.as_str() {
                requires_set.insert(s.to_owned());
            }
        }
    }

    RequirementProfile {
        solution,
        reasoning,
        relation,
        exploratory,
        requires: requires_set.into_iter().collect(),
    }
}

pub fn failure_class(because: Option<&str>, detail: Option<&Py>) -> &'static str {
    let d = detail;
    let ev = d.and_then(|d| d.get("runtime_evidence"));

    let kind = ev
        .and_then(|e| e.get("error_kind"))
        .and_then(Py::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let terminal = d
        .and_then(|d| d.get("terminal"))
        .and_then(Py::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let stop = ev
        .and_then(|e| e.get("stop_reason"))
        .and_then(Py::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();

    let because_str = because.unwrap_or("");
    let d_error = d
        .and_then(|d| d.get("error"))
        .and_then(Py::as_str)
        .unwrap_or("");
    let ev_error = ev
        .and_then(|e| e.get("error"))
        .and_then(Py::as_str)
        .unwrap_or("");
    let text = format!("{because_str} {d_error} {ev_error}").to_ascii_lowercase();

    let explicit = d
        .and_then(|d| d.get("failure_classification"))
        .and_then(Py::as_str);
    let before_start = d
        .and_then(|d| d.get("before_execution_started"))
        .is_some_and(Py::truthy);

    let is_quota_kind = matches!(kind.as_str(), "rate_limited" | "quota" | "quota_exhausted");
    let is_quota_explicit = explicit == Some("quota");
    let is_quota_text = before_start
        && (text.contains("every eligible runtime is exhausted")
            || text.contains("held after a quota failure")
            || text.contains("quota hold")
            || text.contains("hit its quota"));
    if is_quota_kind || is_quota_explicit || is_quota_text {
        return "quota";
    }

    if terminal == "cancelled" || stop == "cancelled" {
        return "cancelled";
    }

    if terminal == "interrupted" || kind == "server_restart" {
        return "interrupted";
    }

    let is_perm_kind = matches!(
        kind.as_str(),
        "permission_denied" | "consent_denied" | "permission_refused" | "consent_refused"
    );
    let is_perm_denied = ev.and_then(|e| e.get("denied")).is_some_and(Py::truthy);
    let is_perm_explicit = explicit == Some("permission");
    let is_perm_text = text.contains("permission denied")
        || text.contains("permission refused")
        || text.contains("consent refused")
        || text.contains("consent denied");
    if is_perm_kind || is_perm_denied || is_perm_explicit || is_perm_text {
        return "permission";
    }

    let requested = d.and_then(|d| d.get("requested"));
    let requested_requires = requested
        .and_then(|r| r.get("requires"))
        .is_some_and(Py::truthy);
    let is_cap_kind = kind == "capability_missing";
    let is_cap_explicit = explicit == Some("capability_missing");
    let is_cap_text = before_start
        && requested_requires
        && (text.contains("no available runtime can be given this work")
            || text.contains("no runtime left to choose from is known to have")
            || text.contains("unsupported")
            || text.contains("unknown capability")
            || text.contains("unconfirmed_capabilities")
            || text.contains("capability"));
    if is_cap_kind || is_cap_explicit || is_cap_text {
        return "capability_missing";
    }

    let terminated_by = d.and_then(|d| d.get("terminated_by")).is_some_and(Py::truthy);
    let is_infra_kind = matches!(kind.as_str(), "backend_exited" | "backend_unavailable");
    let is_timeout = kind.contains("timeout");
    let is_stopped_at_deadline = terminal == "stopped_at_deadline";
    let is_infra_explicit = explicit == Some("infrastructure");
    if terminated_by
        || is_infra_kind
        || is_timeout
        || is_stopped_at_deadline
        || before_start
        || is_infra_explicit
    {
        return "infrastructure";
    }

    if let Some(exp) = explicit
        && FAILURE_CLASSES.contains(&exp) {
            return match exp {
                "substantive" => "substantive",
                "infrastructure" => "infrastructure",
                "quota" => "quota",
                "permission" => "permission",
                "cancelled" => "cancelled",
                "interrupted" => "interrupted",
                "capability_missing" => "capability_missing",
                "no_claim" => "no_claim",
                _ => "unclassified",
            };
        }

    "unclassified"
}

pub fn validated_causes(causes: Option<&Py>, recorded_by: &str) -> Result<Py, String> {
    let Some(causes) = causes else {
        return Ok(Py::List(Vec::new()));
    };
    let Py::List(items) = causes else {
        return Err("causes must be a list".into());
    };
    let mut out = Vec::new();
    for (i, cause) in items.iter().enumerate() {
        let Py::Dict(_) = cause else {
            return Err(format!("causes[{i}] must be an object"));
        };
        let kind = cause.get("kind").and_then(Py::as_str).map(str::trim).unwrap_or("");
        if kind.is_empty() {
            return Err(format!("causes[{i}].kind must be a non-empty string"));
        }
        let certainty = cause.get("certainty").and_then(Py::as_str).unwrap_or("");
        if !CAUSE_CERTAINTIES.contains(&certainty) {
            return Err(format!("causes[{i}].certainty is finding or hypothesis"));
        }
        let evidence = cause.get("evidence").and_then(Py::as_str).map(str::trim).unwrap_or("");
        if evidence.is_empty() {
            return Err(format!("causes[{i}].evidence must name a record"));
        }
        out.push(pyjson::dict([
            ("kind", Py::str(kind)),
            ("certainty", Py::str(certainty)),
            ("recorded_by", Py::str(recorded_by)),
            ("evidence", Py::str(evidence)),
        ]));
    }
    Ok(Py::List(out))
}

pub fn terminal_causes(because: Option<&str>, detail: &Py, evidence: &str) -> Vec<Py> {
    let ev = detail.get("runtime_evidence");
    let kind = ev
        .and_then(|e| e.get("error_kind"))
        .and_then(Py::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let terminal = detail
        .get("terminal")
        .and_then(Py::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let classified = failure_class(because, Some(detail));
    let cause = if detail.get("terminated_by").is_some_and(Py::truthy)
        || kind == "server_restart"
        || terminal == "interrupted"
    {
        Some("environment")
    } else if matches!(classified, "quota" | "permission" | "capability_missing") {
        Some("runtime")
    } else if classified == "infrastructure" {
        Some(if matches!(kind.as_str(), "backend_exited" | "backend_unavailable")
            || kind.contains("timeout")
            || terminal == "stopped_at_deadline"
        {
            "runtime"
        } else {
            "environment"
        })
    } else {
        None
    };
    cause.into_iter().map(|kind| pyjson::dict([
        ("kind", Py::str(kind)),
        ("certainty", Py::str("finding")),
        ("recorded_by", Py::str("mentis")),
        ("evidence", Py::str(evidence)),
    ])).collect()
}

fn causes_on(act: &OpAct) -> Vec<Py> {
    let mut found = Vec::new();
    if let Some(Py::List(causes)) = act.detail.get("causes") {
        for cause in causes {
            let valid = matches!(cause, Py::Dict(_))
                && cause.get("kind").and_then(Py::as_str).is_some()
                && cause.get("certainty").and_then(Py::as_str)
                    .is_some_and(|v| CAUSE_CERTAINTIES.contains(&v))
                && cause.get("recorded_by").and_then(Py::as_str).is_some()
                && cause.get("evidence").and_then(Py::as_str).is_some();
            if valid && !found.contains(cause) {
                found.push(cause.clone());
            }
        }
    }
    if act.act == "delivery-failed" {
        for cause in terminal_causes(act.because.as_deref(), &act.detail, &act.id) {
            let same_attribution = found.iter().any(|held| {
                ["kind", "certainty", "recorded_by"]
                    .iter()
                    .all(|key| held.get(key) == cause.get(key))
            });
            if !same_attribution {
                found.push(cause);
            }
        }
    }
    found
}

fn first_line(text: &str) -> Option<String> {
    let head: String = text.chars().take(2000).collect();
    for line in head.split(['\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}']) {
        let kept: String = line
            .chars()
            .filter(|c| !matches!(c, '*' | '_' | '`' | '#' | '>'))
            .collect();
        let trimmed = kept.trim_matches([' ', '\t', '\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{1f}']);
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    None
}

fn fold_for_review(line: &str) -> Vec<u8> {
    line.chars()
        .map(|c| match c {
            c if c.is_ascii() => (c as u8).to_ascii_lowercase(),
            '\u{130}' | '\u{131}' => b'i',
            '\u{17f}' => b's',
            '\u{212a}' => b'k',
            c if is_word(c) => b'_',
            c if isspace(c) => b' ',
            _ => b'!',
        })
        .collect()
}

fn boundary(s: &[u8], at: usize) -> bool {
    let before = at > 0 && (s[at - 1].is_ascii_alphanumeric() || s[at - 1] == b'_');
    let after = at < s.len() && (s[at].is_ascii_alphanumeric() || s[at] == b'_');
    before != after
}

fn runs(s: &[u8], at: usize, f: impl Fn(u8) -> bool) -> Vec<usize> {
    let mut out = Vec::new();
    let mut j = at;
    while j < s.len() && f(s[j]) {
        j += 1;
        out.push(j);
    }
    out
}

fn ascii_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c | 0x1c..=0x1f)
}

fn review_brief(s: &[u8]) -> bool {
    fn tail(s: &[u8], at: usize) -> bool {
        let r = &s[at..];
        if r.starts_with(b"re-review") || r.starts_with(b"rereview") {
            return true;
        }
        if r.starts_with(b"reviewer") && boundary(s, at + 8) {
            return true;
        }
        if r.starts_with(b"review") && boundary(s, at + 6) {
            return true;
        }
        if r.starts_with(b"independent") {
            return runs(s, at + 11, ascii_space)
                .into_iter()
                .any(|e| s[e..].starts_with(b"check"));
        }
        false
    }
    const WORDS: [&[u8]; 15] = [
        b"please",
        b"now",
        b"then",
        b"next",
        b"do",
        b"a",
        b"an",
        b"the",
        b"code",
        b"second",
        b"final",
        b"fresh",
        b"full",
        b"independent",
        b"independently",
    ];
    fn words(s: &[u8], at: usize, memo: &mut Vec<Option<bool>>) -> bool {
        if let Some(v) = memo[at] {
            return v;
        }
        let mut got = tail(s, at);
        if !got {
            'w: for w in WORDS {
                if s[at..].starts_with(w) {
                    for e in runs(s, at + w.len(), ascii_space) {
                        if words(s, e, memo) {
                            got = true;
                            break 'w;
                        }
                    }
                }
            }
        }
        memo[at] = Some(got);
        got
    }
    fn mentions(
        s: &[u8],
        at: usize,
        memo: &mut Vec<Option<bool>>,
        wm: &mut Vec<Option<bool>>,
    ) -> bool {
        if let Some(v) = memo[at] {
            return v;
        }
        let mut got = words(s, at, wm);
        if !got && at < s.len() && s[at] == b'@' {
            'm: for e in runs(s, at + 1, |b| !ascii_space(b)) {
                for k in runs(s, e, |b| ascii_space(b) || b == b',' || b == b':') {
                    if mentions(s, k, memo, wm) {
                        got = true;
                        break 'm;
                    }
                }
            }
        }
        memo[at] = Some(got);
        got
    }
    let mut memo = vec![None; s.len() + 1];
    let mut wm = vec![None; s.len() + 1];
    mentions(s, 0, &mut memo, &mut wm)
}

fn review_anywhere(s: &[u8]) -> bool {
    for (word, len) in [(&b"re-review"[..], 9), (&b"independent check"[..], 17)] {
        for at in 0..s.len() {
            if s[at..].starts_with(word) && boundary(s, at) && boundary(s, at + len) {
                return true;
            }
        }
    }
    false
}

pub fn is_review(brief: Option<&str>, because: Option<&str>, persona_name: Option<&str>) -> bool {
    if let Some(name) = persona_name {
        let lowered = name.to_ascii_lowercase();
        if lowered.contains("review") {
            return true;
        }
    }
    for text in [brief, because].into_iter().flatten() {
        if let Some(line) = first_line(text) {
            let low = fold_for_review(&line);
            if review_brief(&low) || review_anywhere(&low) {
                return true;
            }
        }
    }
    false
}

fn parse_about(text: &str) -> Vec<String> {
    if let Some(Py::List(items)) = pyjson::loads(text) {
        items
            .into_iter()
            .filter_map(|i| match i {
                Py::Str(s) => Some(s),
                _ => None,
            })
            .collect()
    } else {
        Vec::new()
    }
}

fn row_to_op_act(row: &dyn mentis_record::Row) -> Result<OpAct, OpError> {
    let seq = row.value(0)?.integer().unwrap_or(0);
    let id = row.value(1)?.text().unwrap_or("").to_owned();
    let at = match row.value(2)? {
        mentis_record::Value::Integer(n) => n as f64,
        mentis_record::Value::Real(f) => f,
        _ => 0.0,
    };
    let actor = row.value(3)?.text().unwrap_or("").to_owned();
    let act = row.value(4)?.text().unwrap_or("").to_owned();
    let conversation = row.value(5)?.text().map(str::to_owned);
    let turn = row.value(6)?.text().map(str::to_owned);
    let execution = row.value(7)?.text().map(str::to_owned);
    let runtime = row.value(8)?.text().map(str::to_owned);
    let because = row.value(9)?.text().map(str::to_owned);
    let caused_by = row.value(10)?.text().map(str::to_owned);
    let about_str = row.value(11)?.text().unwrap_or("[]");
    let detail_str = row.value(12)?.text().unwrap_or("{}");

    let about = parse_about(about_str);
    let detail = pyjson::loads(detail_str).unwrap_or(Py::Dict(Vec::new()));

    Ok(OpAct {
        seq,
        id,
        at,
        actor,
        act,
        conversation,
        turn,
        execution,
        runtime,
        because,
        caused_by,
        about,
        detail,
    })
}

fn query_acts(scope: &mut dyn ReadScope, sql: &'static str, params: &[Param<'_>]) -> Result<Vec<OpAct>, OpError> {
    let mut acts = Vec::new();
    let mut err = None;
    scope.query(sql, params, &mut |row| {
        match row_to_op_act(row) {
            Ok(act) => acts.push(act),
            Err(e) => {
                err = Some(e);
                return Ok(Flow::Stop);
            }
        }
        Ok(Flow::Continue)
    })?;
    if let Some(e) = err {
        return Err(e);
    }
    Ok(acts)
}

fn load_act_by_id(scope: &mut dyn ReadScope, id: &str) -> Result<Option<OpAct>, OpError> {
    let mut acts = query_acts(scope, SQL_ACT_BY_ID, &[Param::Text(id)])?;
    Ok(acts.pop())
}

fn load_entry_body(scope: &mut dyn ReadScope, id: &str) -> Result<Option<Py>, OpError> {
    let mut body = None;
    scope.query(SQL_ENTRY_BODY_BY_ID, &[Param::Text(id)], &mut |row| {
        if let Some(text) = row.value(0)?.text() {
            body = pyjson::loads(text);
        }
        Ok(Flow::Stop)
    })?;
    Ok(body)
}

fn turn_text(scope: &mut dyn ReadScope, turn_id: &str) -> Result<Option<String>, OpError> {
    let Some(body) = load_entry_body(scope, turn_id)? else {
        return Ok(None);
    };
    let Some(parts) = body.get("parts").and_then(Py::as_list) else {
        return Ok(None);
    };
    let mut texts = Vec::new();
    for p in parts {
        if let Some(t) = p.get("text").and_then(Py::as_str) {
            texts.push(t);
        }
    }
    Ok(Some(texts.join(" ")))
}

fn persona_name(scope: &mut dyn ReadScope, persona_id: &str) -> Result<Option<String>, OpError> {
    let Some(body) = load_entry_body(scope, persona_id)? else {
        return Ok(None);
    };
    Ok(body.get("name").and_then(Py::as_str).map(String::from))
}

#[derive(Default)]
struct RequestCache {
    known: HashMap<String, Option<OpAct>>,
}

impl RequestCache {
    fn new() -> Self {
        Self {
            known: HashMap::new(),
        }
    }

    fn get(&mut self, scope: &mut dyn ReadScope, id: &str) -> Result<Option<&OpAct>, OpError> {
        if !self.known.contains_key(id) {
            let act = load_act_by_id(scope, id)?;
            let is_req = act.as_ref().is_some_and(|a| a.act == "expectation-recorded");
            self.known.insert(id.to_owned(), if is_req { act } else { None });
        }
        Ok(self.known.get(id).and_then(|opt| opt.as_ref()))
    }

    fn contains_key(&mut self, scope: &mut dyn ReadScope, id: &str) -> Result<bool, OpError> {
        Ok(self.get(scope, id)?.is_some())
    }
}

fn enclosing_work(
    scope: &mut dyn ReadScope,
    exp: &OpAct,
) -> Result<Option<String>, OpError> {
    let mut current = exp.caused_by.clone();
    let mut seen = Vec::new();
    while let Some(id) = current.filter(|id| !id.is_empty() && !seen.contains(id) && seen.len() < 64) {
        seen.push(id.clone());
        let Some(act) = load_act_by_id(scope, &id)? else {
            return Ok(None);
        };
        if act.act == "expectation-recorded" {
            return Ok(Some(act.id));
        }
        current = act.caused_by;
    }
    Ok(None)
}

fn is_review_work(
    scope: &mut dyn ReadScope,
    ra: &OpAct,
) -> Result<bool, OpError> {
    let d = &ra.detail;
    let repo = d.get("repository");
    if repo.and_then(|r| r.get("review_of")).is_some_and(Py::truthy) {
        return Ok(true);
    }
    let mut persona = d.get("persona").cloned();
    if persona.is_none()
        && let Some(cause) = ra.caused_by.as_deref() {
            let children = query_acts(scope, SQL_CHILD_DELEGATED, &[Param::Text(cause)])?;
            for c in children {
                if c.about.first().map(String::as_str) == Some(&ra.id)
                    && let Some(p) = c.detail.get("persona") {
                        persona = Some(p.clone());
                        break;
                    }
            }
        }
    let p_name = if let Some(p_id) = persona.as_ref().and_then(Py::as_str) {
        persona_name(scope, p_id)?
    } else {
        None
    };
    let brief = if let Some(t_id) = ra.turn.as_deref() {
        turn_text(scope, t_id)?
    } else {
        None
    };
    Ok(is_review(brief.as_deref(), ra.because.as_deref(), p_name.as_deref()))
}

#[derive(Clone, Debug, PartialEq)]
pub struct AttemptRow {
    pub started: Option<String>,
    pub execution: Option<String>,
    pub expectation: Option<String>,
    pub participant: Option<String>,
    pub runtime: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub requirements: RequirementProfile,
    pub level: Option<String>,
    pub failure_class: Option<String>,
    pub evidence: Vec<String>,
    pub causes: Vec<Py>,
    pub outcome_unclaimed: Option<Py>,
    pub reconciled_by: Vec<String>,
    pub before_start: bool,
    pub review_verdict: Option<String>,
    pub owner_verdict: Option<String>,
    pub facts: Vec<String>,
}

fn _attempts(
    acts: &[OpAct],
    positions: &HashMap<String, usize>,
    requests: &HashMap<String, OpAct>,
    verdicts: &HashMap<String, Vec<OpAct>>,
) -> Vec<AttemptRow> {
    let mut attempts = Vec::new();
    let mut by_start = HashMap::new();

    for a in acts {
        if a.act != "execution-started" {
            continue;
        }
        let mut request = a.caused_by.clone();
        if !request.as_ref().is_some_and(|r| requests.contains_key(r))
            && let Some(req_about) = a.about.iter().find(|r| requests.contains_key(r.as_str())) {
                request = Some(req_about.clone());
            }
        let d = &a.detail;
        let model = d.get("effective_model").and_then(Py::as_str).map(String::from);
        let effort = d
            .get("selected_effort")
            .or_else(|| d.get("requested_effort"))
            .and_then(Py::as_str)
            .map(String::from);
        let req_profile = requirement_profile(
            request.as_deref().and_then(|r| requests.get(r)),
            Some(a),
        );
        let row = AttemptRow {
            started: Some(a.id.clone()),
            execution: a.execution.clone(),
            expectation: request,
            participant: Some(a.actor.clone()),
            runtime: a.runtime.clone(),
            model,
            effort,
            requirements: req_profile,
            level: None,
            failure_class: None,
            evidence: Vec::new(),
            causes: Vec::new(),
            outcome_unclaimed: None,
            reconciled_by: Vec::new(),
            before_start: false,
            review_verdict: None,
            owner_verdict: None,
            facts: Vec::new(),
        };
        let idx = attempts.len();
        attempts.push(row);
        by_start.insert(a.id.clone(), idx);
    }

    let mut by_request: HashMap<Option<String>, Vec<usize>> = HashMap::new();
    let mut by_execution: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, row) in attempts.iter().enumerate() {
        by_request.entry(row.expectation.clone()).or_default().push(idx);
        if let Some(exec) = &row.execution {
            by_execution.entry(exec.clone()).or_default().push(idx);
        }
    }
    let mut attributed = by_start.clone();

    let preceding = |rows: &[usize], act_id: &str, attempts: &[AttemptRow]| -> Option<usize> {
        let act_pos = positions.get(act_id)?;
        for &r in rows.iter().rev() {
            if let Some(s) = attempts[r].started.as_deref()
                && let Some(sp) = positions.get(s)
                    && sp <= act_pos {
                        return Some(r);
                    }
        }
        None
    };

    let target = |a: &OpAct, attempts: &[AttemptRow], attributed: &HashMap<String, usize>| -> Option<usize> {
        let d = &a.detail;
        if let Some(rf) = d.get("reconciled_from").and_then(Py::as_str)
            && let Some(idx) = attributed.get(rf) {
                return Some(*idx);
            }
        if let Some(cause) = a.caused_by.as_deref()
            && let Some(idx) = by_start.get(cause) {
                return Some(*idx);
            }
        let execution = a.execution.as_deref().or_else(|| d.get("claimed_by").and_then(Py::as_str));
        let exec_rows = execution.and_then(|e| by_execution.get(e));
        let rows = exec_rows?;
        if let Some(cause) = a.caused_by.as_deref()
            && requests.contains_key(cause) {
                let filtered: Vec<usize> = rows
                    .iter()
                    .copied()
                    .filter(|&r| attempts[r].expectation.as_deref() == Some(cause))
                    .collect();
                return preceding(&filtered, &a.id, attempts);
            }
        preceding(rows, &a.id, attempts)
    };

    let mut facts: HashMap<usize, Vec<String>> = HashMap::new();
    for a in acts {
        if !FACTS.contains(&a.act.as_str()) {
            continue;
        }
        let d = &a.detail;
        let mut row_idx = target(a, &attempts, &attributed);
        if row_idx.is_none() && a.act == "delivery-failed" && d.get("before_execution_started").is_some_and(Py::truthy) {
            let request = a.caused_by.clone();
            let runtime = a.runtime.clone().or_else(|| {
                d.get("requested")
                    .and_then(|r| r.get("runtime"))
                    .and_then(Py::as_str)
                    .map(String::from)
            });
            let req_profile = requirement_profile(
                request.as_deref().and_then(|r| requests.get(r)),
                None,
            );
            let before_start_row = AttemptRow {
                started: None,
                execution: None,
                expectation: request,
                participant: Some(a.actor.clone()),
                runtime,
                model: None,
                effort: None,
                requirements: req_profile,
                level: None,
                failure_class: None,
                evidence: Vec::new(),
                causes: Vec::new(),
                outcome_unclaimed: None,
                reconciled_by: Vec::new(),
                before_start: true,
                review_verdict: None,
                owner_verdict: None,
                facts: Vec::new(),
            };
            let new_idx = attempts.len();
            attempts.push(before_start_row);
            row_idx = Some(new_idx);
        }
        if row_idx.is_none() && a.act == "expectation-met"
            && let Some(rows) = by_request.get(&a.caused_by) {
                row_idx = preceding(rows, &a.id, &attempts);
            }
        if let Some(idx) = row_idx {
            attributed.insert(a.id.clone(), idx);
            facts.entry(idx).or_default().push(a.id.clone());
        }
    }

    for a in acts {
        if a.act != RESULT_VERDICT {
            continue;
        }
        let d = &a.detail;
        let request = a
            .about
            .iter()
            .find(|r| requests.contains_key(r.as_str()))
            .cloned()
            .or_else(|| a.caused_by.clone());
        let row_idx = if let Some(res) = d.get("result").and_then(Py::as_str) {
            attributed.get(res).copied()
        } else {
            request.as_ref().and_then(|r| by_request.get(&Some(r.clone()))).and_then(|rows| preceding(rows, &a.id, &attempts))
        };
        if let Some(idx) = row_idx
            && attempts[idx].expectation == request {
                facts.entry(idx).or_default().push(a.id.clone());
            }
    }

    for (request, reviews) in verdicts {
        for a in reviews {
            if !positions.contains_key(&a.id) {
                continue;
            }
            let review_request = a
                .about
                .iter()
                .find(|r| requests.contains_key(r.as_str()))
                .cloned()
                .or_else(|| a.caused_by.clone());
            let anchor_act_id = review_request
                .as_deref()
                .filter(|r| requests.contains_key(*r))
                .unwrap_or(&a.id);
            if let Some(req_rows) = by_request.get(&Some(request.clone()))
                && let Some(idx) = preceding(req_rows, anchor_act_id, &attempts)
                    && !a.actor.is_empty()
                        && Some(&a.actor) != attempts[idx].participant.as_ref()
                        && (a.execution.is_none() || a.execution != attempts[idx].execution)
                    {
                        facts.entry(idx).or_default().push(a.id.clone());
                    }
        }
    }

    let acts_map: HashMap<&str, &OpAct> = acts.iter().map(|a| (a.id.as_str(), a)).collect();

    for (idx, attempt) in attempts.iter_mut().enumerate() {
        let mut own_ids = facts.remove(&idx).unwrap_or_default();
        own_ids.sort_by_key(|id| positions.get(id).copied().unwrap_or(0));
        attempt.evidence = own_ids.clone();

        let mut levels = HashSet::new();
        let mut latest_review: Option<String> = None;
        let mut latest_owner: Option<String> = None;
        let mut failures: Vec<&OpAct> = Vec::new();
        let mut ended: Vec<&OpAct> = Vec::new();
        let mut stopped = false;

        for id in &own_ids {
            let Some(a) = acts_map.get(id.as_str()) else {
                continue;
            };
            let d = &a.detail;
            for cause in causes_on(a) {
                if !attempt.causes.contains(&cause) {
                    attempt.causes.push(cause);
                }
            }
            match a.act.as_str() {
                "outcome-claimed" => {
                    levels.insert("claimed");
                }
                "expectation-met" => {
                    levels.insert("recorded");
                    if let Some(rb) = d.get("reconciled_by").and_then(Py::as_str) {
                        attempt.reconciled_by.push(rb.to_owned());
                    }
                }
                "review-verdict" => {
                    latest_review = d.get("verdict").and_then(Py::as_str).map(String::from);
                }
                "result-verdict" => {
                    latest_owner = d.get("verdict").and_then(Py::as_str).map(String::from);
                }
                "delivery-failed" => {
                    failures.push(*a);
                    ended.push(*a);
                }
                "result-returned" | "result-recovered" => {
                    ended.push(*a);
                }
                "execution-stop-asked" => {
                    stopped = true;
                }
                _ => {}
            }
        }

        if latest_review.as_deref() == Some("pass") {
            levels.insert("verified");
        }

        let level = ["verified", "recorded", "claimed"]
            .into_iter()
            .find(|l| levels.contains(l));
        let mut final_level = level.map(String::from);
        if let Some(ov) = latest_owner.as_deref()
            && (ov == "accepted" || ov == "rejected") {
                final_level = Some(format!("owner_{ov}"));
            }
        attempt.level = final_level;
        attempt.review_verdict = latest_review.clone();
        attempt.owner_verdict = latest_owner.clone();

        let mut facts_list = Vec::new();
        for l in ["claimed", "recorded", "verified"] {
            if levels.contains(l) {
                facts_list.push(l.to_owned());
            }
        }
        attempt.facts = facts_list;

        let no_claim = !attempt.before_start
            && !ended.is_empty()
            && !levels.iter().any(|level| matches!(*level, "claimed" | "recorded" | "verified"));
        if no_claim {
            let unclaimed = ended.last()
                .and_then(|a| a.detail.get("outcome_unclaimed"))
                .cloned()
                .filter(|v| matches!(v, Py::Dict(_)))
                .unwrap_or_else(|| pyjson::dict([("kind", Py::str("missing"))]));
            attempt.outcome_unclaimed = Some(unclaimed);
            if attempt.level.is_none() {
                attempt.level = Some("no_claim".to_owned());
            }
        }

        if latest_owner.as_deref() == Some("rejected")
            || (latest_owner.is_none() && latest_review.as_deref() == Some("block"))
        {
            attempt.failure_class = Some("substantive".to_owned());
        } else if stopped {
            attempt.failure_class = Some("cancelled".to_owned());
        } else if let Some(last_fail) = failures.last() {
            let fc = failure_class(last_fail.because.as_deref(), Some(&last_fail.detail));
            attempt.failure_class = Some(fc.to_owned());
        } else if no_claim && attempt.level.as_deref() == Some("no_claim") {
            attempt.failure_class = Some("no_claim".to_owned());
        }
    }

    attempts.sort_by_key(|r| {
        let key_id = r
            .started
            .as_deref()
            .or_else(|| r.evidence.first().map(String::as_str))
            .unwrap_or("");
        positions.get(key_id).copied().unwrap_or(0)
    });

    attempts
}

#[allow(clippy::type_complexity)]
fn _whole_reads(scope: &mut dyn ReadScope) -> Result<(Vec<OpAct>, HashMap<String, usize>, HashMap<String, OpAct>, HashMap<String, Vec<OpAct>>), OpError> {
    let acts = query_acts(scope, SQL_WHOLE_ACTS, &[])?;
    let mut positions = HashMap::with_capacity(acts.len());
    let mut requests = HashMap::new();
    for (i, a) in acts.iter().enumerate() {
        positions.insert(a.id.clone(), i);
        if a.act == "expectation-recorded" {
            requests.insert(a.id.clone(), a.clone());
        }
    }

    let mut verdicts: HashMap<String, Vec<OpAct>> = HashMap::new();

    for v in &acts {
        if v.act != REVIEW_VERDICT {
            continue;
        }
        let r = v
            .about
            .first()
            .cloned()
            .or_else(|| v.caused_by.clone());
        let Some(rid) = r else {
            continue;
        };
        let Some(ra) = requests.get(&rid).cloned() else {
            continue;
        };
        if !is_review_work(scope, &ra)? {
            continue;
        }
        let mut targets = HashSet::new();
        if let Some(enc) = enclosing_work(scope, &ra)? {
            targets.insert(enc);
        }
        let repo = ra.detail.get("repository");
        if let Some(rev_of) = repo.and_then(|r| r.get("review_of")).and_then(Py::as_str) {
            targets.insert(rev_of.to_owned());
        }
        targets.remove(&rid);
        for t in targets {
            verdicts.entry(t).or_default().push(v.clone());
        }
    }

    Ok((acts, positions, requests, verdicts))
}

fn own_acts(scope: &mut dyn ReadScope, expectation: &str) -> Result<Vec<OpAct>, OpError> {
    let mut out = Vec::new();
    let mut queue = vec![expectation.to_owned()];
    let mut seen = HashSet::new();
    seen.insert(expectation.to_owned());

    while let Some(parent) = queue.pop() {
        let children = query_acts(scope, SQL_ACTS_BY_CAUSED_BY, &[Param::Text(&parent)])?;
        for child in children {
            if seen.insert(child.id.clone()) {
                if child.act != "expectation-recorded" {
                    queue.push(child.id.clone());
                }
                out.push(child);
            }
        }
    }
    Ok(out)
}

fn naming_in_ref_index(
    scope: &mut dyn ReadScope,
    target: &str,
    kinds: &[&str],
) -> Result<Vec<OpAct>, OpError> {
    let kinds_json = serde_json::to_string(kinds).map_err(|e| python_says(&e.to_string()))?;
    query_acts(
        scope,
        SQL_NAMING_REF_INDEX_MANY,
        &[Param::Text(target), Param::Text(&kinds_json)],
    )
}

fn _scoped_verdicts(
    scope: &mut dyn ReadScope,
    expectation: &str,
    own: &[OpAct],
) -> Result<Vec<OpAct>, OpError> {
    let mut candidates: HashMap<String, OpAct> = HashMap::new();
    for a in own {
        if a.act == "expectation-recorded" {
            candidates.insert(a.id.clone(), a.clone());
        }
    }
    let naming = naming_in_ref_index(scope, expectation, &["detail:expectation-recorded"])?;
    for a in naming {
        let repo = a.detail.get("repository");
        if repo.and_then(|r| r.get("review_of")).and_then(Py::as_str) == Some(expectation) {
            candidates.insert(a.id.clone(), a);
        }
    }
    let mut found: HashMap<String, OpAct> = HashMap::new();

    for (rid, ra) in &candidates {
        if rid == expectation {
            continue;
        }
        let repo = ra.detail.get("repository");
        let rev_of = repo.and_then(|r| r.get("review_of")).and_then(Py::as_str);
        let enc = enclosing_work(scope, ra)?;
        if rev_of != Some(expectation) && enc.as_deref() != Some(expectation) {
            continue;
        }
        if !is_review_work(scope, ra)? {
            continue;
        }

        let caused_verdicts = query_acts(scope, SQL_VERDICTS_BY_CAUSED_BY, &[Param::Text(rid)])?;
        let about_verdicts = naming_in_ref_index(scope, rid, &["act:review-verdict"])?;

        for v in caused_verdicts.into_iter().chain(about_verdicts) {
            let target_req = v.about.first().cloned().or_else(|| v.caused_by.clone());
            if target_req.as_deref() == Some(rid.as_str()) {
                found.insert(v.id.clone(), v);
            }
        }
    }

    if found.is_empty() {
        return Ok(Vec::new());
    }
    let mut list: Vec<OpAct> = found.into_values().collect();
    list.sort_by_key(|v| v.seq);
    Ok(list)
}

#[allow(clippy::type_complexity)]
fn _scoped_reads(
    scope: &mut dyn ReadScope,
    expectation: &str,
) -> Result<(Vec<OpAct>, HashMap<String, usize>, HashMap<String, OpAct>, HashMap<String, Vec<OpAct>>), OpError> {
    let mut got: HashMap<String, OpAct> = HashMap::new();
    let mut pending: Vec<String> = Vec::new();
    let mut asked: HashSet<(String, String)> = HashSet::new();
    let mut exact: HashSet<String> = HashSet::new();
    let mut requests_cache = RequestCache::new();

    let take = |a: Option<OpAct>, must: bool, got: &mut HashMap<String, OpAct>, pending: &mut Vec<String>, exact: &mut HashSet<String>| {
        let Some(a) = a else {
            return;
        };
        if !ACTS_FILTER.contains(&a.act.as_str()) {
            return;
        }
        if must && exact.insert(a.id.clone())
            && got.contains_key(&a.id) {
                pending.push(a.id.clone());
            }
        if !got.contains_key(&a.id) {
            got.insert(a.id.clone(), a.clone());
            pending.push(a.id);
        }
    };

    let exp_act = load_act_by_id(scope, expectation)?;
    take(exp_act, false, &mut got, &mut pending, &mut exact);

    if asked.insert(("request".to_owned(), expectation.to_owned())) {
        let starts = query_acts(scope, SQL_STARTS_BY_CAUSED_BY, &[Param::Text(expectation)])?;
        for s in starts {
            take(Some(s), false, &mut got, &mut pending, &mut exact);
        }
    }

    let about_naming = naming_in_ref_index(
        scope,
        expectation,
        &[
            "act:execution-started",
            "act:result-verdict",
            "act:outcome-claimed",
            "act:expectation-met",
            "act:delivery-failed",
            "act:result-returned",
            "act:result-recovered",
            "act:execution-stop-asked",
        ],
    )?;
    for a in about_naming {
        take(Some(a), false, &mut got, &mut pending, &mut exact);
    }

    let own = own_acts(scope, expectation)?;
    for a in &own {
        take(Some(a.clone()), false, &mut got, &mut pending, &mut exact);
    }

    let mine: Vec<OpAct> = got.values().filter(|a| a.act == "execution-started").cloned().collect();
    for s in &mine {
        let children = query_acts(scope, SQL_ACTS_BY_CAUSED_BY, &[Param::Text(&s.id)])?;
        for b in children {
            take(Some(b), false, &mut got, &mut pending, &mut exact);
        }
    }

    let mut handles: BTreeSet<String> = BTreeSet::new();
    for s in &mine {
        if let Some(h) = &s.execution
            && !h.is_empty() {
                handles.insert(h.clone());
            }
    }

    for h in handles {
        if asked.insert(("handle".to_owned(), h.clone())) {
            let starts = query_acts(scope, SQL_STARTS_ON_HANDLE, &[Param::Text(&h)])?;
            for s in starts {
                take(Some(s), false, &mut got, &mut pending, &mut exact);
            }
        }
        let facts_acts = query_acts(scope, SQL_FACTS_ON_HANDLE, &[Param::Text(&h)])?;
        for a in facts_acts {
            take(Some(a), false, &mut got, &mut pending, &mut exact);
        }
    }

    while let Some(pid) = pending.pop() {
        let Some(a) = got.get(&pid).cloned() else {
            continue;
        };
        let d = &a.detail;
        if !FACTS.contains(&a.act.as_str()) {
            if a.act == RESULT_VERDICT
                && let Some(res) = d.get("result").and_then(Py::as_str) {
                    let res_act = load_act_by_id(scope, res)?;
                    take(res_act, false, &mut got, &mut pending, &mut exact);
                }
            continue;
        }

        if let Some(rf) = d.get("reconciled_from").and_then(Py::as_str) {
            let rf_act = load_act_by_id(scope, rf)?;
            take(rf_act, true, &mut got, &mut pending, &mut exact);
        }

        let cause = a.caused_by.clone();
        if let Some(c) = cause.as_deref() {
            let cause_act = load_act_by_id(scope, c)?;
            if cause_act.as_ref().is_some_and(|ca| ca.act == "execution-started") {
                take(cause_act, false, &mut got, &mut pending, &mut exact);
            }
        }

        let must = exact.contains(&a.id);
        let cause_not_in_requests = match cause.as_deref() {
            Some(c) => !requests_cache.contains_key(scope, c)?,
            None => true,
        };

        if must || cause.as_deref() == Some(expectation) || cause_not_in_requests {
            let h = a.execution.clone().or_else(|| d.get("claimed_by").and_then(Py::as_str).map(String::from));
            if let Some(handle) = h
                && !handle.is_empty() && asked.insert(("handle".to_owned(), handle.clone())) {
                    let starts = query_acts(scope, SQL_STARTS_ON_HANDLE, &[Param::Text(&handle)])?;
                    for s in starts {
                        take(Some(s), false, &mut got, &mut pending, &mut exact);
                    }
                }
        }

        if must && a.act == "expectation-met"
            && let Some(c) = cause.as_deref()
                && asked.insert(("request".to_owned(), c.to_owned())) {
                    let starts = query_acts(scope, SQL_STARTS_BY_CAUSED_BY, &[Param::Text(c)])?;
                    for s in starts {
                        take(Some(s), false, &mut got, &mut pending, &mut exact);
                    }
                    let naming = naming_in_ref_index(scope, c, &["act:execution-started"])?;
                    for s in naming {
                        take(Some(s), false, &mut got, &mut pending, &mut exact);
                    }
                }
    }

    let verdicts = _scoped_verdicts(scope, expectation, &own)?;
    for v in &verdicts {
        let mut r = None;
        for item in &v.about {
            if requests_cache.contains_key(scope, item).unwrap_or(false) {
                r = Some(item.clone());
                break;
            }
        }
        let r = r.or_else(|| v.caused_by.clone());
        if let Some(rid) = r
            && requests_cache.contains_key(scope, &rid)?
                && let Some(req_act) = requests_cache.get(scope, &rid)? {
                    got.entry(req_act.id.clone()).or_insert_with(|| req_act.clone());
                }
    }

    let mut sorted_acts: Vec<OpAct> = got.into_values().collect();
    sorted_acts.sort_by_key(|a| a.seq);

    let mut positions = HashMap::with_capacity(sorted_acts.len() + verdicts.len());
    let mut requests = HashMap::new();
    for (i, a) in sorted_acts.iter().enumerate() {
        positions.insert(a.id.clone(), i);
        if a.act == "expectation-recorded" {
            requests.insert(a.id.clone(), a.clone());
        }
    }

    let mut verdicts_map = HashMap::new();
    verdicts_map.insert(expectation.to_owned(), verdicts);

    Ok((sorted_acts, positions, requests, verdicts_map))
}

pub fn per_execution(
    scope: &mut dyn ReadScope,
    expectation: Option<&str>,
) -> Result<Vec<AttemptRow>, OpError> {
    let (acts, positions, requests, verdicts) = match expectation {
        Some(exp) => _scoped_reads(scope, exp)?,
        None => _whole_reads(scope)?,
    };
    let rows = _attempts(&acts, &positions, &requests, &verdicts);
    Ok(rows
        .into_iter()
        .filter(|r| expectation.is_none() || r.expectation.as_deref() == expectation)
        .collect())
}

pub fn classify(
    scope: &mut dyn ReadScope,
    execution: &str,
) -> Result<Option<AttemptRow>, OpError> {
    let rows = per_execution(scope, None)?;
    let matching: Vec<AttemptRow> = rows
        .into_iter()
        .filter(|r| r.started.as_deref() == Some(execution) || r.execution.as_deref() == Some(execution))
        .collect();
    Ok(matching.into_iter().last())
}

pub fn substantive_failure(
    scope: &mut dyn ReadScope,
    expectation: &str,
) -> Result<Option<AttemptRow>, OpError> {
    let rows = per_execution(scope, Some(expectation))?;
    let latest = rows.into_iter().last();
    Ok(latest.filter(|r| r.failure_class.as_deref() == Some("substantive")))
}

#[derive(Clone, Debug, Default)]
struct ModelGroupCounts {
    runtime: Option<String>,
    model: Option<String>,
    requirements: RequirementProfile,
    attempts: u64,
    before_start: u64,
    facts_claimed: u64,
    facts_recorded: u64,
    facts_verified: u64,
    levels_claimed: u64,
    levels_recorded: u64,
    levels_verified: u64,
    levels_owner_accepted: u64,
    levels_owner_rejected: u64,
    levels_no_claim: u64,
    levels_none: u64,
    failures_substantive: u64,
    failures_infrastructure: u64,
    failures_quota: u64,
    failures_permission: u64,
    failures_cancelled: u64,
    failures_interrupted: u64,
    failures_capability_missing: u64,
    failures_no_claim: u64,
    failures_unclassified: u64,
}

impl ModelGroupCounts {
    fn to_py(&self) -> Py {
        pyjson::dict([
            ("runtime", Py::opt_str(self.runtime.as_deref())),
            ("model", Py::opt_str(self.model.as_deref())),
            ("requirements", self.requirements.to_py()),
            ("attempts", Py::int(self.attempts)),
            ("before_start", Py::int(self.before_start)),
            (
                "facts",
                pyjson::dict([
                    ("claimed", Py::int(self.facts_claimed)),
                    ("recorded", Py::int(self.facts_recorded)),
                    ("verified", Py::int(self.facts_verified)),
                ]),
            ),
            (
                "levels",
                pyjson::dict([
                    ("claimed", Py::int(self.levels_claimed)),
                    ("recorded", Py::int(self.levels_recorded)),
                    ("verified", Py::int(self.levels_verified)),
                    ("owner_accepted", Py::int(self.levels_owner_accepted)),
                    ("owner_rejected", Py::int(self.levels_owner_rejected)),
                    ("no_claim", Py::int(self.levels_no_claim)),
                    ("none", Py::int(self.levels_none)),
                ]),
            ),
            (
                "failures",
                pyjson::dict([
                    ("substantive", Py::int(self.failures_substantive)),
                    ("infrastructure", Py::int(self.failures_infrastructure)),
                    ("quota", Py::int(self.failures_quota)),
                    ("permission", Py::int(self.failures_permission)),
                    ("cancelled", Py::int(self.failures_cancelled)),
                    ("interrupted", Py::int(self.failures_interrupted)),
                    ("capability_missing", Py::int(self.failures_capability_missing)),
                    ("no_claim", Py::int(self.failures_no_claim)),
                    ("unclassified", Py::int(self.failures_unclassified)),
                ]),
            ),
        ])
    }
}

pub fn report(
    scope: &mut dyn ReadScope,
    runtime: Option<&str>,
    model: Option<&str>,
    expectation: Option<&str>,
) -> Result<Py, OpError> {
    let rows = per_execution(scope, expectation)?;
    let mut order = Vec::new();
    let mut groups: HashMap<(Option<String>, Option<String>, String), ModelGroupCounts> = HashMap::new();

    for row in rows {
        if runtime.is_some() && row.runtime.as_deref() != runtime {
            continue;
        }
        if model.is_some() && row.model.as_deref() != model {
            continue;
        }
        let req_json = row.requirements.to_canonical_json_string();
        let key = (row.runtime.clone(), row.model.clone(), req_json);

        if !groups.contains_key(&key) {
            order.push(key.clone());
            groups.insert(
                key.clone(),
                ModelGroupCounts {
                    runtime: row.runtime.clone(),
                    model: row.model.clone(),
                    requirements: row.requirements.clone(),
                    ..Default::default()
                },
            );
        }
        let g = groups.get_mut(&key).unwrap();
        g.attempts += 1;
        if row.before_start {
            g.before_start += 1;
        }
        match row.level.as_deref() {
            Some("claimed") => g.levels_claimed += 1,
            Some("recorded") => g.levels_recorded += 1,
            Some("verified") => g.levels_verified += 1,
            Some("owner_accepted") => g.levels_owner_accepted += 1,
            Some("owner_rejected") => g.levels_owner_rejected += 1,
            Some("no_claim") => g.levels_no_claim += 1,
            _ => g.levels_none += 1,
        }
        for fact in &row.facts {
            match fact.as_str() {
                "claimed" => g.facts_claimed += 1,
                "recorded" => g.facts_recorded += 1,
                "verified" => g.facts_verified += 1,
                _ => {}
            }
        }
        if let Some(fc) = row.failure_class.as_deref() {
            match fc {
                "substantive" => g.failures_substantive += 1,
                "infrastructure" => g.failures_infrastructure += 1,
                "quota" => g.failures_quota += 1,
                "permission" => g.failures_permission += 1,
                "cancelled" => g.failures_cancelled += 1,
                "interrupted" => g.failures_interrupted += 1,
                "capability_missing" => g.failures_capability_missing += 1,
                "no_claim" => g.failures_no_claim += 1,
                _ => g.failures_unclassified += 1,
            }
        }
    }

    let mut models_py = Vec::with_capacity(order.len());
    let mut total_attempts: u64 = 0;
    for key in order {
        if let Some(g) = groups.get(&key) {
            total_attempts += g.attempts;
            models_py.push(g.to_py());
        }
    }

    Ok(pyjson::dict([
        ("models", Py::List(models_py)),
        ("attempts", Py::int(total_attempts)),
    ]))
}

#[derive(Clone, Debug, Default)]
pub struct ModelEvidenceArgs {
    pub runtime: Option<String>,
    pub model: Option<String>,
    pub expectation: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ModelEvidence;

impl ReadOp for ModelEvidence {
    type Args = ModelEvidenceArgs;
    type Row = ViewRow;
    const NAME: &'static str = "model-evidence";
    const BUDGET: Budget = Budget { statements: 256 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<Self::Args>,
    ) -> Result<ReadAnswer<Self::Row>, OpError> {
        let answer_py = report(
            scope,
            request.args.runtime.as_deref(),
            request.args.model.as_deref(),
            request.args.expectation.as_deref(),
        )?;
        Ok(ReadAnswer {
            as_of: scope.position(),
            rows: vec![ViewRow(answer_py)],
            more: None,
            not_searched: Vec::new(),
        })
    }
}

#[cfg(test)]
mod cause_tests {
    use super::*;

    fn act(seq: i64, id: &str, name: &str, caused_by: Option<&str>, detail: Py) -> OpAct {
        OpAct {
            seq,
            id: id.into(),
            at: seq as f64,
            actor: "builder".into(),
            act: name.into(),
            conversation: None,
            turn: None,
            execution: (name != "expectation-recorded").then(|| "run-1".into()),
            runtime: (name == "execution-started").then(|| "codex".into()),
            because: None,
            caused_by: caused_by.map(str::to_owned),
            about: Vec::new(),
            detail,
        }
    }

    #[test]
    fn an_unclaimed_terminal_keeps_multiple_open_vocabulary_causes() {
        let request = act(1, "opr-work", "expectation-recorded", None, pyjson::dict([]));
        let start = act(2, "opr-start", "execution-started", Some("opr-work"),
            pyjson::dict([("effective_model", Py::str("model-a"))]));
        let end = act(3, "opr-end", "delivery-failed", Some("opr-start"), pyjson::dict([
            ("terminal", Py::str("failed")),
            ("outcome_unclaimed", pyjson::dict([("kind", Py::str("unterminated"))])),
            ("runtime_evidence", pyjson::dict([("error_kind", Py::str("backend_exited"))])),
            ("causes", Py::List(vec![
                pyjson::dict([
                    ("kind", Py::str("future-cause")),
                    ("certainty", Py::str("hypothesis")),
                    ("recorded_by", Py::str("reviewer")),
                    ("evidence", Py::str("opr-finding")),
                ]),
                pyjson::dict([
                    ("kind", Py::str("runtime")),
                    ("certainty", Py::str("finding")),
                    ("recorded_by", Py::str("mentis")),
                    ("evidence", Py::str("opr-start")),
                ]),
            ])),
        ]));
        let acts = vec![request.clone(), start, end];
        let positions = acts.iter().enumerate().map(|(i, a)| (a.id.clone(), i)).collect();
        let requests = HashMap::from([(request.id.clone(), request)]);
        let rows = _attempts(&acts, &positions, &requests, &HashMap::new());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].level.as_deref(), Some("no_claim"));
        assert_eq!(rows[0].failure_class.as_deref(), Some("infrastructure"));
        assert_eq!(rows[0].outcome_unclaimed,
            Some(pyjson::dict([("kind", Py::str("unterminated"))])));
        assert_eq!(rows[0].causes.len(), 2);
        assert_eq!(rows[0].causes[0].get("kind").and_then(Py::as_str), Some("future-cause"));
        assert_eq!(rows[0].causes[1].get("kind").and_then(Py::as_str), Some("runtime"));
    }

    #[test]
    fn cause_validation_sets_the_recorder_without_closing_the_vocabulary() {
        let causes = Py::List(vec![pyjson::dict([
            ("kind", Py::str("later-analytical-term")),
            ("certainty", Py::str("finding")),
            ("evidence", Py::str("opr-evidence")),
        ])]);
        let got = validated_causes(Some(&causes), "ent-reviewer").unwrap();
        assert_eq!(got.as_list().and_then(|items| items.first())
            .and_then(|c| c.get("recorded_by")).and_then(Py::as_str), Some("ent-reviewer"));
    }
}
