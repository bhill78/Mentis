//! `record_outcome` on the Turn-writing core's job (M3): a hand-started session closes a request
//! it carries (`worker._operation`'s branch): the outcome Turn under the request's own post, its
//! `manual-session-outcome-recorded` act, the session's claim (`completion.claim`), the remaining
//! work it names, the claim's reconciliation (`completion.reconcile`), the finished trunk's offer
//! (`reconsider_after`), and what the learning hook read (`learning.after_outcome`), in one
//! transaction with the op key.
//!
//! **Authority is the record's, in the job**: who may close it (`_session_side`, `_taken_up_by`,
//! the owner's grant), who may claim it, and the owner's stop over remaining work are read where the
//! writer stands.
//!
//! **Forwarded, decided before the job's commit** (the job rolls back, so nothing of it stays):
//! - a claim short of met (`partial`, `abandoned`, `blocked`, `failed`): its continuation and the
//!   adopted material `knowledge.considered` finds for its words are Python's (M5);
//! - `approval` (`decision_approval.bind`);
//! - work the reconciliation rules would hold or annotate: a run, a delegation, a wait on a child,
//!   a decision, an input, awaited or detached work, a review its Workflow requires, an
//!   effectiveness evaluation (`_rules`; M4 reads runs);
//! - a finished trunk the owner would be asked about (`offer_reconsideration` writes a decision);
//! - **the learning hook, where it would apply**: a signal that fires (it opens an evaluation and
//!   its `dispatches`, after the commit in Python; M4), an open challenge anywhere in the Brain
//!   (`_contested` reads the brief's governance, M5), adopted material the claim names where the
//!   carrier was ever delivered anything, a failed run;
//! - a value Python would spell with `str()`, and text `repr` can't quote.
//!
//! Everything the hook reads is read after the writes, in the same transaction: what Python reads
//! after its commit. Its answer (`learning`) and the Turn's `rendering` are not part of the key's
//! stored result, as in Python (`opkeys.writing` records the answer before either).

use mentis_ops::expectation_states::{ExpectationStates, ExpectationStatesArgs};
use mentis_ops::{ReadOp, ReadRequest};
use mentis_record::pyjson::{self, Py};
use mentis_record::pyunicode;
use mentis_record::{Flow, Param};

use crate::artifacts::{
    InTxn,
    Act, Grant, R, Rec, fwd, is_finding, json_col, repr, standings, text_arg, text_col,
};
use crate::leases::{Answer, is_py_space, plain_refusal, structured};
use crate::session_work::{
    assigned_carrier, discovery, governed_named, granted, offers_naming, owner_decided,
    owner_selected, parked_over, session_side, stop_words, taken_up_by, under_not_taken,
};
use crate::turns::{EXPECTATION, FollowUp, World, act, follow_up_for, say, who};

const OUTCOME_RECORDED: &str = "manual-session-outcome-recorded";
const CLAIMED: &str = "outcome-claimed";
pub(crate) const PENDING: &str = "outcome-pending";
/// Why `review_quiet` forwards where the Workflow governing a request has a review step.
const REVIEW_STEP: &str = "a Workflow with a review step (review_required)";
const MET: &str = "expectation-met";
const DISCOVERED: &str = "work-discovered";
const ASSIGNED: &str = "expectation-assigned";
const STARTED: &str = "execution-started";
const DELEGATED: &str = "work-delegated";
const FAILED: &str = "delivery-failed";
/// `learning.MARK`.
const MARK: &str = "learning_evaluation";
/// `workflow_change.CHANGE`.
const CHANGE: &str = "workflow_change";
/// `learning._MOVED`.
const MOVED: [&str; 3] = [
    "supersession-proposed",
    "material-revised",
    "material-superseded",
];
/// `learning._NOT_WORK`.
const NOT_WORK: [&str; 3] = ["clarification", "decision", "input"];
/// `learning.TREE_DEPTH`, `TREE_NODES`: the bound on the read, Python's own.
const TREE_DEPTH: usize = 3;
const TREE_NODES: usize = 40;
/// `learning.CORRECTIONS`.
const CORRECTIONS: usize = 2;

const NOTE: &str =
    "record findings and lessons with record_material, using this outcome Turn as basis";
const CLAIM_WHY_NOT: &str = "a claim is made only by the session participant that recorded this \
     request or took it up; another session may take_up(expectation) and then claim";
const NO_SIGNAL: &str = "no signal: nothing in this ending differs from what was authorized";

// -- the statements ------------------------------------------------------------------------------

/// Every challenge in the record (`disputes` links: a link's definition is its Relation), by
/// `idx_entry_definition`.
const DISPUTES: &str = "SELECT id, link_to FROM entry WHERE def_name = 'disputes' \
     AND link_relation = 'disputes' ORDER BY seq";
/// The links to an entry by one Relation, with their bodies (`idx_entry_link_to`).
const LINK_BODIES_TO: &str =
    "SELECT body FROM entry WHERE link_to = ?1 AND link_relation = ?2 ORDER BY seq";
/// Whether a Participant was ever delivered anything (`idx_delivery_participant`).
const DELIVERED_TO: &str = "SELECT 1 FROM delivery WHERE participant = ?1 LIMIT 1";
/// Standing outcomes linked to an effectiveness item are filtered below; this
/// bounded lookup first finds only outcomes recorded after the evaluation was
/// opened, exactly as `learning.verdicts_missing` does.
const OUTCOMES_SINCE: &str = "SELECT DISTINCT source.id FROM entry AS link \
     JOIN entry AS source ON source.id = link.link_from \
     WHERE link.link_to = ?1 AND link.link_relation = 'outcome-of' \
     AND source.recorded_at >= ?2 ORDER BY source.seq";

pub const STATEMENTS: [&str; 4] = [DISPUTES, LINK_BODIES_TO, DELIVERED_TO, OUTCOMES_SINCE];

// -- Python's words ------------------------------------------------------------------------------

/// `str.strip()`.
fn strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

/// `" ".join(text.split())`.
fn squeeze(text: &str) -> String {
    text.split(is_py_space)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `completion.one_line(value, limit)` of text: one clipped printable line.
fn one_line(text: &str, limit: usize) -> String {
    let said: String = squeeze(text)
        .chars()
        .filter(|&c| pyunicode::isprintable(c))
        .collect();
    if said.chars().count() <= limit {
        return said;
    }
    let mut out: String = said.chars().take(limit - 1).collect();
    out.push('\u{2026}');
    out
}

/// `learning._clip(words, limit)`.
fn clip(words: &str, limit: usize) -> String {
    let said = squeeze(words);
    if said.chars().count() <= limit {
        return said;
    }
    let head: String = said.chars().take(limit).collect();
    let kept = match head.rfind(' ') {
        Some(i) => head[..i].to_owned(),
        None => head,
    };
    format!("{kept} ...")
}

/// `label(value)` of `record_outcome`: a reference or remaining item as words.
fn label(value: &Py) -> R<String> {
    match value {
        Py::Str(s) => Ok(s.clone()),
        Py::Dict(_) => {
            for key in ["work", "text", "ref"] {
                match value.get(key) {
                    Some(v) if v.truthy() => {
                        return match v {
                            Py::Str(s) => Ok(s.clone()),
                            _ => fwd("an item whose words `str()` would spell"),
                        };
                    }
                    _ => {}
                }
            }
            Ok(sorted(value).dumps())
        }
        _ => fwd("an item `str()` would spell"),
    }
}

/// A value with every object's keys sorted (`json.dumps(value, sort_keys=True)`).
fn sorted(value: &Py) -> Py {
    match value {
        Py::Dict(items) => {
            let mut items: Vec<(String, Py)> =
                items.iter().map(|(k, v)| (k.clone(), sorted(v))).collect();
            items.sort_by(|a, b| a.0.cmp(&b.0));
            Py::Dict(items)
        }
        Py::List(items) => Py::List(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// `list(args.get(name) or ())`, for a list or nothing.
fn list_arg(args: &Py, name: &str) -> R<Vec<Py>> {
    match args.get(name) {
        None => Ok(Vec::new()),
        Some(v) if !v.truthy() => Ok(Vec::new()),
        Some(Py::List(items)) => Ok(items.clone()),
        Some(_) => fwd("an argument `list()` would read its own way"),
    }
}

/// `worker.ENTRY_REF.fullmatch(text)`: `^(?:ent|opr|adm)-[0-9a-f]+$`, ignoring case.
fn entry_ref(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let Some((head, tail)) = lower.split_once('-') else {
        return false;
    };
    matches!(head, "ent" | "opr" | "adm")
        && !tail.is_empty()
        && tail.bytes().all(|b| b.is_ascii_hexdigit())
        && text.is_ascii()
}

/// `learning._ENTRY_ID.findall(text)`: `\bent-[0-9a-f]{12}\b`, `\b` by Python's `\w`.
fn entry_ids(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 16 <= chars.len() {
        let before_ok = i == 0 || !pyunicode::is_word(chars[i - 1]);
        let head: String = chars[i..i + 4].iter().collect();
        let hex = &chars[i + 4..i + 16];
        let after_ok = i + 16 == chars.len() || !pyunicode::is_word(chars[i + 16]);
        if before_ok
            && head == "ent-"
            && hex.iter().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
            && after_ok
        {
            out.push(chars[i..i + 16].iter().collect());
            i += 16;
        } else {
            i += 1;
        }
    }
    out
}

// -- the record, read in the job -------------------------------------------------------------------

/// `cv._own_acts(expectation)`: everything under it, not through another expectation, by `at`.
pub(crate) fn own_acts(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<Act>> {
    let mut out: Vec<Act> = Vec::new();
    let mut seen: Vec<String> = vec![expectation.to_owned()];
    let mut frontier = vec![expectation.to_owned()];
    while !frontier.is_empty() {
        let mut next = Vec::new();
        for parent in &frontier {
            for a in rec.children(parent)? {
                if seen.contains(&a.id) {
                    continue;
                }
                seen.push(a.id.clone());
                if !a.is(EXPECTATION) {
                    next.push(a.id.clone());
                }
                out.push(a);
            }
        }
        frontier = next;
    }
    if out.iter().any(|a| a.at.is_nan()) {
        return fwd("an act whose `at` isn't a number");
    }
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    Ok(out)
}

/// `completion.claims_of(cv, expectation)`: its claims, in write order.
fn claims_of(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<Act>> {
    let mut got: Vec<Act> = rec
        .children(expectation)?
        .into_iter()
        .filter(|a| a.is(CLAIMED))
        .collect();
    got.sort_by_key(|a| a.seq);
    Ok(got)
}

/// `(a["detail"] or {}).get(key)` is truthy.
fn says(a: &Act, key: &str) -> R<bool> {
    Ok(a.detail_get(key)?.is_some_and(Py::truthy))
}

/// `learning.verdicts_missing`: each adoption-effectiveness signal names an
/// exact lesson, and a standing `outcome-of` that lesson must have been
/// recorded no earlier than the evaluation request. Other learning
/// evaluations have no verdict gate.
fn effectiveness_verdicts_missing(rec: &mut Rec<'_, '_>, evaluation: &Act) -> R<Vec<String>> {
    if !says(evaluation, MARK)? {
        return Ok(Vec::new());
    }
    let Some(Py::List(signals)) = evaluation.detail_get("signals")? else {
        return Ok(Vec::new());
    };
    let mut missing = Vec::new();
    for signal in signals {
        if signal.get("signal").and_then(Py::as_str) != Some("adoption-effectiveness") {
            continue;
        }
        let Some(lesson) = signal.get("lesson").and_then(Py::as_str) else {
            continue;
        };
        if missing.iter().any(|held| held == lesson) {
            continue;
        }
        let mut outcomes = Vec::new();
        rec.tx.query(
            OUTCOMES_SINCE,
            &[Param::Text(lesson), Param::Real(evaluation.at)],
            &mut |row| {
                if let Some(id) = text_col(row, 0)? {
                    outcomes.push(id);
                }
                Ok(Flow::Continue)
            },
        )?;
        let recorded = !outcomes.is_empty()
            && standings(rec, &outcomes)?
                .values()
                .any(|(stands, superseded)| *stands && !*superseded);
        if !recorded {
            missing.push(lesson.to_owned());
        }
    }
    Ok(missing)
}

/// The detail's `expects`, as text (`None` for anything else).
fn expects(a: &Act) -> R<Option<String>> {
    Ok(a.detail_get("expects")?
        .and_then(Py::as_str)
        .map(str::to_owned))
}

/// Whether a direct child of this request is something `waiting_on` reads: a child it waits on
/// (`returns_to`), a decision or an input it asked, work it awaits (`outstanding`'s sources).
fn waits(rec: &mut Rec<'_, '_>, expectation: &str) -> R<bool> {
    for c in rec.children(expectation)? {
        if c.is("work-awaited") {
            return Ok(true);
        }
        if c.is(EXPECTATION) {
            let kind = expects(&c)?;
            if matches!(kind.as_deref(), Some("input" | "decision")) || says(&c, "returns_to")? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// `completion._rules` has nothing to say of this request: no run, delegation, wait, detached
/// work or evaluation it reads. Anything it would read forwards (M4 reads runs and children).
fn rules_quiet(rec: &mut Rec<'_, '_>, exp: &Act) -> R<()> {
    if says(exp, MARK)? || says(exp, "returns_to")? {
        return fwd("an evaluation, or work that returns to its parent (completion's rules)");
    }
    for a in own_acts(rec, &exp.id)? {
        if a.is(STARTED) || a.is(FAILED) || a.is("detached-armed") || a.is("detached-reported") {
            return fwd("a run or detached work of the request (completion's rules)");
        }
    }
    for c in rec.children(&exp.id)? {
        if c.is(DELEGATED) {
            return fwd("work the request delegated (completion's rules)");
        }
    }
    if waits(rec, &exp.id)? {
        return fwd("something the request waits on (completion's rules)");
    }
    review_quiet(rec, exp)
}

/// `cv.activity_named(expectation)`: the newest assignment that says, else the request's own.
fn activity_named(rec: &mut Rec<'_, '_>, exp: &Act) -> R<bool> {
    let mut acts = rec.children(&exp.id)?;
    if acts.iter().any(|a| a.at.is_nan()) {
        return fwd("an act whose `at` isn't a number");
    }
    acts.sort_by(|x, y| y.at.total_cmp(&x.at));
    let has = |a: &Act| matches!(&a.detail, Py::Dict(items) if items.iter().any(|(k, _)| k == "activity"));
    if let Some(a) = acts.iter().find(|a| a.is(ASSIGNED) && has(a)) {
        return Ok(a.detail.get("activity").is_some_and(Py::truthy));
    }
    says(exp, "activity")
}

/// `stage._first_line(text)`: the first line with something left once marks are taken out.
fn first_line(text: &str) -> Option<String> {
    let head: String = text.chars().take(2000).collect();
    for line in head.split(['\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}']) {
        let kept: String = line
            .chars()
            .filter(|c| !matches!(c, '*' | '_' | '`' | '#' | '>'))
            .collect();
        let kept = strip(&kept);
        if !kept.is_empty() {
            return Some(kept.to_owned());
        }
    }
    None
}

fn is_ascii_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// `\b` at `at` of ASCII text.
fn boundary(s: &[u8], at: usize) -> bool {
    let before = at > 0 && is_ascii_word(s[at - 1]);
    let after = at < s.len() && is_ascii_word(s[at]);
    before != after
}

/// The ends of a run of at least one byte `f` accepts, from `at`.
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

/// `stage._REVIEW_BRIEF.search(line)` of a lowercased ASCII line (the pattern is anchored).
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

/// `stage._REVIEW_ANYWHERE.search(line)` of a lowercased ASCII line.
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

/// One byte per character of `line`, so the ASCII matchers above read it as `re.I` does.
///
/// The review patterns are ASCII letters, `\s`, `\S` and `\b`. Under `re.I` a `str` pattern's ASCII letter
/// matches exactly four characters outside ASCII (Python 3.12, checked over every code point): U+0130 and
/// U+0131 match `i`, U+017F `s`, U+212A `k`; those become that letter. Any other character outside ASCII
/// matches no letter of the patterns, and keeps only its class: a word character (`\w`, by the oracle's
/// own tables) becomes `_`, a space (`\s`) a space, anything else `!` (neither; `\S` still accepts it).
/// `first_line` has already removed `_`, so `_` here stands only for such a character.
fn fold_for_review(line: &str) -> Vec<u8> {
    use mentis_record::pyunicode::{is_word, isspace};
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

/// `stage.is_review(brief, because, persona_name)`.
fn is_review(texts: [&Py; 2], persona: &str) -> R<bool> {
    let lowered: String = persona.chars().map(|c| c.to_ascii_lowercase()).collect();
    if lowered.contains("review") {
        return Ok(true);
    }
    for t in texts {
        let text = match t {
            v if !v.truthy() => continue,
            Py::Str(s) => s,
            _ => return fwd("an activity whose words `str()` would spell"),
        };
        let Some(line) = first_line(text) else {
            continue;
        };
        let low = fold_for_review(&line);
        if review_brief(&low) || review_anywhere(&low) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `completion._persona_name(cv, persona)`.
fn persona_name(rec: &mut Rec<'_, '_>, persona: Option<&Py>) -> R<String> {
    let id = match persona {
        None => return Ok(String::new()),
        Some(v) if !v.truthy() => return Ok(String::new()),
        Some(Py::Str(s)) => s.clone(),
        Some(_) => return fwd("a Persona named by something odd"),
    };
    let Some(e) = rec.entry(&id)? else {
        return Ok(String::new());
    };
    match e.body.get("name") {
        None => Ok(String::new()),
        Some(v) if !v.truthy() => Ok(String::new()),
        Some(Py::Str(s)) => Ok(s.clone()),
        Some(_) => fwd("a Persona name `str()` would spell"),
    }
}

/// `review_required(cv, expectation)` is false, or the claim waits on a review: Python's (its
/// verdicts are read across the record).
fn review_quiet(rec: &mut Rec<'_, '_>, exp: &Act) -> R<()> {
    if activity_named(rec, exp)? {
        return Ok(());
    }
    for g in governed_named(rec, exp)? {
        let Some(id) = g.as_str() else {
            return fwd("governed material named by something odd");
        };
        let Some(e) = rec.entry(id)? else {
            continue;
        };
        let Some(kind) = e.def_name.clone().filter(|k| !k.is_empty()) else {
            continue;
        };
        let form = match crate::turns::definition(rec, &kind)? {
            Some((_, body)) => body.get("form").cloned().unwrap_or(Py::None),
            None => Py::None,
        };
        let Py::Dict(fields) = form else {
            continue;
        };
        for (name, f) in fields {
            if !(f.is_dict() && f.get("input").and_then(Py::as_str) == Some("activities")) {
                continue;
            }
            let Some(Py::List(rows)) = e.body.get(&name).cloned() else {
                continue;
            };
            for row in rows {
                if !row.is_dict() || !row.get("key").is_some_and(Py::truthy) {
                    continue;
                }
                let who = match row.get("who") {
                    None => Py::Dict(Vec::new()),
                    Some(v) if !v.truthy() => Py::Dict(Vec::new()),
                    Some(v @ Py::Dict(_)) => v.clone(),
                    Some(_) => return fwd("an activity whose `who` isn't an object"),
                };
                let persona = persona_name(rec, who.get("persona"))?;
                let what = row.get("what").cloned().unwrap_or(Py::None);
                let key = row.get("key").cloned().unwrap_or(Py::None);
                if is_review([&what, &key], &persona)? {
                    return fwd(REVIEW_STEP);
                }
            }
        }
    }
    Ok(())
}

/// The record facts that can keep a dispatched run's claim of met pending. Unlike the narrow
/// hand-session port above, this path has the exact committed run end available and therefore may
/// judge that run instead of forwarding merely because a run exists.
pub(crate) fn native_reasons(
    rec: &mut Rec<'_, '_>,
    exp: &Act,
    claim: &Act,
    end: &Act,
) -> R<(Vec<String>, Vec<String>)> {
    // Python's rules, in Python's order, wherever the one waiting model reads the work; the
    // older reading below stands in for the shapes that model leaves unread, so a run's end
    // always reconciles.
    let exact = (|| -> R<(Vec<String>, Vec<String>)> {
        let mut reasons = Vec::new();
        if let Some(bad) = claim.detail_get("outcome_unclaimed")?.filter(|bad| bad.truthy()) {
            match bad.get("why") {
                Some(Py::Str(why)) => reasons.push(format!("approval refused: {why}")),
                _ => return fwd("a refused approval whose reason isn't text"),
            }
        }
        let (held, notes) = claim_reasons(
            rec,
            exp,
            claim.actor.as_deref(),
            claim.execution.as_deref(),
            Some(claim.seq),
            epoch_now(),
        )?;
        reasons.extend(held);
        Ok((reasons, notes))
    })();
    match exact {
        Err(crate::artifacts::Stop::Forward(_)) => {}
        other => return other,
    }
    let mut reasons = Vec::new();
    let mut notes = Vec::new();
    let review_passed = native_review_passed(rec, exp, claim)?;
    if let Some(bad) = claim.detail_get("outcome_unclaimed")? {
        let why = bad
            .get("why")
            .and_then(Py::as_str)
            .unwrap_or("the approval was refused");
        reasons.push(format!("approval refused: {why}"));
    }
    let own = own_acts(rec, &exp.id)?;
    if own.iter().any(|act| act.is(STARTED) && act.seq > claim.seq) {
        reasons.push("a later run started after the claim; it must make its own claim".into());
    }
    if let Some(execution) = claim.execution.as_deref() {
        let unseen = crate::mars::recovery::unseen_follow_ups(rec, exp, execution)?;
        if !unseen.is_empty() {
            reasons.push(format!(
                "an owner follow-up arrived after this run began: {}",
                unseen.join(", ")
            ));
        }
    }
    let mut refusals = Vec::new();
    if let Some(Py::List(denied)) = end
        .detail_get("runtime_evidence")?
        .and_then(|evidence| evidence.get("denied"))
    {
        for denial in denied.iter().take(10) {
            let Some(action) = denial.get("action").and_then(Py::as_str) else {
                continue;
            };
            let mut words = action.chars().take(40).collect::<String>();
            if let Some(command) = denial
                .get("command")
                .and_then(Py::as_str)
                .filter(|command| !strip(command).is_empty())
            {
                words.push_str(&format!(" `{}`", one_line(command, 120)));
            }
            if !refusals.contains(&words) {
                refusals.push(words);
            }
        }
    }
    if end.is(FAILED) {
        if end
            .because
            .as_deref()
            .is_some_and(|because| because.contains("terminal 'cancelled'"))
        {
            reasons.push("its run was cancelled after the claim".into());
        } else if !refusals.is_empty() {
            reasons.push(format!(
                "its run ended on a permission refusal after the claim: {}",
                refusals.join(", ")
            ));
        } else {
            reasons.push("its run failed after the claim".into());
        }
    } else if !refusals.is_empty() && review_passed {
        notes.push(format!(
            "the runtime refused during its run: {}",
            refusals.join(", ")
        ));
    } else if !refusals.is_empty() {
        reasons.push(format!(
            "the runtime refused during its run: {}; an independent review must pass first",
            refusals.join(", ")
        ));
    }
    let children = rec.children(&exp.id)?;
    let mut declared = Vec::new();
    let mut halted_children = Vec::new();
    for child in &children {
        if child.is(EXPECTATION) {
            let kind = expects(&child)?;
            if matches!(kind.as_deref(), Some("decision" | "input")) {
                let permission = match child.detail_get("form")?.and_then(Py::as_str) {
                    Some(form) => rec.act(Some(form))?.is_some_and(|form| {
                        form.detail_get("permission")
                            .ok()
                            .flatten()
                            .is_some_and(Py::truthy)
                    }),
                    None => false,
                };
                if !permission && !expectation_answered(rec, &child.id)? {
                    reasons.push(format!(
                        "{} {} {}",
                        kind.as_deref().unwrap_or("question"),
                        child.id,
                        if kind.as_deref() == Some("input") {
                            "is awaited"
                        } else {
                            "is open"
                        }
                    ));
                }
            } else if says(&child, "returns_to")? {
                declared.push(child.id.clone());
                let (state, _) = native_child_state(rec, &child.id)?;
                if matches!(state.as_str(), "running" | "not-ended") {
                    reasons.push(format!("child {} has not ended", child.id));
                } else if state == "interrupted" {
                    halted_children.push(child.id.clone());
                } else if !child_met(rec, &child.id)? {
                    notes.push(format!("child {} not met", child.id));
                }
            }
        } else if child.is("work-awaited") {
            if let Some(id) = child.about_first()?.and_then(Py::as_str)
                && !child_met(rec, id)?
                && matches!(
                    native_child_state(rec, id)?.0.as_str(),
                    "running" | "not-ended"
                )
            {
                reasons.push(format!("awaited work {id} has not ended"));
            }
        }
    }
    let mut running = Vec::new();
    for delegated in children.iter().filter(|act| act.is(DELEGATED)) {
        if let Some(child) = delegated.about_first()?.and_then(Py::as_str) {
            let (state, ended) = native_child_state(rec, child)?;
            if matches!(state.as_str(), "running" | "not-ended") {
                if !declared.iter().any(|held| held == child)
                    && !running.iter().any(|held| held == child)
                {
                    running.push(child.to_owned());
                }
            } else if state == "interrupted" {
                if !halted_children.iter().any(|held| held == child) {
                    halted_children.push(child.to_owned());
                }
            } else if !child_met(rec, child)? {
                let note = format!("child {child} not met");
                if !notes.contains(&note) {
                    notes.push(note);
                }
            }
            let reviews_this = rec
                .expectation(Some(child))?
                .and_then(|request| request.detail_get("repository").ok().flatten().cloned())
                .and_then(|repository| repository.get("review_of").cloned())
                .and_then(|work| work.as_str().map(str::to_owned))
                .as_deref()
                == Some(&exp.id);
            if !review_passed
                && delegated
                    .detail_get("return_expected")?
                    .is_some_and(Py::truthy)
                && ended.as_ref().is_some_and(|end| end.seq > claim.seq)
                && reviews_this
            {
                reasons.push(format!(
                    "review {child} of this work ended after this claim and recorded no pass: its carrier judges the review before the work is met"
                ));
            }
        }
    }
    if !running.is_empty() {
        reasons.push(format!(
            "delegated work still running: {}",
            running.join(", ")
        ));
    }
    let mut handed_reports = Vec::new();
    for resumed in own.iter().filter(|act| act.is("work-resumed")) {
        if let Some(Py::List(reports)) = resumed.detail_get("detached_reports")? {
            for report in reports {
                if let Some(id) = report
                    .get("report")
                    .and_then(|value| value.get("id"))
                    .and_then(Py::as_str)
                    && !handed_reports.iter().any(|held| held == id)
                {
                    handed_reports.push(id.to_owned());
                }
            }
        }
    }
    for arm in own.iter().filter(|act| act.is("detached-armed")) {
        let report = own.iter().rev().find(|act| {
            act.is("detached-reported")
                && act
                    .detail_get("operation")
                    .ok()
                    .flatten()
                    .and_then(Py::as_str)
                    == Some(&arm.id)
        });
        if let Some(report) = report {
            if !handed_reports.contains(&report.id)
                && !own.iter().any(|act| {
                    act.is(STARTED) && act.execution == claim.execution && act.seq > report.seq
                })
            {
                reasons.push(format!(
                    "detached report {} has not been handed to its carrier",
                    report.id
                ));
            }
        } else {
            let deadline = arm
                .detail_get("expires_at")?
                .and_then(|value| match value {
                    Py::Float(value) if value.is_finite() => Some(*value),
                    Py::Int(value) => value.parse::<f64>().ok(),
                    _ => None,
                })
                .map(|expires| expires.min(arm.at + 6.0 * 3600.0))
                .unwrap_or(arm.at + 6.0 * 3600.0);
            if epoch_now() <= deadline {
                reasons.push(format!("detached operation {} has no report yet", arm.id));
            }
        }
    }
    if !halted_children.is_empty() {
        reasons.push(format!(
            "delegated work stopped for a consent change and not restarted: {}",
            halted_children.join(", ")
        ));
    }
    if review_quiet(rec, exp).is_err() && !review_passed {
        reasons.push("review required".into());
    }
    let missing = effectiveness_verdicts_missing(rec, exp)?;
    if !missing.is_empty() {
        reasons.push(format!(
            "effectiveness verdict not recorded: an outcome of {} (result worked|failed|inconclusive)",
            missing.join(", ")
        ));
    }
    let mut unique = Vec::new();
    for reason in reasons {
        if !unique.contains(&reason) {
            unique.push(reason);
        }
    }
    Ok((unique, notes))
}

fn native_review_passed(rec: &mut Rec<'_, '_>, work: &Act, claim: &Act) -> R<bool> {
    review_passed_beside(rec, work, claim.actor.as_deref(), claim.execution.as_deref())
}

/// `completion._rules` for a claim of met by `actor` in `execution`, in Python's order:
/// `(reasons that keep it pending, notes that do not)`. `seq` is the claim's place in the
/// record, or `None` for one a run still going is about to write (`resumption::claim_holds`).
/// The verdicts are read only where a rule asks whether a review passed.
pub(crate) fn claim_reasons(
    rec: &mut Rec<'_, '_>,
    work: &Act,
    actor: Option<&str>,
    execution: Option<&str>,
    seq: Option<i64>,
    now: f64,
) -> R<(Vec<String>, Vec<String>)> {
    use crate::resumption::Hold;
    let (mut reasons, mut notes) = (Vec::new(), Vec::new());
    let mut passed: Option<bool> = None;
    let mut review_passed = |rec: &mut Rec<'_, '_>| -> R<bool> {
        if let Some(passed) = passed {
            return Ok(passed);
        }
        let got = review_passed_beside(rec, work, actor, execution)?;
        passed = Some(got);
        Ok(got)
    };
    for hold in crate::resumption::claim_holds(rec, work, execution, seq, now)? {
        match hold {
            Hold::Reason(reason) => reasons.push(reason),
            Hold::Note(note) => notes.push(note),
            Hold::Refused(what) => {
                if review_passed(rec)? {
                    notes.push(format!("the runtime refused during its run: {what}"));
                } else {
                    reasons.push(format!(
                        "the runtime refused during its run: {what}; an independent review must \
                         pass first"
                    ));
                }
            }
            Hold::ReviewEnded(reason) => {
                if !review_passed(rec)? {
                    reasons.push(reason);
                }
            }
        }
    }
    // 4. review before completion, where its Workflow requires it.
    let required = match review_quiet(rec, work) {
        Ok(()) => false,
        Err(crate::artifacts::Stop::Forward(REVIEW_STEP)) => !native_review_request(rec, work)?,
        Err(other) => return Err(other),
    };
    if required && !review_passed(rec)? {
        reasons.push("review required".to_owned());
    }
    // 5. an effectiveness evaluation has recorded its verdict on every adopted item.
    let missing = effectiveness_verdicts_missing(rec, work)?;
    if !missing.is_empty() {
        reasons.push(format!(
            "effectiveness verdict not recorded: an outcome of {} (result worked|failed|inconclusive)",
            missing.join(", ")
        ));
    }
    Ok((reasons, notes))
}

/// `completion.one_line(value, limit)`, for a claim's words.
pub(crate) fn claim_line(text: &str, limit: usize) -> String {
    one_line(text, limit)
}

/// `completion.review_passed`, with a claimant the record may not hold yet.
fn review_passed_beside(
    rec: &mut Rec<'_, '_>,
    work: &Act,
    actor: Option<&str>,
    execution: Option<&str>,
) -> R<bool> {
    let own = own_acts(rec, &work.id)?;
    let mut claimants = Vec::new();
    let mut runs = Vec::new();
    for act in &own {
        if act.is(CLAIMED) && act.caused_by.as_deref() == Some(&work.id) {
            if let Some(actor) = &act.actor {
                claimants.push(actor.clone());
            }
            if let Some(participant) = act.detail_get("participant")?.and_then(Py::as_str) {
                claimants.push(participant.to_owned());
            }
            if let Some(execution) = &act.execution {
                runs.push(execution.clone());
            }
            if let Some(execution) = act.detail_get("claimed_by")?.and_then(Py::as_str) {
                runs.push(execution.to_owned());
            }
        } else if act.is(MET) {
            claimants.extend(act.actor.clone());
            runs.extend(act.execution.clone());
        }
    }
    claimants.extend(actor.map(str::to_owned));
    runs.extend(execution.map(str::to_owned));
    let mut newest: Option<Act> = None;
    for verdict in rec.of_kind("review-verdict")? {
        if verdict
            .actor
            .as_ref()
            .is_some_and(|actor| claimants.contains(actor))
            || verdict
                .execution
                .as_ref()
                .is_some_and(|run| runs.contains(run))
        {
            continue;
        }
        let request = verdict
            .about_first()?
            .and_then(Py::as_str)
            .or(verdict.caused_by.as_deref());
        let Some(review) = rec.expectation(request)? else {
            continue;
        };
        if !native_review_request(rec, &review)? {
            continue;
        }
        let declared = review
            .detail_get("repository")?
            .and_then(|repo| repo.get("review_of"))
            .and_then(Py::as_str);
        let encloses = enclosing_work(rec, &review)?.as_deref() == Some(&work.id);
        if declared != Some(&work.id) && !encloses {
            continue;
        }
        if newest.as_ref().is_none_or(|held| verdict.seq > held.seq) {
            newest = Some(verdict);
        }
    }
    Ok(newest.is_some_and(|verdict| {
        verdict
            .detail_get("verdict")
            .ok()
            .flatten()
            .and_then(Py::as_str)
            .is_some_and(|word| word.eq_ignore_ascii_case("pass"))
    }))
}

pub(crate) fn native_review_request(rec: &mut Rec<'_, '_>, exp: &Act) -> R<bool> {
    if exp
        .detail_get("repository")?
        .and_then(|repo| repo.get("review_of"))
        .and_then(Py::as_str)
        .is_some_and(|id| !id.is_empty())
    {
        return Ok(true);
    }
    let mut persona = exp.detail_get("persona")?.cloned();
    if persona.as_ref().is_none_or(|value| !value.truthy())
        && let Some(parent) = exp.caused_by.as_deref()
    {
        for delegated in rec
            .children(parent)?
            .into_iter()
            .filter(|act| act.is(DELEGATED))
        {
            if delegated.about_first()?.and_then(Py::as_str) == Some(&exp.id)
                && delegated.detail_get("persona")?.is_some_and(Py::truthy)
            {
                persona = delegated.detail_get("persona")?.cloned();
                break;
            }
        }
    }
    let name = persona_name(rec, persona.as_ref())?;
    let text = exp
        .turn
        .as_deref()
        .map(|turn| rec.presented_flow_text(turn))
        .transpose()?
        .flatten()
        .map(Py::str)
        .unwrap_or(Py::None);
    let because = exp.because.as_deref().map(Py::str).unwrap_or(Py::None);
    is_review([&text, &because], &name)
}

pub(crate) fn enclosing_work(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Option<String>> {
    let mut current = exp.caused_by.clone();
    let mut seen = Vec::new();
    while let Some(id) =
        current.filter(|id| !id.is_empty() && !seen.contains(id) && seen.len() < 64)
    {
        seen.push(id.clone());
        let Some(act) = rec.act(Some(&id))? else {
            return Ok(None);
        };
        if act.is(EXPECTATION) {
            return Ok(Some(act.id));
        }
        current = act.caused_by;
    }
    Ok(None)
}

/// `expectation_state(expectation)["response_present"]`, as `waiting_on` asks it: met or
/// withdrawn, a reply from whoever it was asked of (a form question: their recorded answer), or
/// an awaited input marked ready.
fn expectation_answered(rec: &mut Rec<'_, '_>, expectation: &str) -> R<bool> {
    let asked = ReadRequest {
        args: ExpectationStatesArgs {
            ids: vec![expectation.to_owned()],
        },
        cursor: None,
        limit: None,
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(5),
    };
    let mut scope = InTxn {
        tx: &mut *rec.tx,
        n: 0,
    };
    let Ok(read) = ExpectationStates.read(&mut scope, &asked) else {
        return fwd("an expectation state Python words");
    };
    Ok(read.rows.first().is_some_and(|state| state.response_present))
}

fn native_child_state(rec: &mut Rec<'_, '_>, expectation: &str) -> R<(String, Option<Act>)> {
    let own = own_acts(rec, expectation)?;
    let latest_start = own
        .iter()
        .filter(|act| act.is(STARTED))
        .max_by_key(|act| act.seq)
        .cloned();
    let latest_end = own
        .iter()
        .filter(|act| {
            matches!(
                act.act.as_str(),
                "result-returned" | "result-recovered" | FAILED
            )
        })
        .max_by_key(|act| act.seq)
        .cloned();
    let Some(start) = latest_start else {
        return Ok(("not-ended".into(), latest_end));
    };
    let Some(end) = latest_end else {
        return Ok(("running".into(), None));
    };
    if own
        .iter()
        .any(|act| act.is("work-reassigned") && act.seq > end.seq)
    {
        return Ok(("not-ended".into(), Some(end)));
    }
    if start.seq > end.seq {
        return Ok(("running".into(), Some(end)));
    }
    if end.is(FAILED) {
        let under = rec.children(&start.id)?;
        if under.iter().any(|act| act.is("execution-restart-asked"))
            && !under.iter().any(|act| act.is("execution-stop-asked"))
        {
            return Ok(("interrupted".into(), Some(end)));
        }
    }
    Ok(("ended".into(), Some(end)))
}

fn child_met(rec: &mut Rec<'_, '_>, expectation: &str) -> R<bool> {
    for act in own_acts(rec, expectation)? {
        if act.is(MET) && !act.detail_get("withdrawn")?.is_some_and(Py::truthy) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn epoch_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64())
}

// -- reconciliation and the trunk ------------------------------------------------------------------

/// `completion.reconcile` of the claim just written, met: recorded met, or met by another path
/// already. Where any rule could hold or annotate it, forward.
#[allow(clippy::too_many_arguments, reason = "the claim's own columns")]
fn reconcile(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    exp: &Act,
    claim: &str,
    actor: &str,
    conversation: &str,
    turn: &str,
    run: (&Option<String>, &Option<String>),
    outcome: &str,
) -> R<(Py, Option<String>)> {
    let own = own_acts(rec, &exp.id)?;
    for a in &own {
        if a.is(MET) && a.detail_get("reconciled_from")?.and_then(Py::as_str) == Some(claim) {
            return Ok((reconciled("met", Py::str(&a.id), true), Some(a.id.clone())));
        }
    }
    if own.iter().any(|a| a.is(MET)) {
        return Ok((reconciled("met", Py::None, true), None));
    }
    rules_quiet(rec, exp)?;
    let met = act(
        rec,
        world,
        actor,
        MET,
        Some(conversation),
        Some(turn),
        Some(run),
        Py::str(one_line(outcome, 400)),
        Some(&exp.id),
        vec![Py::str(turn)],
        pyjson::dict([
            ("claimed_by", Py::opt_str(run.0.as_deref())),
            ("reconciled_from", Py::str(claim)),
            ("reconciled_by", Py::str("mentis")),
            ("via", Py::str("record_outcome")),
            ("result_kind", Py::str("done")),
        ]),
    )?;
    Ok((reconciled("met", Py::str(&met), false), Some(met)))
}

fn reconciled(recorded: &str, act: Py, already: bool) -> Py {
    let mut out = pyjson::dict([
        ("recorded", Py::str(recorded)),
        ("reasons", Py::List(Vec::new())),
        ("notes", Py::List(Vec::new())),
        ("act", act),
    ]);
    if already {
        out.set("already", Py::Bool(true));
    }
    out
}

/// `reconsider_after(brain, expectation)` is `None`: the trunk isn't finished, or nothing found
/// under it is left for the owner. Where an offer would be written or returned, forward.
fn reconsideration(rec: &mut Rec<'_, '_>, expectation: &str, met: Option<&str>) -> R<()> {
    // `trunk_of`: up by `caused_by`, stopping at a finding (the root of its own trunk).
    let mut root: Option<Act> = None;
    let mut seen: Vec<String> = Vec::new();
    let mut cur = Some(expectation.to_owned());
    while let Some(id) = cur.filter(|c| !c.is_empty() && !seen.contains(c)) {
        let Some(a) = rec.act(Some(&id))? else {
            break;
        };
        seen.push(id);
        let finding = a.is(EXPECTATION) && is_finding(rec, &a)?;
        cur = a.caused_by.clone();
        root = Some(a);
        if finding {
            break;
        }
    }
    let Some(turn) = root.and_then(|r| r.turn).filter(|t| !t.is_empty()) else {
        return Ok(());
    };
    // `trunk_state(...)["complete"]`.
    let exps: Vec<Act> = rec
        .on_turn(&turn)?
        .into_iter()
        .filter(|a| a.is(EXPECTATION))
        .collect();
    if exps.is_empty() {
        return Ok(());
    }
    let mut last_met: Option<String> = None;
    for (i, e) in exps.iter().enumerate() {
        let mets: Vec<Act> = own_acts(rec, &e.id)?
            .into_iter()
            .filter(|a| a.is(MET))
            .collect();
        let Some(last) = mets.last() else {
            return Ok(());
        };
        if i == 0 {
            last_met = Some(last.id.clone());
        }
    }
    for e in &exps {
        if waits(rec, &e.id)? {
            return fwd("a finished trunk with something it waits on (trunk_state)");
        }
    }
    // `trunk_findings`: down from the acts that begin the trunk, stopping at findings.
    let mut stack: Vec<Act> = Vec::new();
    for a in rec.on_turn(&turn)? {
        if a.caused_by.as_deref().is_none_or(str::is_empty)
            || (a.is(EXPECTATION) && is_finding(rec, &a)?)
        {
            stack.push(a);
        }
    }
    let mut seen: Vec<String> = stack.iter().map(|a| a.id.clone()).collect();
    let mut found: Vec<String> = Vec::new();
    while let Some(top) = stack.pop() {
        for c in rec.children(&top.id)? {
            if seen.contains(&c.id) {
                continue;
            }
            seen.push(c.id.clone());
            if c.is(EXPECTATION) && is_finding(rec, &c)? {
                found.push(c.id.clone());
                continue;
            }
            stack.push(c);
        }
    }
    // Complete. An offer of this completion is returned as it is (`mine`): it names findings of
    // this trunk, so it is found by theirs (`offers_naming`); one just recorded met has none.
    if last_met.as_deref() != met || met.is_none() {
        for f in &found {
            for offer in offers_naming(rec, f)? {
                if offer.detail_get("completion")?.and_then(Py::as_str) == last_met.as_deref() {
                    return fwd("a finished trunk's offer, returned as it is");
                }
            }
        }
    }
    for f in found {
        if !rec.children(&f)?.is_empty() {
            continue;
        }
        let Some(exp) = rec.act(Some(&f))? else {
            continue;
        };
        let Some(t) = exp.turn.clone().filter(|t| !t.is_empty()) else {
            continue;
        };
        for a in rec.on_turn(&t)? {
            if a.is(DISCOVERED) && a.about_has(&f)? {
                return fwd("a finished trunk whose findings the owner is asked about");
            }
        }
    }
    Ok(())
}

// -- the learning hook, read in the job ------------------------------------------------------------

/// `learning._said(cv, expectation)`: its Turn's words, else its reason.
fn said_of(rec: &mut Rec<'_, '_>, expectation: &str) -> R<String> {
    let Some(exp) = rec.act(Some(expectation))? else {
        return Ok(String::new());
    };
    let mut words = String::new();
    if let Some(t) = exp.turn.clone().filter(|t| !t.is_empty())
        && let Some(e) = rec.entry(&t)?
    {
        let parts = match &e.body {
            Py::Dict(_) => e.body.get("parts").cloned().unwrap_or(Py::None),
            _ => return fwd("a Turn whose body isn't an object"),
        };
        let mut texts: Vec<String> = Vec::new();
        match parts {
            v if !v.truthy() => {}
            Py::List(items) => {
                for p in items {
                    if !p.is_dict() {
                        return fwd("a part that isn't an object");
                    }
                    if p.get("type").and_then(Py::as_str) != Some("text") {
                        if matches!(p.get("type"), Some(Py::Str(_)) | None | Some(Py::None)) {
                            continue;
                        }
                        return fwd("a part type `==` reads its own way");
                    }
                    match p.get("text") {
                        None => texts.push(String::new()),
                        Some(Py::Str(s)) => texts.push(s.clone()),
                        Some(_) => return fwd("a part whose text isn't text"),
                    }
                }
            }
            _ => return fwd("parts that aren't a list"),
        }
        words = strip(&texts.join(" ")).to_owned();
    }
    if words.is_empty() {
        words = exp.because.clone().unwrap_or_default();
    }
    Ok(strip(&words).to_owned())
}

fn ruled(signal: &str, reference: &str, reason: &str, because: String) -> Py {
    pyjson::dict([
        ("signal", Py::str(signal)),
        ("ref", Py::str(reference)),
        ("reason", Py::str(reason)),
        ("because", Py::str(because)),
    ])
}

/// `learning._requests_under`: (request, the one it is under), breadth first, Python's bound.
fn requests_under(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<(Act, String)>> {
    let mut out: Vec<(Act, String)> = Vec::new();
    let mut seen = vec![expectation.to_owned()];
    let mut frontier = vec![expectation.to_owned()];
    for _ in 0..TREE_DEPTH {
        let mut next = Vec::new();
        for node in &frontier {
            for a in rec.children(node)? {
                if !a.is(EXPECTATION) || seen.contains(&a.id) || out.len() >= TREE_NODES {
                    continue;
                }
                if says(&a, MARK)? {
                    continue;
                }
                seen.push(a.id.clone());
                next.push(a.id.clone());
                out.push((a, node.clone()));
            }
        }
        frontier = next;
        if frontier.is_empty() || out.len() >= TREE_NODES {
            break;
        }
    }
    Ok(out)
}

/// `learning._executed(cv, child, under)`.
fn executed(rec: &mut Rec<'_, '_>, child: &str, under: &str) -> R<Vec<String>> {
    let mut out: Vec<String> = rec
        .children(child)?
        .into_iter()
        .filter(|a| a.is(ASSIGNED) || a.is(STARTED) || a.is(CLAIMED))
        .map(|a| a.id)
        .collect();
    for a in rec.children(under)? {
        if a.is(DELEGATED) && a.about_has(child)? {
            out.push(a.id);
        }
    }
    Ok(out)
}

/// An actor or carrier that is a reference, else `None` (`- {None}`).
fn named(v: Option<&Py>) -> R<Option<String>> {
    match v {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(s)) => Ok(Some(s.clone())),
        Some(_) => fwd("a participant named by something odd"),
    }
}

/// `learning._doing(cv, expectation)`.
fn doing(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for a in rec.children(&exp.id)? {
        if a.is(STARTED) || a.is(CLAIMED) {
            out.extend(a.actor.clone());
        } else if a.is(ASSIGNED) {
            out.extend(named(a.about_first()?)?);
        }
    }
    out.extend(assigned_carrier(rec, exp)?.0);
    Ok(out)
}

/// `learning._authorisers(cv, expectation)`.
fn authorisers(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Vec<String>> {
    let mut who: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut node = Some(exp.id.clone());
    while let Some(id) =
        node.filter(|n| !n.is_empty() && !seen.contains(n) && seen.len() <= TREE_NODES)
    {
        seen.push(id.clone());
        let a = rec.act(Some(&id))?;
        if let Some(a) = &a
            && a.is(EXPECTATION)
            && let Some(actor) = a.actor.clone().filter(|x| !x.is_empty())
        {
            who.push(actor);
        }
        node = a.and_then(|a| a.caused_by);
    }
    let doing = doing(rec, exp)?;
    who.retain(|w| !doing.contains(w));
    Ok(who)
}

/// `learning._owner_acts(cv, expectation)`, in Python's order.
fn owner_acts(rec: &mut Rec<'_, '_>, exp: &Act, who: &[String]) -> R<Vec<Act>> {
    let by = |a: &Act| a.actor.as_ref().is_some_and(|x| who.contains(x));
    let mut out = Vec::new();
    for a in rec.children(&exp.id)? {
        if a.is("follow-up-attached") {
            let asked = named(a.detail_get("request")?)?;
            if rec.act(asked.as_deref())?.is_some_and(|r| by(&r)) {
                out.push(a);
            }
        } else if a.is(ASSIGNED) {
            if by(&a) {
                out.push(a);
            }
        } else if a.is(EXPECTATION) && !says(&a, MARK)? {
            let decision = expects(&a)?.as_deref() == Some("decision");
            if by(&a) {
                out.push(a.clone());
            }
            if decision {
                for r in rec.children(&a.id)? {
                    if r.is("decision-answered") && by(&r) {
                        out.push(r);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// `follow_up_label(value)`.
fn follow_up_label(v: FollowUp) -> String {
    match v {
        FollowUp::Ask => "Asks before pursuing side work".into(),
        FollowUp::Unrestricted => "May pursue side work freely".into(),
        FollowUp::Depth(n) => {
            format!(
                "May pursue side work {n} generation{} deep",
                if n != 1 { "s" } else { "" }
            )
        }
    }
}

/// `pursuit_permitted(cv, finding)`: its generation and the permission, when it covers it.
fn permitted(rec: &mut Rec<'_, '_>, finding: &Act) -> R<Option<(i64, FollowUp)>> {
    if !is_finding(rec, finding)? || owner_decided(rec, &finding.id)?.is_some() {
        return Ok(None);
    }
    let (_, generation) = discovery(rec, &finding.id)?;
    let allowed = follow_up_for(rec, &finding.id)?;
    let ok = match allowed {
        FollowUp::Unrestricted => true,
        FollowUp::Depth(d) => i128::from(generation) <= d,
        FollowUp::Ask => false,
    };
    Ok(ok.then_some((generation, allowed)))
}

/// `learning._scope`: what it rules out; a scope event that fires forwards.
fn scope(rec: &mut Rec<'_, '_>, exp: &Act, out: &mut Vec<Py>) -> R<()> {
    const S: &str = "scope-expansion";
    let met_claims: Vec<Act> = claims_of(rec, &exp.id)?
        .into_iter()
        .filter(|a| matches!(a.detail_get("result"), Ok(Some(Py::Str(r))) if r == "met"))
        .collect();
    let (who, owner, doing) = if met_claims.is_empty() {
        (Vec::new(), Vec::new(), Vec::new())
    } else {
        let who = authorisers(rec, exp)?;
        let owner = owner_acts(rec, exp, &who)?;
        (who, owner, doing(rec, exp)?)
    };
    let children = requests_under(rec, &exp.id)?;
    for (child, under) in &children {
        let kind = expects(child)?;
        let words = clip(&said_of(rec, &child.id)?, 200);
        // `{said!r}`, spelled only where it is said.
        let quoted = || repr(&words);
        if let Some(k) = kind.as_deref().filter(|k| NOT_WORK.contains(k)) {
            let said = quoted()?;
            out.push(ruled(
                S,
                &child.id,
                "clarification",
                format!("a {k} asked of somebody, not work done under this request: {said}"),
            ));
            continue;
        }
        let started = executed(rec, &child.id, under)?;
        if is_finding(rec, child)? {
            let said = quoted()?;
            if started.is_empty() {
                out.push(ruled(
                    S,
                    &child.id,
                    "deferred",
                    format!("found and left for another bounded task, not pursued here: {said}"),
                ));
                continue;
            }
            if let Some(chosen) = owner_selected(rec, &child.id)? {
                out.push(ruled(
                    S,
                    &child.id,
                    "owner-authorized",
                    format!("the owner chose to pursue this ({chosen}): {said}"),
                ));
                continue;
            }
            if let Some((generation, allowed)) = permitted(rec, child)? {
                out.push(ruled(
                    S,
                    &child.id,
                    "within-authorization",
                    format!(
                        "generation {generation} of discovered work, inside the permission on this \
                         request ({}): {said}",
                        follow_up_label(allowed)
                    ),
                ));
                continue;
            }
            return fwd("discovered work pursued past permission (a learning signal)");
        }
        if started.is_empty() {
            continue;
        }
        if *under != exp.id {
            // `own_trunk_between(child)`: a finding between it and this request.
            let parent = |id: &str| {
                children
                    .iter()
                    .find(|(c, _)| c.id == id)
                    .map(|(_, u)| u.clone())
            };
            let mut node = Some(under.clone());
            let mut between = false;
            while let Some(n) = node.filter(|n| *n != exp.id) {
                let Some(a) = rec.act(Some(&n))? else {
                    break;
                };
                if a.is(EXPECTATION) && is_finding(rec, &a)? {
                    between = true;
                    break;
                }
                node = parent(&n);
            }
            if between || !child.actor.as_ref().is_some_and(|a| doing.contains(a)) {
                continue;
            }
        }
        let Some(claim) = met_claims.iter().rev().find(|c| c.seq < child.seq) else {
            continue;
        };
        let said = quoted()?;
        if child.actor.as_ref().is_some_and(|a| who.contains(a)) {
            out.push(ruled(
                S,
                &child.id,
                "owner-authorized",
                format!("recorded under this request by the person it answers to: {said}"),
            ));
            continue;
        }
        if let Some(last) = owner
            .iter()
            .rev()
            .find(|a| claim.seq < a.seq && a.seq < child.seq)
        {
            out.push(ruled(
                S,
                &child.id,
                "owner-authorized",
                format!(
                    "handed out after the met claim {}, and after the person this request answers \
                     to acted on it ({} {}): {said}",
                    claim.id, last.act, last.id
                ),
            ));
            continue;
        }
        return fwd("work handed out after a met claim (a learning signal)");
    }
    for a in rec.children(&exp.id)? {
        if a.is(ASSIGNED) && says(&a, CHANGE)? {
            let because = repr(&clip(a.because.as_deref().unwrap_or(""), 200))?;
            out.push(ruled(
                S,
                &a.id,
                "adapted-and-recorded",
                format!(
                    "the carrier changed the Workflow governing this request, with its reason and \
                     evidence, rather than working outside it: {because}"
                ),
            ));
            continue;
        }
        if !MOVED.contains(&a.act.as_str()) {
            continue;
        }
        let about: Vec<Py> = match &a.about {
            Py::None => Vec::new(),
            Py::List(items) => items.clone(),
            _ => return fwd("an act whose `about` isn't a list"),
        };
        let mut procedural: Vec<String> = Vec::new();
        for eid in about {
            let Some(eid) = eid.as_str().map(str::to_owned) else {
                return fwd("an act naming something odd");
            };
            let Some(e) = rec.entry(&eid)? else {
                continue;
            };
            let kind = e.def_name.clone().unwrap_or_else(|| "entry".into());
            let knows = match crate::turns::definition(rec, &kind)? {
                Some((_, body)) if body.is_dict() => body.get("knowing").cloned(),
                _ => None,
            };
            if knows.as_ref().and_then(Py::as_str) == Some("how") {
                procedural.push(eid);
            }
        }
        if !procedural.is_empty() {
            let because = repr(&clip(a.because.as_deref().unwrap_or(""), 200))?;
            out.push(ruled(
                S,
                &a.id,
                "adapted-and-recorded",
                format!(
                    "governing material was {} under this work ({}) -- put forward, not acted on: \
                     {because}",
                    a.act,
                    procedural.join(", ")
                ),
            ));
        }
    }
    Ok(())
}

/// `learning._corrections`.
fn corrections(rec: &mut Rec<'_, '_>, exp: &Act, out: &mut Vec<Py>) -> R<()> {
    let short: Vec<Act> = claims_of(rec, &exp.id)?
        .into_iter()
        .filter(|a| matches!(a.detail_get("result"), Ok(Some(Py::Str(r))) if r == "not-met"))
        .collect();
    if short.len() >= CORRECTIONS {
        return fwd("a request claimed short of met again (a learning signal)");
    }
    if let Some(last) = short.last() {
        out.push(ruled(
            "repeated-correction",
            &last.id,
            "single-correction",
            format!(
                "claimed not-met {} time(s); {CORRECTIONS} is where it is read as repeated",
                short.len()
            ),
        ));
    }
    Ok(())
}

/// `learning._failure`: a failed run of the request is Python's to read (its classes, M4).
fn failure(rec: &mut Rec<'_, '_>, exp: &Act) -> R<()> {
    for a in rec.children(&exp.id)? {
        if a.is(FAILED) {
            return fwd("a failed attempt at the request (a learning question)");
        }
        if a.is(STARTED) {
            for e in rec.children(&a.id)? {
                if e.is(FAILED) {
                    return fwd("a failed run of the request (a learning question)");
                }
            }
        }
    }
    Ok(())
}

/// `learning._contested` fires nothing: no challenge in the record stands open. Which governing
/// material a session's brief supplies is composition's (M5), so any open challenge forwards.
fn contested(rec: &mut Rec<'_, '_>) -> R<()> {
    let mut disputes: Vec<(String, String)> = Vec::new();
    rec.tx.query(DISPUTES, &[], &mut |row| {
        disputes.push((
            text_col(row, 0)?.unwrap_or_default(),
            text_col(row, 1)?.unwrap_or_default(),
        ));
        Ok(Flow::Continue)
    })?;
    for (id, target) in disputes {
        let mut closed = false;
        for (relation, key) in [("supports", "sets_aside"), ("withdraws", "dispute")] {
            rec.tx.query(
                LINK_BODIES_TO,
                &[Param::Text(&target), Param::Text(relation)],
                &mut |row| {
                    if let Some(body) = json_col(row, 0)?
                        && body.get(key).and_then(Py::as_str) == Some(id.as_str())
                    {
                        closed = true;
                        return Ok(Flow::Stop);
                    }
                    Ok(Flow::Continue)
                },
            )?;
        }
        if !closed {
            return fwd(
                "an open challenge in the record (_contested reads the brief's governance)",
            );
        }
    }
    Ok(())
}

/// `learning._adopted` fires nothing. A claim short of met is read against adopted material by
/// its words (`knowledge.considered`, M5); a met claim naming standing material forwards where the
/// carrier was ever delivered anything.
fn adopted(rec: &mut Rec<'_, '_>, exp: &Act) -> R<()> {
    let claims = claims_of(rec, &exp.id)?;
    let Some(latest) = claims.last() else {
        return Ok(());
    };
    let result = latest.detail_get("result")?.cloned();
    if !matches!(&result, Some(Py::Str(r)) if r == "met") {
        let summary = match latest.detail_get("summary")? {
            None => String::new(),
            Some(v) if !v.truthy() => String::new(),
            Some(Py::Str(s)) => s.clone(),
            Some(_) => return fwd("a claim's summary `str()` would spell"),
        };
        if !clip(&summary, 400).is_empty() {
            return fwd("a claim short of met, read against adopted material (considered)");
        }
        return Ok(());
    }
    let mut ids: Vec<String> = Vec::new();
    for c in &claims {
        let mut said: Vec<String> = Vec::new();
        match c.detail_get("summary")? {
            None => said.push(String::new()),
            Some(v) if !v.truthy() => said.push(String::new()),
            Some(Py::Str(s)) => said.push(s.clone()),
            Some(_) => return fwd("a claim's summary `str()` would spell"),
        }
        match c.detail_get("evidence")? {
            None => {}
            Some(v) if !v.truthy() => {}
            Some(Py::List(items)) => {
                for e in items {
                    match e {
                        Py::Str(s) => said.push(s.clone()),
                        _ => return fwd("evidence `str()` would spell"),
                    }
                }
            }
            Some(_) => return fwd("evidence that isn't a list"),
        }
        said.push(String::new());
        for id in entry_ids(&said.join(" ")) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    let standing = standings(rec, &ids)?;
    if !ids.iter().any(|i| standing.get(i).is_some_and(|s| s.0)) {
        return Ok(());
    }
    let carrier = match assigned_carrier(rec, exp)?.0 {
        Some(c) if !c.is_empty() => Some(c),
        _ => exp.actor.clone(),
    };
    let Some(carrier) = carrier else {
        return Ok(());
    };
    let mut any = false;
    rec.tx
        .query(DELIVERED_TO, &[Param::Text(&carrier)], &mut |_| {
            any = true;
            Ok(Flow::Stop)
        })?;
    if any {
        return fwd("standing material the claim names, delivered or not (a learning signal)");
    }
    Ok(())
}

/// `learning.after_outcome(cv, expectation)`'s answer, where nothing fires: what it ruled out.
pub(crate) fn learning(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Py> {
    let Some(exp) = rec.expectation(Some(expectation))? else {
        return fwd("a request the learning hook can't read");
    };
    if says(&exp, MARK)? {
        return fwd("a learning evaluation's own outcome");
    }
    let mut out = Vec::new();
    scope(rec, &exp, &mut out)?;
    corrections(rec, &exp, &mut out)?;
    failure(rec, &exp)?;
    contested(rec)?;
    adopted(rec, &exp)?;
    Ok(pyjson::dict([
        ("request", Py::str(expectation)),
        ("trigger", Py::str("outcome-recorded")),
        ("evaluated", Py::Bool(false)),
        ("fired", Py::List(Vec::new())),
        ("ruled_out", Py::List(out)),
        ("unread", Py::List(Vec::new())),
        ("opened", Py::List(Vec::new())),
        ("deduped", Py::List(Vec::new())),
        ("why", Py::str(NO_SIGNAL)),
    ]))
}

// -- the op ----------------------------------------------------------------------------------------

/// `completion.RECORD_OUTCOME_RESULTS`.
fn result_of(word: &str) -> Option<&'static str> {
    match word {
        "done" => Some("met"),
        "partial" => Some("partly"),
        "abandoned" | "blocked" | "failed" => Some("not-met"),
        _ => None,
    }
}

/// The `record_outcome` branch. Its key's answer; `learning` and `rendering` are the job's after
/// the key ([`Rec::after`]).
pub(crate) fn record_outcome(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let w = who(grant)?;
    if grant.scope != "manual-session" {
        return fwd("record_outcome outside a hand-started session");
    }
    if let Some(refused) = under_not_taken(args, "record_outcome")? {
        return Ok(refused);
    }
    let actor = w.actor.clone();
    let expectation = text_arg(args, "expectation")?;
    let recorded = rec.act(Some(&expectation))?;
    let owner_granted = granted(rec, &expectation, &actor)?;
    let taken = match &recorded {
        Some(a) if a.is(EXPECTATION) => taken_up_by(rec, a, &actor)?,
        _ => false,
    };
    let mut exp = recorded.clone();
    let mut manual = match &exp {
        Some(a) => says(a, "manual_session")?,
        None => false,
    };
    if taken || owner_granted {
        match &mut exp {
            Some(e) => e.actor = Some(actor.clone()),
            None => return fwd("a grant over a request the record doesn't hold"),
        }
        manual = true;
    }
    let carried = match &exp {
        Some(e) if e.is(EXPECTATION) && manual => session_side(rec, e.actor.as_deref(), &actor)?,
        _ => false,
    };
    let (Some(exp), Some(recorded), true) = (exp, recorded, carried) else {
        return Ok(structured(
            "record_outcome",
            "ownership",
            format!(
                "{} is not a request a hand-started session recorded (record_request, or remaining \
                 work from an outcome), nor work one took up",
                repr(&expectation)?
            ),
            vec![
                "record_outcome(expectation=<a request a session recorded>, ...)".into(),
                "contribute(kind, text, regarding=[...]) to say what you found about other work"
                    .into(),
            ],
            Some("that work's carrier, who closes it".into()),
        ));
    };
    let may_claim = recorded.actor.as_deref() == Some(actor.as_str())
        || assigned_carrier(rec, &recorded)?.0.as_deref() == Some(actor.as_str())
        || owner_granted;
    let result = text_arg(args, "result")?;
    let Some(claimed) = result_of(&result) else {
        return Ok(plain_refusal(
            "result is done, partial, abandoned, blocked or failed".into(),
        ));
    };
    let outcome = text_arg(args, "outcome")?;
    if outcome.is_empty() {
        return Ok(plain_refusal(
            "an outcome needs saying what happened".into(),
        ));
    }
    let references = list_arg(args, "references")?;
    let mut runtimes: Vec<String> = Vec::new();
    for x in list_arg(args, "runtimes")? {
        match x {
            Py::Str(s) if !strip(&s).is_empty() => runtimes.push(strip(&s).to_owned()),
            Py::Str(_) => {}
            _ => return fwd("a runtime `str()` would spell"),
        }
    }
    let remaining = list_arg(args, "remaining")?;
    if !remaining.is_empty()
        && let Some(park) = parked_over(rec, &expectation)?
    {
        let why = stop_words(rec, &park)?;
        return Ok(plain_refusal(format!(
            "{why}; record the outcome without remaining work, which is the owner's to ask for"
        )));
    }
    let refs: Vec<String> = references.iter().map(label).collect::<R<_>>()?;
    let mut lines = vec![outcome.clone(), format!("Result: {result}")];
    if !refs.is_empty() {
        lines.push(format!("References: {}", refs.join("; ")));
    }
    if !runtimes.is_empty() {
        lines.push(format!("Runtimes: {}", runtimes.join(", ")));
    }
    let left: Vec<String> = remaining.iter().map(label).collect::<R<_>>()?;
    if !left.is_empty() {
        lines.push(format!("Remaining: {}", left.join("; ")));
    }
    let Some(conversation) = exp.conversation.clone().filter(|c| !c.is_empty()) else {
        return fwd("a request in no Conversation");
    };
    let own_turn = exp.turn.clone().filter(|t| !t.is_empty());
    // UNDER THE REQUEST'S OWN POST, as `respond` answers.
    if let Some(refused) = crate::thread_placement::refuse_answer_placement(
        rec,
        args,
        &expectation,
        own_turn.as_deref(),
        &actor,
    )? {
        return Ok(refused);
    }
    if may_claim && args.get("approval").is_some() {
        return fwd("an approval with the claim (decision_approval.bind)");
    }
    if may_claim && claimed != "met" {
        return fwd(
            "a claim short of met (its continuation, and the adopted material it is read against)",
        );
    }
    let owner_wait = match args.get("owner_wait") {
        Some(v) if v.truthy() => match v {
            Py::Str(s) => Some(one_line(s, 1000)).filter(|w| !w.is_empty()),
            _ => return fwd("an owner_wait `str()` would spell"),
        },
        _ => None,
    };
    // The refusals Python makes inside its write are made here, before anything is written.
    let mut items: Vec<(String, Py)> = Vec::new();
    for (item, work) in remaining.iter().zip(&left) {
        let work = strip(work).to_owned();
        if work.is_empty() {
            return Ok(plain_refusal("remaining work needs text".into()));
        }
        items.push((work, item.clone()));
    }
    let mut about = Vec::new();
    for x in &references {
        if !x.is_dict() {
            continue;
        }
        let r = match x.get("ref") {
            None => String::new(),
            Some(v) if !v.truthy() => String::new(),
            Some(Py::Str(s)) => s.clone(),
            Some(_) => return fwd("a reference `str()` would spell"),
        };
        if entry_ref(&r) {
            about.push(Py::str(r));
        }
    }

    // -- the writes, in Python's order ---------------------------------------------------------
    let run = (&grant.execution, &grant.runtime);
    let text = lines.join("\n\n");
    let parts = vec![pyjson::dict([
        ("type", Py::str("text")),
        ("text", Py::str(&text)),
    ])];
    let turn = say(
        rec,
        world,
        &conversation,
        &actor,
        parts,
        own_turn.as_deref(),
        &w.wrote,
        Vec::new(),
    )?;
    about.insert(0, Py::str(&turn));
    let outcome_act = act(
        rec,
        world,
        &actor,
        OUTCOME_RECORDED,
        Some(&conversation),
        Some(&turn),
        Some(run),
        Py::str(&outcome),
        Some(&expectation),
        about,
        pyjson::dict([
            ("result", Py::str(&result)),
            ("references", Py::List(references.clone())),
            ("runtimes", Py::List(runtimes.iter().map(Py::str).collect())),
        ]),
    )?;
    let claim = if may_claim {
        let summary = one_line(&outcome, 1000);
        let mut evidence: Vec<Py> = Vec::new();
        for r in &refs {
            if !strip(r).is_empty() && evidence.len() < 50 {
                evidence.push(Py::str(one_line(r, 300)));
            }
        }
        let mut detail = pyjson::dict([("result", Py::str("met"))]);
        if let Some(wait) = &owner_wait {
            detail.set("owner_wait", Py::str(wait));
        }
        detail.set("summary", Py::str(one_line(&summary, 1000)));
        detail.set("evidence", Py::List(evidence));
        detail.set("result_kind", Py::str(&result));
        detail.set("because", Py::str(&outcome));
        detail.set("claimed_by", Py::opt_str(grant.execution.as_deref()));
        detail.set("runtime", Py::opt_str(grant.runtime.as_deref()));
        detail.set("participant", Py::str(&actor));
        detail.set("via", Py::str("record_outcome"));
        detail.set("reply_turn", Py::str(&turn));
        let because = if summary.is_empty() {
            "claimed met".to_owned()
        } else {
            summary.clone()
        };
        Some(act(
            rec,
            world,
            &actor,
            CLAIMED,
            Some(&conversation),
            Some(&turn),
            Some(run),
            Py::str(one_line(&because, 400)),
            Some(&expectation),
            vec![Py::str(&expectation)],
            detail,
        )?)
    } else {
        None
    };
    let mut kept = Vec::new();
    for (work, item) in items {
        let because = match item.get("because") {
            Some(v) if item.is_dict() && v.truthy() => match v {
                Py::Str(s) => s.clone(),
                _ => return fwd("a `because` `str()` would spell"),
            },
            _ => work.clone(),
        };
        let pending_turn = say(
            rec,
            world,
            &conversation,
            &actor,
            vec![pyjson::dict([
                ("type", Py::str("text")),
                ("text", Py::str(&work)),
            ])],
            None,
            &w.wrote,
            Vec::new(),
        )?;
        let mut detail = pyjson::dict([
            ("remaining_from", Py::str(&expectation)),
            ("manual_session", Py::Bool(true)),
            ("session_execution", Py::opt_str(grant.execution.as_deref())),
        ]);
        if item.is_dict() {
            for k in ["repository", "branch"] {
                if let Some(v) = item.get(k).filter(|v| v.truthy()) {
                    detail.set(k, v.clone());
                }
            }
        }
        detail.set("expects", Py::str("result"));
        let pending = act(
            rec,
            world,
            &actor,
            EXPECTATION,
            Some(&conversation),
            Some(&pending_turn),
            None,
            Py::str(because),
            Some(&outcome_act),
            Vec::new(),
            detail,
        )?;
        let discovered = act(
            rec,
            world,
            &actor,
            DISCOVERED,
            Some(&conversation),
            Some(&pending_turn),
            Some(run),
            Py::str("remaining after the recorded outcome"),
            Some(&outcome_act),
            vec![Py::str(&pending)],
            Py::Dict(Vec::new()),
        )?;
        kept.push(pyjson::dict([
            ("turn", Py::str(pending_turn)),
            ("expectation", Py::str(pending)),
            ("recorded", Py::str(discovered)),
        ]));
    }
    rec.forget();
    let (reconciled, met) = match &claim {
        Some(c) => {
            let (r, met) = reconcile(
                rec,
                world,
                &recorded,
                c,
                &actor,
                &conversation,
                &turn,
                run,
                &outcome,
            )?;
            (r, met)
        }
        None => (Py::None, None),
    };
    let fulfilled = match (&reconciled, &met) {
        (Py::Dict(_), Some(m)) => Py::str(m),
        _ => Py::None,
    };
    if result == "done" {
        rec.forget();
        reconsideration(rec, &expectation, met.as_deref())?;
    }
    let mut body = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("conversation", Py::str(&conversation)),
        ("turn", Py::str(&turn)),
        ("expectation", Py::str(&expectation)),
        ("outcome_act", Py::str(&outcome_act)),
        ("result", Py::str(&result)),
        ("fulfilled_by", fulfilled),
        ("claim", Py::opt_str(claim.as_deref())),
        ("reconciled", reconciled),
    ]);
    if !may_claim {
        body.set("claim_why_not", Py::str(CLAIM_WHY_NOT));
    }
    body.set("remaining", Py::List(kept));
    body.set("reconsideration", Py::None);
    body.set("note", Py::str(NOTE));
    rec.after = Some((expectation, text));
    Ok(Answer { status: 200, body })
}

#[cfg(test)]
mod review_folding_tests {
    use super::*;

    /// `stage.is_review(line, None, "")` from Python 3.12, for lines outside ASCII that native completion
    /// once forwarded (there is no forward under native dispatch: the claim went uncommitted).
    #[test]
    fn a_review_outside_ascii_is_read_as_python_reads_it() {
        let cases = [
            ("Please re-review the change", true),
            ("Caf\u{e9} review of the menu", false),
            ("Rev\u{131}ew this (dotless i)", true),
            ("RE-REV\u{130}EW now", true),
            ("Inde\u{17f}pendent check", false),
            ("independent\u{3000}check the build", true),
            ("Write the r\u{e9}sum\u{e9}, then review", false),
            ("review\u{e9} is not a word end", false),
            ("review\u{301} combining mark", true),
            ("na\u{ef}ve independent check here", true),
            ("@ana: please review", true),
            ("@\u{e9}mile, review the spec", true),
            ("Fix the bug \u{2014} no review", false),
            ("\u{2014} re-review", true),
            ("the \u{212a}ey review", false),
            ("a reviewer\u{b2} squared", false),
            ("d\u{e9}j\u{e0} vu, re-review it", true),
            ("\u{131}ndependent check", true),
            ("Now \u{e9} review", false),
            ("\u{e9} re-review", true),
            ("review\u{2167} roman numeral", false),
        ];
        for (line, python) in cases {
            let brief = Py::str(line);
            let none = Py::None;
            let got = is_review([&brief, &none], "").unwrap_or_else(|_| panic!("forwarded: {line:?}"));
            assert_eq!(got, python, "{line:?}");
        }
    }
}
