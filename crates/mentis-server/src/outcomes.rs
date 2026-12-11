//! `record_outcome` on the Turn-writing core's job (M3): a hand-started session closes a request
//! it carries (`worker._operation`'s branch): the outcome Turn under the request's own post, its
//! `manual-session-outcome-recorded` act, the session's claim (`completion.claim`, with the
//! approval it presents and, short of met, what can continue it), the remaining work it names, the
//! claim's reconciliation (`completion.reconcile`: met, or pending for what `completion._rules`
//! holds it on), the finished trunk's offer (`reconsider_after`), and what the learning hook read
//! and opened (`learning.after_outcome`), in one transaction with the op key. A refused approval
//! writes none of it.
//!
//! **Authority is the record's, in the job**: who may close it (`_session_side`, `_taken_up_by`,
//! the owner's grant), who may claim it, and the owner's stop over remaining work are read where the
//! writer stands.
//!
//! **Forwarded, decided before the job's commit** (the job rolls back, so nothing of it stays):
//! what a reading it shares can't answer as Python does (a value Python would spell with `str()`,
//! text `repr` can't quote, a record shape `completion._rules` or the learning hook can't read).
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
    Act, Grant, R, Rec, fwd, repr, standings, text_arg, text_col,
};
use crate::leases::{Answer, is_py_space, plain_refusal, structured};
use crate::resumption::status::NO_CONTINUATION;
use crate::session_work::{
    assigned_carrier, governed_named, granted, parked_over, session_side, stop_words, taken_up_by, under_not_taken,
};
use crate::turns::{EXPECTATION, World, act, say, who};

/// Historical act names (before 2026-12-10): a run cancelled to be restarted after its consent
/// narrowed, and a restart held at the limit. Nothing records them now; they are read only so
/// that work stopped that way still reads as it was.
const HISTORICAL_RESTART_ASKED: &str = "execution-restart-asked";

const OUTCOME_RECORDED: &str = "manual-session-outcome-recorded";
const CLAIMED: &str = "outcome-claimed";
pub(crate) const PENDING: &str = "outcome-pending";
const MET: &str = "expectation-met";
const DISCOVERED: &str = "work-discovered";
const ASSIGNED: &str = "expectation-assigned";
const STARTED: &str = "execution-started";
const DELEGATED: &str = "work-delegated";
const FAILED: &str = "delivery-failed";
/// `learning.MARK`.
const MARK: &str = "learning_evaluation";

const NOTE: &str =
    "record findings and lessons with record_material, using this outcome Turn as basis";
const CLAIM_WHY_NOT: &str = "a claim is made only by the session participant that recorded this \
     request, took it up or was granted it; an earlier identity of the same agent records the \
     outcome without claiming it";

// -- the statements ------------------------------------------------------------------------------

/// Every challenge in the record (`disputes` links: a link's definition is its Relation), by
/// `idx_entry_definition`.
pub(crate) const DISPUTES: &str = "SELECT id, link_to FROM entry WHERE def_name = 'disputes' \
     AND link_relation = 'disputes' ORDER BY seq";
/// The links to an entry by one Relation, with their bodies (`idx_entry_link_to`).
pub(crate) const LINK_BODIES_TO: &str =
    "SELECT body FROM entry WHERE link_to = ?1 AND link_relation = ?2 ORDER BY seq";
/// Whether a Participant was ever delivered anything (`idx_delivery_participant`).
pub(crate) const DELIVERED_TO: &str = "SELECT 1 FROM delivery WHERE participant = ?1 LIMIT 1";
/// Standing outcomes linked to an effectiveness item are filtered below; this
/// bounded lookup first finds only outcomes recorded after the evaluation was
/// opened, exactly as `learning.verdicts_missing` does.
const OUTCOMES_SINCE: &str = "SELECT DISTINCT source.id FROM entry AS link \
     JOIN entry AS source ON source.id = link.link_from \
     WHERE link.link_to = ?1 AND link.link_relation = 'outcome-of' \
     AND source.recorded_at >= ?2 ORDER BY source.seq";

/// Every version of a Kind's definition (`idx_entry_def`).
pub(crate) const KIND_VERSIONS: &str = "SELECT body FROM entry WHERE family = 'definition'      AND def_name = ?1 ORDER BY def_version DESC, seq";

pub const STATEMENTS: [&str; 5] =
    [DISPUTES, LINK_BODIES_TO, DELIVERED_TO, OUTCOMES_SINCE, KIND_VERSIONS];

// -- Python's words ------------------------------------------------------------------------------

/// `str.strip()`.
pub(crate) fn strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

/// `" ".join(text.split())`.
pub(crate) fn squeeze(text: &str) -> String {
    text.split(is_py_space)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `completion.one_line(value, limit)` of text: one clipped printable line.
pub(crate) fn one_line(text: &str, limit: usize) -> String {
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
pub(crate) fn clip(words: &str, limit: usize) -> String {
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
pub(crate) fn entry_ids(text: &str) -> Vec<String> {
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
pub(crate) fn claims_of(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<Act>> {
    let mut got: Vec<Act> = rec
        .children(expectation)?
        .into_iter()
        .filter(|a| a.is(CLAIMED))
        .collect();
    got.sort_by_key(|a| a.seq);
    Ok(got)
}

/// `(a["detail"] or {}).get(key)` is truthy.
pub(crate) fn says(a: &Act, key: &str) -> R<bool> {
    Ok(a.detail_get(key)?.is_some_and(Py::truthy))
}

/// `learning.verdicts_missing`: each adoption-effectiveness signal names an
/// exact lesson, and an `outcome-of` that lesson must have been recorded no
/// earlier than the evaluation request and not superseded since
/// (`ladder.outcomes_of`). An outcome is evidence, not governance: its Kind is
/// not standing-apt, so it never "stands", and requiring that held every
/// native evaluation pending for good. Other learning evaluations have no
/// verdict gate.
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
                .any(|(_, superseded)| !*superseded);
        if !recorded {
            missing.push(lesson.to_owned());
        }
    }
    Ok(missing)
}

/// The detail's `expects`, as text (`None` for anything else).
pub(crate) fn expects(a: &Act) -> R<Option<String>> {
    Ok(a.detail_get("expects")?
        .and_then(Py::as_str)
        .map(str::to_owned))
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

/// `completion.review_required(cv, expectation)`: the Workflow governing this request has a review
/// activity (by the Persona it names, or by what it asks), and the request is not itself review
/// work ([`native_review_request`]). Answered here whole; a shape Python spells its own way
/// forwards as a compatibility path.
pub(crate) fn review_required(rec: &mut Rec<'_, '_>, exp: &Act) -> R<bool> {
    if review_step(rec, exp)? {
        return Ok(!native_review_request(rec, exp)?);
    }
    Ok(false)
}

/// The first half of `review_required`: whether a Workflow governing `exp` (and not an activity it
/// was handed under) has a review activity.
fn review_step(rec: &mut Rec<'_, '_>, exp: &Act) -> R<bool> {
    if activity_named(rec, exp)? {
        return Ok(false);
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
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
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
            let kind = expects(child)?;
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
            } else if says(child, "returns_to")? {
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
        } else if child.is("work-awaited")
            && let Some(id) = child.about_first()?.and_then(Py::as_str)
                && !child_met(rec, id)?
                && matches!(
                    native_child_state(rec, id)?.0.as_str(),
                    "running" | "not-ended"
                )
            {
                reasons.push(format!("awaited work {id} has not ended"));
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
    // (This older reading always reconciles: a shape `review_required` can't read holds the claim.)
    if review_required(rec, exp).unwrap_or(true) && !review_passed {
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
    let required = review_required(rec, work)?;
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
    Ok(newest_verdict(rec, work, &own, actor, execution)?.is_some_and(|verdict| {
        verdict
            .detail_get("verdict")
            .ok()
            .flatten()
            .and_then(Py::as_str)
            .is_some_and(|word| word.eq_ignore_ascii_case("pass"))
    }))
}

/// `completion.review_passed(cv, expectation, own=own)`: the newest verdict that may verify this
/// work, when it is a pass.
pub(crate) fn review_passed_act(rec: &mut Rec<'_, '_>, work: &Act, own: &[Act]) -> R<Option<Act>> {
    Ok(newest_verdict(rec, work, own, None, None)?.filter(|verdict| {
        verdict
            .detail_get("verdict")
            .ok()
            .flatten()
            .and_then(Py::as_str)
            .is_some_and(|word| word.eq_ignore_ascii_case("pass"))
    }))
}

/// The newest `review-verdict` that may verify `work` (`verdict_index`), by a participant other
/// than its claimants and from none of their runs.
fn newest_verdict(
    rec: &mut Rec<'_, '_>,
    work: &Act,
    own: &[Act],
    actor: Option<&str>,
    execution: Option<&str>,
) -> R<Option<Act>> {
    let mut claimants = Vec::new();
    let mut runs = Vec::new();
    for act in own {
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
    if let Some(index) = verdict_index(rec)? {
        // the same reading, done once for every item at this position
        let mut newest: Option<&Verdict> = None;
        // A VERDICT WRITTEN LATER that could verify this work is placed by it, and one whose work
        // the record can't say by every work (`verdict_tags`, `KeptItems::act_refs`)
        rec.depend_on(&verdict_for(&work.id));
        rec.depend_on(VERDICT_FOR_ANY);
        for held in &index.verdicts {
            // what this verdict's reading read counts for this item only where its answer could
            // be about this work: the work its review is declared of or sits in, review or not
            // (whether it is a review can change, with the Persona's name or the Turn's words),
            // or where the record could not say
            if held.potential.as_ref().is_none_or(|p| p.contains(&work.id)) {
                rec.contribute(held.read.clone());
            }
            let verdict = &held.act;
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
            // A VERDICT THE RECORD CAN'T WORD is Python's to word only where it could be about
            // this work: exactly as wide as what this item depends on (review round 2, R2-F1)
            let targets = match &held.targets {
                Ok(targets) => targets,
                Err(why) if held.potential.as_ref().is_none_or(|p| p.contains(&work.id)) => {
                    return fwd(why);
                }
                Err(_) => continue,
            };
            if !targets.contains(&work.id) {
                continue;
            }
            if newest.is_none_or(|n| verdict.seq > n.act.seq) {
                newest = Some(held);
            }
        }
        return Ok(newest.map(|held| held.act.clone()));
    }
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
    Ok(newest)
}

/// The review verdicts of a Brain, each with the work it may verify: what `newest_verdict` reads of
/// every one before it keeps the newest for one work, with what each one's reading read.
///
/// PER VERDICT, NOT AS A WHOLE (ops-model-lag review 1): an item that asks depends on the reading
/// of each verdict whose answer could be about it, and on a verdict written later that could verify
/// it (`verdict-for:<work>`, `verdict-for:*`: [`verdict_tags`]), never
/// on everything every verdict's reading read -- that made each of TEST's ~1,100 met items depend
/// on every reviewed work's acts, its runs among them.
pub(crate) struct VerdictIndex {
    verdicts: Vec<Verdict>,
}

/// What a verdict that could verify `work` is placed by.
fn verdict_for(work: &str) -> String {
    format!("verdict-for:{work}")
}

/// What a verdict whose work the record can't say is placed by: every work that asks.
const VERDICT_FOR_ANY: &str = "verdict-for:*";

/// The work `verdict` would verify were its request a review: the work its request declares it
/// reviews (`repository.review_of`) and the work it sits in, review or not; `None` where the
/// record can't say. One computation for the index and for placing a verdict written later.
fn could_verify(rec: &mut Rec<'_, '_>, verdict: &Act) -> R<Option<Vec<String>>> {
    let request = verdict
        .about_first()?
        .and_then(Py::as_str)
        .or(verdict.caused_by.as_deref())
        .map(str::to_owned);
    let Some(review) = rec.expectation(request.as_deref())? else {
        // A REQUEST NAMED BUT NOT IN THE RECORD (yet: a verdict written before it) can't say what
        // it reviews; the reading depends on it, so its coming projects again what asked (R2-F2).
        // One that is in the record and isn't a request never will be
        return Ok(match request.filter(|r| !r.is_empty()) {
            Some(r) if rec.act(Some(&r))?.is_none() => {
                rec.depend_on(&r);
                None
            }
            _ => Some(Vec::new()),
        });
    };
    let potential = (|| -> R<Vec<String>> {
        let declared = review
            .detail_get("repository")?
            .and_then(|repo| repo.get("review_of"))
            .and_then(Py::as_str)
            .map(str::to_owned);
        let enclosing = enclosing_work(rec, &review)?;
        Ok(declared.into_iter().chain(enclosing).collect())
    })();
    match potential {
        Ok(potential) => Ok(Some(potential)),
        Err(crate::artifacts::Stop::Forward(_)) => Ok(None),
        Err(other) => Err(other),
    }
}

/// What a `review-verdict` written after the kept model's cursor is placed by: each work it could
/// verify ([`could_verify`]), or every work that asks where the record can't say.
pub(crate) fn verdict_tags(rec: &mut Rec<'_, '_>, verdict_id: &str) -> R<Vec<String>> {
    let Some(verdict) = rec.act(Some(verdict_id))? else {
        return Ok(vec![VERDICT_FOR_ANY.to_owned()]);
    };
    if !verdict.is("review-verdict") {
        return Ok(Vec::new());
    }
    Ok(match could_verify(rec, &verdict) {
        Ok(Some(works)) => works.iter().map(|w| verdict_for(w)).collect(),
        Ok(None) | Err(crate::artifacts::Stop::Forward(_)) => vec![VERDICT_FOR_ANY.to_owned()],
        Err(other) => return Err(other),
    })
}

struct Verdict {
    act: Act,
    /// The work the verdict's review is declared of or sits in; why the record cannot say.
    targets: Result<Vec<String>, &'static str>,
    /// The work it would verify were its request a review (declared, or enclosing), whether it is
    /// one or not; `None` where the record could not say.
    potential: Option<Vec<String>>,
    /// What this verdict's reading read.
    read: std::sync::Arc<crate::artifacts::Contribution>,
}

/// The verdicts' index at this reading's position, read once for every item projected there.
/// `None` where the reading is a job's own.
fn verdict_index(
    rec: &mut Rec<'_, '_>,
) -> R<Option<std::sync::Arc<VerdictIndex>>> {
    let Some((shared, position)) = rec.shared_verdicts() else {
        return Ok(None);
    };
    if let Some(held) = shared.verdicts_at(position) {
        return Ok(Some(held));
    }
    let mut verdicts = Vec::new();
    // which verdicts there are: the kind, read once (a later one is placed by its kind)
    let Some((all, _)) = rec.scratch_read(|own| own.of_kind("review-verdict"))? else {
        return Ok(None);
    };
    for verdict in all {
        // each verdict read on its own, so what it read is its own
        let read = rec.scratch_read(|own| {
            // the work it would verify were it a review; `None`: the record can't say
            let potential = could_verify(own, &verdict)?;
            let request = verdict
                .about_first()?
                .and_then(Py::as_str)
                .or(verdict.caused_by.as_deref())
                .map(str::to_owned);
            let Some(review) = own.expectation(request.as_deref())? else {
                return Ok((Ok(Vec::new()), potential));
            };
            // what it verifies, as `completion.verdict_index` says (unchanged)
            let targets = (|| -> R<Vec<String>> {
                if !native_review_request(own, &review)? {
                    return Ok(Vec::new());
                }
                let declared = review
                    .detail_get("repository")?
                    .and_then(|repo| repo.get("review_of"))
                    .and_then(Py::as_str)
                    .map(str::to_owned);
                let enclosing = enclosing_work(own, &review)?;
                Ok(declared.into_iter().chain(enclosing).collect())
            })();
            let targets = match targets {
                Ok(targets) => Ok(targets),
                Err(crate::artifacts::Stop::Forward(why)) => Err(why),
                Err(other) => return Err(other),
            };
            Ok((targets, potential))
        })?;
        let Some(((targets, potential), read)) = read else {
            return Ok(None);
        };
        verdicts.push(Verdict {
            act: verdict,
            targets,
            potential,
            read: std::sync::Arc::new(read),
        });
    }
    let index = std::sync::Arc::new(VerdictIndex { verdicts });
    shared.keep_verdicts(position, index.clone());
    Ok(Some(index))
}

/// `completion.is_review_work(cv, expectation)`: this request is itself a review, by a declared
/// `review_of`, by the Persona it wears (its own, else the one the delegation that made it names:
/// the last that names one), or by what it was asked (`stage.is_review`).
pub(crate) fn native_review_request(rec: &mut Rec<'_, '_>, exp: &Act) -> R<bool> {
    if exp
        .detail_get("repository")?
        .filter(|repo| repo.is_dict())
        .and_then(|repo| repo.get("review_of"))
        .is_some_and(Py::truthy)
    {
        return Ok(true);
    }
    let mut persona = exp.detail_get("persona")?.cloned();
    if persona.as_ref().is_none_or(|value| !value.truthy())
        && let Some(parent) = exp.caused_by.as_deref().filter(|p| !p.is_empty())
    {
        // `persona = detail.get("persona") or persona` over every such delegation, in write order.
        for delegated in rec.delegations_of(parent, &exp.id)? {
            if delegated.about_first()?.and_then(Py::as_str) == Some(&exp.id)
                && let Some(named) = delegated.detail_get("persona")?.filter(|p| p.truthy())
            {
                persona = Some(named.clone());
            }
        }
    }
    let name = persona_name(rec, persona.as_ref())?;
    let text = Py::str(text_of(rec, exp.turn.as_deref())?);
    let because = exp.because.as_deref().map(Py::str).unwrap_or(Py::None);
    is_review([&text, &because], &name)
}

/// `completion._text_of(cv, turn)`: the stored Turn's parts' `text`, joined by spaces.
fn text_of(rec: &mut Rec<'_, '_>, turn: Option<&str>) -> R<String> {
    let Some(turn) = turn.filter(|t| !t.is_empty()) else {
        return Ok(String::new());
    };
    let Some(entry) = rec.entry(turn)? else {
        return Ok(String::new());
    };
    let parts = match &entry.body {
        body if !body.truthy() => return Ok(String::new()),
        Py::Dict(_) => match entry.body.get("parts") {
            None => return Ok(String::new()),
            Some(v) if !v.truthy() => return Ok(String::new()),
            Some(Py::List(parts)) => parts.clone(),
            // Iterated, a string or an object gives no part that is an object.
            Some(Py::Str(_) | Py::Dict(_)) => return Ok(String::new()),
            Some(_) => return fwd("a Turn's parts Python iterates its own way"),
        },
        _ => return fwd("a Turn body that isn't an object"),
    };
    let mut texts = Vec::new();
    for part in &parts {
        if !part.is_dict() {
            continue;
        }
        match part.get("text") {
            None => texts.push(String::new()),
            Some(v) if !v.truthy() => texts.push(String::new()),
            Some(Py::Str(s)) => texts.push(s.clone()),
            Some(_) => return fwd("a Turn part's text `str()` would spell"),
        }
    }
    Ok(texts.join(" "))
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
        tx: &mut rec.tx,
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
        if under.iter().any(|act| act.is(HISTORICAL_RESTART_ASKED))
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

/// What a claim written here says of itself, which its reconciliation answers with.
struct Written {
    claim: String,
    /// `met`, `partly` or `not-met`.
    result: &'static str,
    /// A partial claim's `continuation`, and whether nothing can continue it.
    continuation: Py,
    stopped: bool,
}

/// `completion.reconcile` of the claim just written. Short of met: what it says, a partial claim
/// nothing will continue said to be stopped. Met: recorded met, met by another path already, or
/// pending for what `completion._rules` holds it on.
#[allow(clippy::too_many_arguments, reason = "the claim's own columns")]
fn reconcile(
    rec: &mut Rec<'_, '_>,
    world: &mut World<'_>,
    exp: &Act,
    written: Written,
    actor: &str,
    conversation: &str,
    turn: &str,
    run: (&Option<String>, &Option<String>),
    outcome: &str,
) -> R<(Py, Option<String>)> {
    let Written {
        claim,
        result,
        continuation,
        stopped,
    } = written;
    let strs = |items: &[String]| Py::List(items.iter().map(Py::str).collect());
    if result != "met" {
        let notes = if stopped {
            vec![NO_CONTINUATION.to_owned()]
        } else {
            Vec::new()
        };
        let mut out = reconciled(result, &[], &notes, Py::None, false);
        if result == "partly" {
            out.set("no_continuation", Py::Bool(stopped));
            out.set("continuation", continuation);
        }
        return Ok((out, None));
    }
    let own = own_acts(rec, &exp.id)?;
    for a in &own {
        if a.is(MET) && a.detail_get("reconciled_from")?.and_then(Py::as_str) == Some(&claim) {
            let met = reconciled("met", &[], &[], Py::str(&a.id), true);
            return Ok((met, Some(a.id.clone())));
        }
    }
    if own.iter().any(|a| a.is(MET)) {
        return Ok((reconciled("met", &[], &[], Py::None, true), None));
    }
    let Some(claimed) = rec.act(Some(&claim))? else {
        return fwd("a claim the record does not hold");
    };
    let (reasons, notes) = claim_reasons(
        rec,
        exp,
        Some(actor),
        run.0.as_deref(),
        Some(claimed.seq),
        world.now,
    )?;
    if reasons.is_empty() {
        let mut detail = pyjson::dict([
            ("claimed_by", Py::opt_str(run.0.as_deref())),
            ("reconciled_from", Py::str(&claim)),
            ("reconciled_by", Py::str("mentis")),
            ("via", Py::str("record_outcome")),
            ("result_kind", Py::str("done")),
        ]);
        if !notes.is_empty() {
            detail.set("notes", strs(&notes));
        }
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
            detail,
        )?;
        let out = reconciled("met", &[], &notes, Py::str(&met), false);
        return Ok((out, Some(met)));
    }
    let mut detail = pyjson::dict([("claim", Py::str(&claim)), ("reasons", strs(&reasons))]);
    if !notes.is_empty() {
        detail.set("notes", strs(&notes));
    }
    let held = act(
        rec,
        world,
        "mentis",
        PENDING,
        Some(conversation),
        Some(turn),
        None,
        Py::str(format!("claimed met; pending: {}", reasons[0])),
        Some(&exp.id),
        vec![Py::str(&exp.id), Py::str(&claim)],
        detail,
    )?;
    let out = reconciled("pending", &reasons, &notes, Py::str(held), false);
    Ok((out, None))
}

fn reconciled(recorded: &str, reasons: &[String], notes: &[String], act: Py, already: bool) -> Py {
    let strs = |items: &[String]| Py::List(items.iter().map(Py::str).collect());
    let mut out = pyjson::dict([
        ("recorded", Py::str(recorded)),
        ("reasons", strs(reasons)),
        ("notes", strs(notes)),
        ("act", act),
    ]);
    if already {
        out.set("already", Py::Bool(true));
    }
    out
}

/// `reconsider_after(brain, expectation)`: the offer to the owner of what was found under a trunk
/// this outcome finished (`reconsider::offer`, the run end's), answered as the
/// `reconsideration-offered` act itself; `None` while the trunk is open or nothing is left.
fn reconsideration(rec: &mut Rec<'_, '_>, world: &mut World<'_>, expectation: &str) -> R<Py> {
    let now = world.now;
    let Some(offer) = crate::reconsider::offer(rec, expectation, now, &mut *world.new_id)? else {
        return Ok(Py::None);
    };
    rec.forget();
    match rec.act(Some(offer.act()))? {
        Some(act) => Ok(crate::resumption::act_dict(&act)),
        None => fwd("an offer the record does not hold"),
    }
}

// -- the op ----------------------------------------------------------------------------------------

/// The route's answer to the `InvalidDecision` a strict claim raises.
fn invalid_decision(invalid: &crate::decisions::Invalid) -> Answer {
    Answer {
        status: 400,
        body: pyjson::dict([
            ("error", Py::str(&invalid.why)),
            ("kind", Py::str("InvalidDecision")),
        ]),
    }
}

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
    // `completion.normalize` of the claim's approval, refused strictly: nothing is recorded.
    let approval = match args.get("approval").filter(|_| may_claim) {
        None => None,
        Some(raw) => match crate::decisions::normalize_approval(raw)? {
            Ok(approval) => Some(approval),
            Err(invalid) => return Ok(invalid_decision(&invalid)),
        },
    };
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
        // `decision_approval.bind`, first in the claim's write: the outcome's post is the result
        // it is asked on.
        let mut bound = None;
        if let Some(approval) = &approval {
            let asking = crate::decisions::Asking {
                request: &expectation,
                actor: &actor,
                execution: grant.execution.as_deref(),
                runtime: grant.runtime.as_deref(),
                reply_turn: Some(&turn),
            };
            rec.forget();
            let (now, new_id) = (world.now, &mut *world.new_id);
            match crate::decisions::bind_approval(rec, approval, &asking, now, new_id)? {
                Ok(got) => bound = Some(got),
                Err(invalid) => {
                    rec.refused = true;
                    return Ok(invalid_decision(&invalid));
                }
            }
        }
        rec.forget();
        let summary = one_line(&outcome, 1000);
        let mut evidence: Vec<Py> = Vec::new();
        for r in &refs {
            if !strip(r).is_empty() && evidence.len() < 50 {
                evidence.push(Py::str(one_line(r, 300)));
            }
        }
        let mut detail = pyjson::dict([("result", Py::str(claimed))]);
        let mut continuation = Py::None;
        let mut stopped = false;
        if claimed == "partly" {
            continuation = crate::resumption::continuation(
                rec,
                &recorded,
                owner_wait.as_deref(),
                world.now,
            )?;
            stopped = !continuation.get("recorded").is_some_and(Py::truthy);
            detail.set("continuation", continuation.clone());
            detail.set("no_continuation", Py::Bool(stopped));
        }
        if let Some(wait) = &owner_wait {
            detail.set("owner_wait", Py::str(wait));
        }
        if let Some(bound) = &bound {
            bound.keep(&mut detail);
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
            format!("claimed {claimed}")
        } else {
            summary.clone()
        };
        let written = act(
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
        )?;
        Some(Written {
            claim: written,
            result: claimed,
            continuation,
            stopped,
        })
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
    let claim_act = claim.as_ref().map(|c| c.claim.clone());
    let (reconciled, met) = match claim {
        Some(written) => reconcile(
            rec,
            world,
            &recorded,
            written,
            &actor,
            &conversation,
            &turn,
            run,
            &outcome,
        )?,
        None => (Py::None, None),
    };
    let fulfilled = Py::opt_str(met.as_deref());
    let mut note = NOTE.to_owned();
    if let Some(Py::List(notes)) = reconciled.get("notes")
        && !notes.is_empty()
    {
        let notes: Vec<&str> = notes.iter().filter_map(Py::as_str).collect();
        note.push_str(". ");
        note.push_str(&notes.join("; "));
    }
    let mut reconsidered = Py::None;
    if result == "done" {
        rec.forget();
        reconsidered = reconsideration(rec, world, &expectation)?;
    }
    let mut body = pyjson::dict([
        ("ok", Py::Bool(true)),
        ("conversation", Py::str(&conversation)),
        ("turn", Py::str(&turn)),
        ("expectation", Py::str(&expectation)),
        ("outcome_act", Py::str(&outcome_act)),
        ("result", Py::str(&result)),
        ("fulfilled_by", fulfilled),
        ("claim", Py::opt_str(claim_act.as_deref())),
        ("reconciled", reconciled),
    ]);
    if !may_claim {
        body.set("claim_why_not", Py::str(CLAIM_WHY_NOT));
    }
    body.set("remaining", Py::List(kept));
    body.set("reconsideration", reconsidered);
    body.set("note", Py::str(note));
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
