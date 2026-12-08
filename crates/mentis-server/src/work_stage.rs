//! Where a piece of work STANDS (`operational/stage.py`): building, awaiting review, needing the
//! owner's decision, ready to deploy, deployed, blocked -- or ended with nothing produced. Derived,
//! never stored, from what the record holds about the trunk and everything under it.
//!
//! **Git.** Work that recorded commits in a repository (`worktree-committed` under a
//! `worktree-provisioned`) reads branch tips and containment from git: here from the repository's
//! own files ([`crate::git_read`]), with git's answers and git's words for what it cannot say.
//! Only a stage that needs the commit this server runs where that isn't known here
//! ([`StageGit::deployed`]) forwards (`Stop::Forward`).
//!
//! `is_review` and `verdict_of` are Python's `re` patterns matched by hand, `re`'s Unicode `\w`,
//! `\s` and case folding for ASCII letters (the patterns are ASCII); `tests/work_stage_text.rs`
//! holds them to Python on generated text.

use mentis_record::pyjson::{self, Py};
use mentis_record::pyunicode::{is_word, isspace};

use crate::artifacts::{Act, R, fwd};
use crate::git_read::{Answer, Git};

/// `stage.deployed_commit()`: the commit the server runs, and why not when it can't say.
pub type Deployed = (Option<String>, Option<String>);

/// One read's questions of git (`stage.Git`, kept on the read's context as `ctx.stage_git`):
/// tips resolved once a read, the commit the server runs, and whether an item asked git
/// (`ctx.git_used`, which makes the kept model project it again every `GIT_S`).
#[derive(Default)]
pub struct StageGit {
    pub(crate) git: Git,
    /// `None`: what this server runs isn't known here; a stage that needs it forwards.
    pub(crate) deployed: Option<Deployed>,
    pub(crate) used: bool,
}

impl StageGit {
    pub fn new(deployed: Option<Deployed>) -> StageGit {
        StageGit { git: Git::default(), deployed, used: false }
    }
}

/// `sha[:10]`.
fn short(s: &str) -> String {
    s.chars().take(10).collect()
}

/// A recorded commit's `detail.commit`, as text (it is truthy: only such are produced work).
fn commit_of(a: &Act) -> R<String> {
    match a.detail_get("commit")? {
        Some(Py::Str(s)) => Ok(s.clone()),
        _ => fwd("a recorded commit that isn't text"),
    }
}

/// Git's answer, or git's words for what it can't say.
fn asked<T>(got: Answer<T>) -> Result<T, String> {
    match got {
        Answer::Is(v) => Ok(v),
        Answer::Why(w) => Err(w),
    }
}

pub(crate) const WORDS_BUILDING: &str = "Building";
const COMMITTED: &str = "worktree-committed";
const PROVISIONED: &str = "worktree-provisioned";
const REATTACHED: &str = "worktree-reattached";
const REMOVED: &str = "worktree-removed";
const PARKED: &str = "worktree-parked";
const REVIEW_VERDICT: &str = "review-verdict";
const WORK_PARKED: &str = "work-parked";
const STARTED: &str = "execution-started";
const RETURNED: &str = "result-returned";
const FAILED: &str = "delivery-failed";
const RECOVERED: &str = "result-recovered";
/// `stage.RESUME_GRACE_S`.
pub(crate) const RESUME_GRACE_S: f64 = 120.0;

const RUNNING: [&str; 2] = ["running", "continuing"];
const STALLED: [&str; 6] = [
    "stopped-no-continuation",
    "handoff-failed",
    "waiting-detached",
    "not-resumed",
    "resumable-not-resumed",
    "consent-stopped",
];
const NOT_STARTED: [&str; 3] = ["owed", "unassigned", "resumed-no-run"];
const ENDED: [&str; 6] = [
    "returned",
    "recovered",
    "replied",
    "claim-pending",
    "claimed-partly",
    "claimed-not-met",
];
/// `stage._LIVE_RUN`: `working::run_state`'s "running" and Mark III's three words.
const LIVE_RUN: [&str; 4] = ["running", "tool-running", "model-outstanding", "helper-outstanding"];

/// `_clip(text, n)`: words squeezed, cut to `n` code points with `…`.
pub(crate) fn clip(text: &str, n: usize) -> String {
    let text = mentis_ops::current_work::text::squeeze(text);
    if text.chars().count() <= n {
        return text;
    }
    let head: String = text.chars().take(n - 1).collect();
    format!("{}\u{2026}", head.trim_end_matches(isspace))
}

/// `_evidence(**kw)`.
fn evidence(extra: Vec<(&str, Py)>) -> Py {
    let mut out = pyjson::dict([
        ("head", Py::None),
        ("merged", Py::None),
        ("deployed_commit", Py::None),
        ("review", Py::None),
        ("blocked", Py::None),
        ("worktree", Py::None),
    ]);
    for (k, v) in extra {
        out.set(k, v);
    }
    out
}

/// `_result(stage, words, source, evidence)`.
fn result(stage: &str, words: String, source: &str, evidence: Py) -> Py {
    pyjson::dict([
        ("stage", Py::str(stage)),
        ("stage_words", Py::Str(words)),
        ("stage_source", Py::str(source)),
        ("stage_evidence", evidence),
    ])
}

/// `stage.unknown(why)`.
pub(crate) fn unknown(why: Option<&str>) -> Py {
    let said = why.filter(|w| !w.is_empty()).unwrap_or("the record cannot say");
    result(
        "unknown",
        format!("Unknown \u{2014} {}", clip(said, 80)),
        "unknown",
        evidence(vec![("why", Py::opt_str(why))]),
    )
}

fn blocked_ev(why: &str, act: Option<&str>) -> Py {
    pyjson::dict([("why", Py::str(why)), ("act", Py::opt_str(act))])
}

/// `_ended_words(state)`.
fn ended_words(state: &Py) -> String {
    let v = state.get("value").and_then(Py::as_str).unwrap_or("");
    if matches!(v, "claim-pending" | "claimed-partly" | "claimed-not-met") {
        let label = state
            .get("label")
            .and_then(Py::as_str)
            .filter(|l| !l.is_empty())
            .unwrap_or(v);
        return format!("Ended \u{b7} {label}");
    }
    if v == "returned" && state.get("exit_outcome_unapplied").is_some_and(Py::truthy) {
        return "Ended \u{b7} exit outcome not applied".into();
    }
    let unc = state.get("outcome_unclaimed");
    if v == "returned"
        && let Some(unc) = unc.filter(|u| u.truthy())
        && (!unc.is_dict() || unc.get("kind").and_then(Py::as_str) != Some("quoted-only"))
    {
        return "Ended \u{b7} no outcome claimed \u{b7} outcome block not valid".into();
    }
    match v {
        "returned" => "Ended \u{b7} no outcome claimed".into(),
        "recovered" => "Ended \u{b7} recovered, no outcome claimed".into(),
        "replied" => "Ended \u{b7} replied, no outcome claimed".into(),
        _ => "Ended".into(),
    }
}

/// `_not_started(v, everything)`: nothing has run for it; a resumption with nothing run since is
/// Building for `RESUME_GRACE_S`, then Blocked.
fn not_started(v: &str, everything: &[Act], now: f64) -> Py {
    if v == "resumed-no-run" {
        let newest = everything
            .iter()
            .filter(|a| a.is("work-resumed"))
            .map(|a| if a.at.is_nan() { 0.0 } else { a.at })
            .fold(None::<f64>, |m, at| Some(m.map_or(at, |m| m.max(at))));
        if newest.is_some_and(|newest| now - newest < RESUME_GRACE_S) {
            return result(
                "building",
                "Building \u{b7} resuming".into(),
                "computed",
                evidence(vec![]),
            );
        }
        let why = "it was resumed and nothing has run since";
        return result(
            "blocked",
            format!("Blocked: {why}"),
            "computed",
            evidence(vec![("blocked", blocked_ev(why, None))]),
        );
    }
    result(
        "not_started",
        format!(
            "Not started{}",
            if v == "unassigned" { " \u{b7} unassigned" } else { "" }
        ),
        "computed",
        evidence(vec![]),
    )
}

fn key(a: &Act) -> (i64, f64) {
    (a.seq, a.at)
}

fn newest<'a>(acts: impl Iterator<Item = &'a Act>) -> Option<&'a Act> {
    acts.fold(None::<&Act>, |best, a| match best {
        Some(b) if key(b) >= key(a) => Some(b),
        _ => Some(a),
    })
}

/// `_parked_by_owner(everything, trunk, key)`.
fn parked_by_owner<'a>(everything: &'a [Act], trunk: &str) -> Option<&'a Act> {
    newest(
        everything
            .iter()
            .filter(|a| a.is(WORK_PARKED) && a.caused_by.as_deref() == Some(trunk)),
    )
}

/// `worktree_of(everything, trunk, key)`.
fn worktree_of(everything: &[Act], trunk: &str) -> Py {
    let last = newest(everything.iter().filter(|a| {
        a.caused_by.as_deref() == Some(trunk)
            && [PROVISIONED, REATTACHED, REMOVED, PARKED].contains(&a.act.as_str())
    }));
    match last.map(|a| a.act.as_str()) {
        None => Py::None,
        Some(PARKED) => Py::str("parked"),
        Some(REMOVED) => Py::str("removed"),
        Some(_) => Py::str("attached"),
    }
}

/// What `stage_of` reads beside the record.
pub(crate) struct StageInputs<'a> {
    pub(crate) state: &'a Py,
    pub(crate) everything: &'a [Act],
    /// The trunk's delegated children (`_work_tree`).
    pub(crate) children: &'a [Act],
    /// (expectation, state, `_open`, `_run`) of every execution.
    pub(crate) execs: &'a [(String, &'static str, bool, Option<String>)],
    pub(crate) owed_n: usize,
    pub(crate) met: bool,
    pub(crate) seen: Option<&'a str>,
    pub(crate) awaits: Option<&'a str>,
    pub(crate) now: f64,
}

/// What the stage asks of the record beside the acts it is given.
pub(crate) enum StageRead<'a> {
    /// A Turn's own words (`ctx.text`).
    Text(Option<&'a str>),
    /// A Persona's name (`_persona_name`).
    Persona(&'a str),
}

/// `stage.stage_of(ctx, act, ...)`, with where the trunk's worktree stands in the evidence.
pub(crate) fn stage_of(
    trunk: &Act,
    i: &StageInputs<'_>,
    reads: &mut dyn FnMut(StageRead<'_>) -> R<Option<String>>,
    sg: &mut StageGit,
) -> R<Py> {
    let mut out = stage(trunk, i, reads, sg)?;
    if let Some(Py::Dict(fields)) = out.get("stage_evidence").cloned().map(Some).unwrap_or(None) {
        let mut ev = Py::Dict(fields);
        ev.set("worktree", worktree_of(i.everything, &trunk.id));
        out.set("stage_evidence", ev);
    }
    Ok(out)
}

fn stage(
    trunk: &Act,
    i: &StageInputs<'_>,
    reads: &mut dyn FnMut(StageRead<'_>) -> R<Option<String>>,
    sg: &mut StageGit,
) -> R<Py> {
    let state = i.state;
    let v = state.get("value").and_then(Py::as_str).unwrap_or("");
    if state.get("source").and_then(Py::as_str) == Some("unknown")
        || i.seen == Some("unknown")
        || i.awaits == Some("unknown")
    {
        let why = state.get("why").and_then(Py::as_str);
        return Ok(unknown(Some(
            why.filter(|w| !w.is_empty())
                .unwrap_or("the work's state is unknown"),
        )));
    }
    if i.children.is_empty()
        && !i
            .everything
            .iter()
            .any(|a| a.is(COMMITTED) || a.is(REVIEW_VERDICT))
    {
        return plain(state, v, i, &trunk.id);
    }
    // -- the tree: delegations, children, runs ------------------------------
    let mut deleg: std::collections::HashMap<String, &Act> = std::collections::HashMap::new();
    for a in i.everything.iter().filter(|a| a.is("work-delegated")) {
        if let Some(Py::Str(child)) = a.about_first()? {
            deleg.insert(child.clone(), a);
        }
    }
    let child_ids: Vec<&str> = i.children.iter().map(|c| c.id.as_str()).collect();
    let mut start_owner: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for a in i.everything.iter().filter(|a| a.is(STARTED)) {
        if let Some(cause) = a.caused_by.as_deref().filter(|c| !c.is_empty()) {
            start_owner.insert(a.id.as_str(), cause);
        }
    }
    let mut ends_of: std::collections::HashMap<String, Vec<&Act>> =
        std::collections::HashMap::new();
    for a in i
        .everything
        .iter()
        .filter(|a| a.is(RETURNED) || a.is(FAILED) || a.is(RECOVERED))
    {
        let cause = a.caused_by.as_deref().unwrap_or("");
        let owner = start_owner.get(cause).copied().unwrap_or(cause);
        ends_of.entry(owner.to_owned()).or_default().push(a);
    }
    let mut review_ids: Vec<&str> = Vec::new();
    for c in i.children {
        let persona = match deleg.get(&c.id) {
            Some(d) => match d.detail_get("persona")? {
                Some(Py::Str(p)) if !p.is_empty() => reads(StageRead::Persona(p))?,
                _ => None,
            },
            None => None,
        };
        let brief = reads(StageRead::Text(c.turn.as_deref()))?;
        if is_review(brief.as_deref(), c.because.as_deref(), persona.as_deref()) {
            review_ids.push(c.id.as_str());
        }
    }
    let moving = |exp: &str| {
        i.execs.iter().any(|(e, state, open, run)| {
            e == exp
                && (*state == "running"
                    || (*open && run.as_deref().is_some_and(|r| LIVE_RUN.contains(&r))))
        })
    };
    let pending = |exp: &str| {
        i.execs
            .iter()
            .any(|(e, state, _, _)| e == exp && *state == "not_started")
    };
    let trunk_moving = RUNNING.contains(&v)
        || (v == "started-no-end" && i.seen == Some("live"))
        || (v == "waiting-on-work" && i.awaits == Some("moving"));
    let impl_moving = trunk_moving
        || child_ids
            .iter()
            .filter(|c| !review_ids.contains(c))
            .any(|c| moving(c) || pending(c));
    let review_moving = review_ids.iter().any(|c| moving(c) || pending(c));
    let newest_start = newest(i.everything.iter().filter(|a| a.is(STARTED)));
    // -- produced work ------------------------------------------------------
    let mut commits: Vec<&Act> = Vec::new();
    for a in i.everything.iter().filter(|a| a.is(COMMITTED)) {
        if a.caused_by.as_deref().is_some_and(|c| review_ids.contains(&c)) {
            continue;
        }
        if a.detail_get("commit")?.is_some_and(Py::truthy) {
            commits.push(a);
        }
    }
    commits.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal));
    // the newest produced commit by the record; section 5 narrows it to the newest one the
    // trunk's branch does not already hold
    let head: Py = match commits.last() {
        Some(a) => a.detail_get("commit")?.cloned().unwrap_or(Py::None),
        None => Py::None,
    };
    // each worktree's detail by what it was provisioned under, in the order a dict keeps them
    let mut provisioned = Provisioned::default();
    let mut prov: Vec<&Act> = i.everything.iter().filter(|a| a.is(PROVISIONED)).collect();
    prov.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal));
    for a in prov {
        let detail = match &a.detail {
            Py::Dict(_) => a.detail.clone(),
            d if !d.truthy() => Py::Dict(Vec::new()),
            _ => return fwd("an act whose `detail` isn't an object"),
        };
        provisioned.insert(a.caused_by.clone(), detail);
    }
    let reviews = reviews_of(i, &review_ids, &ends_of, &provisioned, &commits, reads)?;
    let review_ev = |rv: Option<&Review>| -> Py {
        match rv {
            None => Py::None,
            Some(rv) => pyjson::dict([
                ("expectation", rv.expectation.clone()),
                ("verdict", Py::opt_str(rv.verdict.as_deref())),
                ("source", Py::opt_str(rv.source.as_deref())),
                ("commit", rv.reviewed.clone()),
            ]),
        }
    };
    let blocked = |why: String, act: Option<String>, rv: Option<&Review>, source: &str| -> Py {
        result(
            "blocked",
            format!("Blocked: {}", clip(&why, 90)),
            source,
            evidence(vec![
                ("head", head.clone()),
                ("review", review_ev(rv)),
                ("blocked", blocked_ev(&why, act.as_deref())),
            ]),
        )
    };
    // -- 1. blocked ----------------------------------------------------------
    if let Some(parked) = parked_by_owner(i.everything, &trunk.id)
        && !impl_moving
        && !review_moving
        && !newest_start.is_some_and(|s| key(s) > key(parked))
    {
        return Ok(result(
            "parked",
            "Parked \u{b7} by your decision, where it stopped".into(),
            "computed",
            evidence(vec![
                ("head", head.clone()),
                ("blocked", blocked_ev("the owner chose to park it", Some(&parked.id))),
            ]),
        ));
    }
    if v == "failed" && i.owed_n > 0 {
        return Ok(awaiting_owner(i.owed_n, " \u{b7} its last run failed", head.clone()));
    }
    if v == "failed" {
        let f = newest(
            ends_of
                .get(&trunk.id)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .copied()
                .filter(|a| a.is(FAILED)),
        );
        let mut why = "the last run failed".to_owned();
        if let Some(because) = f.and_then(|f| f.because.as_deref()).filter(|b| !b.is_empty()) {
            why.push_str(&format!(" \u{2014} {}", clip(because, 70)));
        }
        return Ok(blocked(why, f.map(|f| f.id.clone()), None, "computed"));
    }
    if let Some(newest_child) = newest(i.children.iter())
        && !impl_moving
        && !review_moving
    {
        let ends = ends_of
            .get(&newest_child.id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        if let Some(last) = newest(ends.iter().copied())
            && last.is(FAILED)
            && !newest_start.is_some_and(|s| key(s) > key(last))
        {
            let kind = if review_ids.contains(&newest_child.id.as_str()) {
                "the review"
            } else {
                "the delegated work"
            };
            let mut why = format!("{kind} could not run");
            if let Some(because) = last.because.as_deref().filter(|b| !b.is_empty()) {
                why.push_str(&format!(" \u{2014} {}", clip(because, 70)));
            }
            let rv = reviews
                .iter()
                .find(|r| r.expectation.as_str() == Some(newest_child.id.as_str()));
            return Ok(blocked(why, Some(last.id.clone()), rv, "computed"));
        }
    }
    if STALLED.contains(&v) {
        let label = state
            .get("label")
            .and_then(Py::as_str)
            .filter(|l| !l.is_empty())
            .unwrap_or("it will not resume by itself");
        return Ok(blocked(label.to_owned(), None, None, "computed"));
    }
    if v == "waiting-on-work" && matches!(i.awaits, Some("ended" | "stalled")) {
        return Ok(blocked(
            "waiting on other work that is not moving".into(),
            None,
            None,
            "computed",
        ));
    }
    let latest = reviews.iter().rev().find(|r| r.verdict.is_some());
    if let Some(latest) = latest
        && !impl_moving
        && !review_moving
        && !commits.iter().any(|a| key(a) > latest.key)
    {
        let act = latest.act.clone().or_else(|| latest.ended.clone());
        let source = latest.source.clone().unwrap_or_default();
        if latest.verdict.as_deref() == Some("incomplete") {
            let mut why = "the review could not finish".to_owned();
            if !latest.lacks.is_empty() {
                why.push_str(&format!(" \u{2014} lacks {}", latest.lacks.join(", ")));
            }
            return Ok(blocked(why, act, Some(latest), &source));
        }
        if latest.verdict.as_deref() == Some("block") {
            return Ok(blocked(
                "the review found problems to fix".into(),
                act,
                Some(latest),
                &source,
            ));
        }
    }
    // -- 2. the owner's decision --------------------------------------------
    // Owner feedback 2026-12-07: an open decision does not stop work that is still moving; it is
    // said as building with the decision open, not as waiting on the owner.
    if i.owed_n > 0 && impl_moving {
        return Ok(building_with_owed(i.owed_n, head.clone()));
    }
    if i.owed_n > 0 {
        return Ok(awaiting_owner(i.owed_n, "", head.clone()));
    }
    // -- 3. building ---------------------------------------------------------
    if impl_moving || v == "waiting-on-decision" {
        return Ok(building(v, head.clone()));
    }
    if commits.is_empty() && NOT_STARTED.contains(&v) {
        return Ok(not_started(v, i.everything, i.now));
    }
    if !commits.is_empty() {
        return produced(ProducedIn {
            trunk: &trunk.id,
            commits: &commits,
            provisioned: &provisioned,
            reviews: &reviews,
            review_moving,
        }, sg);
    }
    // -- 4. nothing produced ------------------------------------------------
    if review_moving {
        return Ok(result(
            "awaiting_review",
            "Awaiting review \u{b7} in review".into(),
            "computed",
            evidence(vec![]),
        ));
    }
    if i.met {
        return Ok(result(
            "ended",
            "Objective met".into(),
            "computed",
            evidence(vec![]),
        ));
    }
    if ENDED.contains(&v) || matches!(v, "waiting-on-child" | "claimed-met" | "verified") {
        return Ok(result("ended", ended_words(state), "computed", evidence(vec![])));
    }
    Ok(unknown(Some(&format!(
        "no stage rule covers its state {}",
        mentis_ops::python::repr(v).unwrap_or_else(|| format!("'{v}'"))
    ))))
}

/// What section 5 reads.
struct ProducedIn<'a> {
    trunk: &'a str,
    /// The produced commits, in record order.
    commits: &'a [&'a Act],
    provisioned: &'a Provisioned,
    reviews: &'a [Review],
    review_moving: bool,
}

fn review_json(rv: Option<&Review>) -> Py {
    match rv {
        None => Py::None,
        Some(rv) => pyjson::dict([
            ("expectation", rv.expectation.clone()),
            ("verdict", Py::opt_str(rv.verdict.as_deref())),
            ("source", Py::opt_str(rv.source.as_deref())),
            ("commit", rv.reviewed.clone()),
        ]),
    }
}

fn texts(list: &[String]) -> Py {
    Py::List(list.iter().map(Py::str).collect())
}

fn said(r: Option<&str>) -> bool {
    r.is_some_and(|v| !v.is_empty())
}

/// `-- 5. produced work`: what is not yet in the trunk's branch must all be merged, deployed and
/// covered by a PASS; the head is the newest of it. Git read from the repository's files.
fn produced(p: ProducedIn<'_>, sg: &mut StageGit) -> R<Py> {
    let ProducedIn {
        trunk,
        commits,
        provisioned,
        reviews,
        review_moving,
    } = p;
    fn say(why: String) -> R<Py> {
        Ok(unknown(Some(&why)))
    }
    let newest_commit = *commits.last().expect("produced work has a commit");
    // `provisioned.get(trunk) or provisioned.get(head's cause) or next(iter(values), None)`
    let info = [
        provisioned.get(Some(trunk)),
        provisioned.get(newest_commit.caused_by.as_deref()),
    ]
    .into_iter()
    .flatten()
    .find(|d| d.truthy())
    .or(provisioned.values().next());
    let repo = match field(info, "repo") {
        Some(Py::Str(r)) if !r.is_empty() => r.clone(),
        Some(r) if r.truthy() => return fwd("a repository that isn't text"),
        _ => {
            return say(
                "commits are recorded, and no worktree under it says which repository holds them"
                    .into(),
            );
        }
    };
    sg.used = true;
    // each branch's commits in record order, and its newest, by what they were committed under
    let mut branch_of: Vec<(Option<&str>, Vec<String>)> = Vec::new();
    let mut newest_of: Vec<(Option<&str>, &Act)> = Vec::new();
    for c in commits {
        let under = c.caused_by.as_deref();
        let sha = commit_of(c)?;
        match branch_of.iter_mut().find(|(k, _)| *k == under) {
            Some(row) => row.1.push(sha),
            None => branch_of.push((under, vec![sha])),
        }
        match newest_of.iter_mut().find(|(k, _)| *k == under) {
            Some(row) => row.1 = *c,
            None => newest_of.push((under, *c)),
        }
    }
    let mut every_tip: Vec<&Act> = newest_of.iter().map(|(_, a)| *a).collect();
    every_tip.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal));
    let mut open_tips = every_tip.clone();
    if let Some(trunk_tip) = newest_of
        .iter()
        .find(|(k, _)| *k == Some(trunk))
        .map(|(_, a)| *a)
    {
        let t = commit_of(trunk_tip)?;
        let mut kept = Vec::new();
        for c in open_tips {
            if std::ptr::eq(c, trunk_tip) {
                kept.push(c);
                continue;
            }
            let sha = commit_of(c)?;
            match asked(sg.git.contains(&repo, &t, &sha)) {
                Ok(true) => {}
                Ok(false) => kept.push(c),
                Err(why) => {
                    return say(format!(
                        "git could not say whether {} is in {}: {why}",
                        short(&sha),
                        short(&t)
                    ));
                }
            }
        }
        open_tips = kept;
    }
    if open_tips.len() > 1 {
        let shas: Vec<String> = open_tips.iter().map(|c| commit_of(c)).collect::<R<_>>()?;
        let mut kept = Vec::new();
        for (c, sha) in open_tips.iter().zip(&shas) {
            let mut held = false;
            for o in &shas {
                if o == sha {
                    continue;
                }
                match asked(sg.git.contains(&repo, o, sha)) {
                    Ok(true) => {
                        held = true;
                        break;
                    }
                    Ok(false) => {}
                    Err(why) => {
                        return say(format!(
                            "git could not say whether {} is in {}: {why}",
                            short(sha),
                            short(o)
                        ));
                    }
                }
            }
            if !held {
                kept.push(*c);
            }
        }
        if !kept.is_empty() {
            open_tips = kept;
        }
    }
    // the integration target: the first worktree's that isn't a `mentis/` branch, else main
    let mut target = None;
    for d in std::iter::once(provisioned.get(Some(trunk)))
        .chain(provisioned.values().map(Some))
        .flatten()
        .filter(|d| d.truthy())
    {
        match d.get("integration_target") {
            Some(Py::Str(t)) if !t.is_empty() && !t.starts_with("mentis/") => {
                target = Some(t.clone());
                break;
            }
            Some(t) if t.truthy() && !matches!(t, Py::Str(_)) => {
                return fwd("an integration target that isn't text");
            }
            _ => {}
        }
    }
    let target = target.unwrap_or_else(|| "main".to_owned());
    let tip = match asked(sg.git.tip(&repo, &target)) {
        Ok(tip) => tip,
        Err(why) => return say(format!("git could not say where {target} is: {why}")),
    };
    let mut in_target: std::collections::HashMap<String, bool> = std::collections::HashMap::new();
    for c in &every_tip {
        let t = commit_of(c)?;
        match asked(sg.git.contains(&repo, &tip, &t)) {
            Ok(b) => {
                in_target.insert(t, b);
            }
            Err(why) => {
                return say(format!(
                    "git could not say whether {} is in {target}: {why}",
                    short(&t)
                ));
            }
        }
    }
    let held_in = |c: &&Act| -> R<bool> {
        Ok(in_target.get(&commit_of(c)?).copied().unwrap_or(false))
    };
    // SUPERSEDED: an open tip committed before the newest tip of this tree already in the
    // target -- a competing branch that lost. Listed, never waited on.
    let mut newest_in: Option<&Act> = None;
    for c in &every_tip {
        if held_in(c)? && newest_in.is_none_or(|n| key(c) > key(n)) {
            newest_in = Some(*c);
        }
    }
    let mut superseded: Vec<&Act> = Vec::new();
    let mut live: Vec<&Act> = Vec::new();
    for c in &open_tips {
        let lost = match newest_in {
            Some(n) => !held_in(c)? && key(c) < key(n),
            None => false,
        };
        if lost {
            superseded.push(*c);
        } else {
            live.push(*c);
        }
    }
    let Some(head_act) = live
        .iter()
        .copied()
        .reduce(|a, b| if key(b) > key(a) { b } else { a })
    else {
        return fwd("every open tip superseded (Python's max() of nothing)");
    };
    let head = commit_of(head_act)?;
    let mut tips: Vec<String> = Vec::new();
    for c in &live {
        let t = commit_of(c)?;
        if !tips.contains(&t) {
            tips.push(t);
        }
    }
    let unmerged: Vec<String> = tips
        .iter()
        .filter(|t| !in_target.get(*t).copied().unwrap_or(false))
        .cloned()
        .collect();
    let merged = unmerged.is_empty();
    let Some((dep, why_dep)) = sg.deployed.clone() else {
        return fwd("the commit this server runs isn't known here");
    };
    let dep_said = said(dep.as_deref());
    let mut undeployed: Vec<String> = Vec::new();
    let mut deployed = None;
    if let Some(d) = dep.as_deref().filter(|d| !d.is_empty()) {
        for t in &tips {
            let got = match asked(sg.git.contains(&repo, d, t)) {
                Ok(b) => b,
                Err(why) => {
                    let low = why.to_lowercase();
                    if !why.is_empty() && !low.contains("bad") && !low.contains("unknown revision")
                    {
                        return say(format!(
                            "git could not say whether {} is deployed: {why}",
                            short(t)
                        ));
                    }
                    false
                }
            };
            if !got {
                undeployed.push(t.clone());
            }
        }
        deployed = Some(undeployed.is_empty());
    }
    // a PASS covers a commit: the same one, one later on its branch, else by git
    let git = &mut sg.git;
    let mut covers = |rv: &&Review, c: &str| -> R<bool> {
        let r = match &rv.reviewed {
            r if !r.truthy() => return Ok(false),
            Py::Str(r) => r.clone(),
            _ => return fwd("a reviewed commit that isn't text"),
        };
        if r == c {
            return Ok(true);
        }
        for (_, line) in &branch_of {
            let ri = line.iter().position(|x| *x == r);
            let ci = line.iter().position(|x| x == c);
            if let (Some(ri), Some(ci)) = (ri, ci) {
                return Ok(ri >= ci);
            }
        }
        Ok(asked(git.contains(&repo, &r, c)).unwrap_or(false))
    };
    let passes: Vec<&Review> = reviews
        .iter()
        .filter(|r| r.verdict.as_deref() == Some("pass"))
        .collect();
    let mut covering: Option<&Review> = None;
    for r in passes.iter().rev() {
        if covers(r, head.as_str())? {
            covering = Some(*r);
            break;
        }
    }
    if covering.is_some() {
        'tips: for t in &tips {
            for r in &passes {
                if covers(r, t.as_str())? {
                    continue 'tips;
                }
            }
            covering = None;
            break;
        }
    }
    let superseded_tips: Vec<Py> = superseded
        .iter()
        .map(|c| commit_of(c).map(Py::Str))
        .collect::<R<_>>()?;
    let ev = evidence(vec![
        ("head", Py::str(&head)),
        ("merged", Py::Bool(merged)),
        ("deployed_commit", Py::opt_str(dep.as_deref())),
        ("target", Py::str(&target)),
        (
            "deployed_why",
            if dep_said {
                Py::None
            } else {
                Py::opt_str(why_dep.as_deref())
            },
        ),
        ("unmerged_tips", texts(&unmerged)),
        (
            "undeployed_tips",
            if dep_said { texts(&undeployed) } else { Py::None },
        ),
        ("superseded_tips", Py::List(superseded_tips)),
        ("review", review_json(covering.or(reviews.last()))),
    ]);
    if deployed == Some(true) {
        let src = match covering {
            Some(c) => c.source.clone().unwrap_or_default(),
            None => "computed".into(),
        };
        let words = format!(
            "Deployed{}",
            if covering.is_some() { "" } else { " \u{b7} not reviewed" }
        );
        return Ok(result("deployed", words, &src, ev));
    }
    if let Some(c) = covering {
        let mut words = if merged {
            "Ready to deploy \u{b7} merged, not deployed".to_owned()
        } else {
            "Ready to deploy \u{b7} reviewed, not merged".to_owned()
        };
        if dep.is_none() {
            words.push_str(" (what is deployed is unknown)");
        }
        let src = c.source.clone().unwrap_or_default();
        return Ok(result("ready_to_deploy", words, &src, ev));
    }
    let src_rv = reviews
        .last()
        .and_then(|r| r.source.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "computed".into());
    let words = if review_moving {
        "Awaiting review \u{b7} in review".to_owned()
    } else if reviews
        .iter()
        .any(|r| r.ended.is_none() && !said(r.verdict.as_deref()))
    {
        "Awaiting review \u{b7} review delegated, not yet run".to_owned()
    } else {
        // NOBODY HAS IT: no run, no review pending, no PASS covering the head
        let why = match reviews.last() {
            Some(last) if last.ended.is_some() && !said(last.verdict.as_deref()) => {
                "last review stated no verdict; nobody is working on it"
            }
            _ if reviews.iter().any(|r| said(r.verdict.as_deref())) => {
                "repaired after a review; re-review not started"
            }
            _ => "built, not reviewed; nobody is working on it",
        };
        return Ok(result("parked", format!("Parked \u{b7} {why}"), &src_rv, ev));
    };
    Ok(result("awaiting_review", words, &src_rv, ev))
}

fn awaiting_owner(owed_n: usize, tail: &str, head: Py) -> Py {
    let open = if owed_n > 1 {
        format!(" \u{b7} {owed_n} open")
    } else {
        String::new()
    };
    result(
        "awaiting_owner",
        format!("Needs your decision{open}{tail}"),
        "computed",
        evidence(vec![("head", head)]),
    )
}

/// Moving work with an open decision for the owner: "Building · 1 decision open for you".
fn building_with_owed(owed_n: usize, head: Py) -> Py {
    result(
        "building",
        format!(
            "{WORDS_BUILDING} \u{b7} {owed_n} decision{} open for you",
            if owed_n == 1 { "" } else { "s" }
        ),
        "computed",
        evidence(vec![("head", head)]),
    )
}

fn building(v: &str, head: Py) -> Py {
    result(
        "building",
        format!(
            "{WORDS_BUILDING}{}",
            if v == "waiting-on-decision" {
                " \u{b7} waiting on a decision"
            } else {
                ""
            }
        ),
        "computed",
        evidence(vec![("head", head)]),
    )
}

/// `_plain(...)`: nothing delegated and nothing committed.
fn plain(state: &Py, v: &str, i: &StageInputs<'_>, trunk: &str) -> R<Py> {
    let newest_start = newest(i.everything.iter().filter(|a| a.is(STARTED)));
    if let Some(parked) = parked_by_owner(i.everything, trunk)
        && !newest_start.is_some_and(|s| key(s) > key(parked))
    {
        return Ok(result(
            "parked",
            "Parked \u{b7} by your decision, where it stopped".into(),
            "computed",
            evidence(vec![(
                "blocked",
                blocked_ev("the owner chose to park it", Some(&parked.id)),
            )]),
        ));
    }
    if v == "failed" && i.owed_n > 0 {
        return Ok(awaiting_owner(i.owed_n, " \u{b7} its last run failed", Py::None));
    }
    if v == "failed" {
        let mut fails: Vec<&Act> = i.everything.iter().filter(|a| a.is(FAILED)).collect();
        fails.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal));
        let f = fails.last().copied();
        let mut why = "the last run failed".to_owned();
        if let Some(because) = f.and_then(|f| f.because.as_deref()).filter(|b| !b.is_empty()) {
            why.push_str(&format!(" \u{2014} {}", clip(because, 70)));
        }
        return Ok(result(
            "blocked",
            format!("Blocked: {}", clip(&why, 90)),
            "computed",
            evidence(vec![(
                "blocked",
                blocked_ev(&why, f.map(|f| f.id.as_str())),
            )]),
        ));
    }
    if STALLED.contains(&v) || (v == "waiting-on-work" && matches!(i.awaits, Some("ended" | "stalled")))
    {
        let why = if STALLED.contains(&v) {
            state
                .get("label")
                .and_then(Py::as_str)
                .filter(|l| !l.is_empty())
                .unwrap_or("it will not resume by itself")
                .to_owned()
        } else {
            "waiting on other work that is not moving".to_owned()
        };
        return Ok(result(
            "blocked",
            format!("Blocked: {}", clip(&why, 90)),
            "computed",
            evidence(vec![("blocked", blocked_ev(&why, None))]),
        ));
    }
    if i.owed_n > 0
        && (RUNNING.contains(&v)
            || (v == "started-no-end" && i.seen == Some("live"))
            || (v == "waiting-on-work" && i.awaits == Some("moving")))
    {
        return Ok(building_with_owed(i.owed_n, Py::None));
    }
    if i.owed_n > 0 {
        return Ok(awaiting_owner(i.owed_n, "", Py::None));
    }
    if RUNNING.contains(&v)
        || (v == "started-no-end" && i.seen == Some("live"))
        || (v == "waiting-on-work" && i.awaits == Some("moving"))
        || v == "waiting-on-decision"
    {
        return Ok(building(v, Py::None));
    }
    if NOT_STARTED.contains(&v) {
        return Ok(not_started(v, i.everything, i.now));
    }
    if i.met {
        return Ok(result(
            "ended",
            "Objective met".into(),
            "computed",
            evidence(vec![]),
        ));
    }
    if ENDED.contains(&v) || matches!(v, "waiting-on-child" | "claimed-met" | "verified") {
        return Ok(result("ended", ended_words(state), "computed", evidence(vec![])));
    }
    Ok(unknown(Some(&format!(
        "no stage rule covers its state {}",
        mentis_ops::python::repr(v).unwrap_or_else(|| format!("'{v}'"))
    ))))
}

/// One review under the work, as the stage reads it.
struct Review {
    expectation: Py,
    reviewed: Py,
    verdict: Option<String>,
    source: Option<String>,
    ended: Option<String>,
    act: Option<String>,
    lacks: Vec<String>,
    /// `_key`: where it sorts (its last end, else the request; a recorded verdict's act).
    key: (i64, f64),
}

/// `provisioned`: each `worktree-provisioned` detail by what it was provisioned under (a `dict`
/// keyed by `caused_by`, None a key of its own), in the order the dict keeps them.
#[derive(Default)]
struct Provisioned(Vec<(Option<String>, Py)>);

impl Provisioned {
    fn insert(&mut self, under: Option<String>, detail: Py) {
        match self.0.iter_mut().find(|(k, _)| *k == under) {
            Some(row) => row.1 = detail,
            None => self.0.push((under, detail)),
        }
    }

    fn get(&self, under: Option<&str>) -> Option<&Py> {
        self.0.iter().find(|(k, _)| k.as_deref() == under).map(|(_, d)| d)
    }

    fn values(&self) -> impl Iterator<Item = &Py> {
        self.0.iter().map(|(_, d)| d)
    }
}

/// `(d or {}).get(key)` of a detail.
fn field<'a>(d: Option<&'a Py>, key: &str) -> Option<&'a Py> {
    d.filter(|d| d.truthy()).and_then(|d| d.get(key))
}

/// Each review child's verdict from its answer, then every `review-verdict` recorded, in order.
fn reviews_of(
    i: &StageInputs<'_>,
    review_ids: &[&str],
    ends_of: &std::collections::HashMap<String, Vec<&Act>>,
    provisioned: &Provisioned,
    commits: &[&Act],
    reads: &mut dyn FnMut(StageRead<'_>) -> R<Option<String>>,
) -> R<Vec<Review>> {
    // what a review reviewed: its worktree's base commit, else the newest commit before it
    let mut rows: Vec<(Review, (i64, f64))> = Vec::new();
    for r in i.children.iter().filter(|c| review_ids.contains(&c.id.as_str())) {
        let ends = ends_of.get(&r.id).map(Vec::as_slice).unwrap_or_default();
        let last = newest(ends.iter().copied());
        let (mut verdict, mut source) = (None, None);
        if let Some(last) = last
            && (last.is(RETURNED) || last.is(RECOVERED))
        {
            let from_turn = if last.is(RETURNED) {
                reads(StageRead::Text(last.turn.as_deref()))?.filter(|t| !t.is_empty())
            } else {
                None
            };
            let said = match from_turn {
                Some(t) => Some(t),
                None => match last.detail_get("text")? {
                    Some(Py::Str(t)) if !t.is_empty() => Some(t.clone()),
                    _ => last.because.clone(),
                },
            };
            verdict = verdict_of(said.as_deref());
            source = Some("computed-from-prose".to_owned());
        }
        let k = last.map_or_else(|| key(r), key);
        rows.push((
            Review {
                expectation: Py::str(&r.id),
                reviewed: match field(provisioned.get(Some(r.id.as_str())), "base_commit") {
                    Some(b) if b.truthy() => b.clone(),
                    _ => match commits.iter().rev().find(|a| key(a) < key(r)) {
                        Some(a) => a.detail_get("commit")?.cloned().unwrap_or(Py::None),
                        None => Py::None,
                    },
                },
                verdict: verdict.map(str::to_owned),
                source,
                ended: last.map(|l| l.id.clone()),
                act: None,
                lacks: Vec::new(),
                key: k,
            },
            k,
        ));
    }
    for a in i.everything.iter().filter(|a| a.is(REVIEW_VERDICT)) {
        let word = match a.detail_get("verdict")? {
            Some(Py::Str(w)) => w.to_lowercase(),
            Some(v) if v.truthy() => return fwd("a verdict that isn't text"),
            _ => String::new(),
        };
        if !["pass", "block", "incomplete"].contains(&word.as_str()) {
            continue;
        }
        let on = match a.caused_by.as_deref() {
            Some(c) if review_ids.contains(&c) => Py::str(c),
            _ => a.about_first()?.cloned().unwrap_or(Py::None),
        };
        let commit = a.detail_get("commit")?.filter(|c| c.truthy()).cloned();
        let lacks = match a.detail_get("lacks")? {
            None => Vec::new(),
            Some(Py::List(items)) => {
                let mut out = Vec::new();
                for it in items {
                    match it {
                        Py::Str(s) => out.push(s.clone()),
                        _ => return fwd("a review's lacks that aren't text"),
                    }
                }
                out
            }
            Some(v) if !v.truthy() => Vec::new(),
            Some(_) => return fwd("a review's lacks that aren't a list"),
        };
        match rows.iter_mut().find(|(r, _)| r.expectation == on) {
            Some((r, k)) => {
                r.verdict = Some(word);
                r.source = Some("recorded".into());
                r.reviewed = commit.unwrap_or_else(|| r.reviewed.clone());
                r.lacks = lacks;
                r.act = Some(a.id.clone());
                *k = key(a);
            }
            None => rows.push((
                Review {
                    expectation: on,
                    reviewed: commit.unwrap_or(Py::None),
                    verdict: Some(word),
                    source: Some("recorded".into()),
                    ended: None,
                    act: Some(a.id.clone()),
                    lacks,
                    key: key(a),
                },
                key(a),
            )),
        }
    }
    rows.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    Ok(rows
        .into_iter()
        .map(|(mut r, k)| {
            r.key = k;
            r
        })
        .collect())
}

// -- the review and verdict patterns, as `re` matches them -----------------------------------------

/// `_first_line(text)`: the first line, Markdown marks off, that says anything (of the first
/// 2000 code points).
fn first_line(text: Option<&str>, most: usize) -> Vec<String> {
    let head: String = text.unwrap_or("").chars().take(most).collect();
    mentis_ops::current_work::text::splitlines(&head)
        .into_iter()
        .map(|line| {
            let kept: String = line
                .chars()
                .filter(|c| !matches!(c, '*' | '_' | '`' | '#' | '>'))
                .collect();
            kept.trim_matches(isspace).to_owned()
        })
        .filter(|l| !l.is_empty())
        .collect()
}

fn lower_ascii(c: &[char], at: usize, word: &str) -> bool {
    let w: Vec<char> = word.chars().collect();
    at + w.len() <= c.len()
        && c[at..at + w.len()]
            .iter()
            .zip(&w)
            .all(|(a, b)| a.to_ascii_lowercase() == *b && a.is_ascii())
}

fn boundary(c: &[char], at: usize) -> bool {
    let before = at > 0 && is_word(c[at - 1]);
    let after = at < c.len() && is_word(c[at]);
    before != after
}

/// `_REVIEW_ANYWHERE.search(line)`: `\bre-review\b|\bindependent check\b`, ignoring case.
fn review_anywhere(c: &[char]) -> bool {
    for at in 0..c.len() {
        for word in ["re-review", "independent check"] {
            if boundary(c, at)
                && lower_ascii(c, at, word)
                && boundary(c, at + word.chars().count())
            {
                return true;
            }
        }
    }
    false
}

/// `_REVIEW_BRIEF.search(line)`: optional @mentions, optional lead-in words, then a review word.
fn review_brief(c: &[char]) -> bool {
    const LEADS: [&str; 15] = [
        "please",
        "now",
        "then",
        "next",
        "do",
        "a",
        "an",
        "the",
        "code",
        "second",
        "final",
        "fresh",
        "full",
        "independently",
        "independent",
    ];
    // The pattern is anchored at `^`; `search` tries only position 0.
    fn tail(c: &[char], at: usize) -> bool {
        // (?:re-?review|review(?:er)?\b|independent\s+check)
        if lower_ascii(c, at, "re") {
            let mut p = at + 2;
            if c.get(p) == Some(&'-') {
                p += 1;
            }
            if lower_ascii(c, p, "review") {
                return true;
            }
        }
        if lower_ascii(c, at, "review") {
            if lower_ascii(c, at, "reviewer") && boundary(c, at + 8) {
                return true;
            }
            if boundary(c, at + 6) {
                return true;
            }
        }
        if lower_ascii(c, at, "independent") {
            let sp = (at + 11..c.len()).take_while(|&k| isspace(c[k])).count();
            if sp > 0 && lower_ascii(c, at + 11 + sp, "check") {
                return true;
            }
        }
        false
    }
    // (?:@\S+[\s,:]+)* then (?:LEAD\s+)* then tail, with backtracking over how many of each.
    fn from(c: &[char], at: usize, mentions_done: bool) -> bool {
        if tail(c, at) {
            return true;
        }
        if !mentions_done && c.get(at) == Some(&'@') {
            // @\S+ greedy then [\s,:]+ greedy, backtracking the \S+ run
            let run = (at + 1..c.len()).take_while(|&k| !isspace(c[k])).count();
            for take in (1..=run).rev() {
                let p = at + 1 + take;
                let gap = (p..c.len())
                    .take_while(|&k| isspace(c[k]) || c[k] == ',' || c[k] == ':')
                    .count();
                for g in (1..=gap).rev() {
                    if from(c, p + g, false) {
                        return true;
                    }
                }
            }
        }
        for lead in LEADS {
            if lower_ascii(c, at, lead) {
                let p = at + lead.len();
                let sp = (p..c.len()).take_while(|&k| isspace(c[k])).count();
                for s in (1..=sp).rev() {
                    if from(c, p + s, true) {
                        return true;
                    }
                }
            }
        }
        false
    }
    from(c, 0, false)
}

/// `stage.is_review(brief, because, persona_name)`.
pub fn is_review(brief: Option<&str>, because: Option<&str>, persona: Option<&str>) -> bool {
    if persona.is_some_and(|p| p.to_lowercase().contains("review")) {
        return true;
    }
    for t in [brief, because] {
        if let Some(line) = first_line(t, 2000).into_iter().next() {
            let c: Vec<char> = line.chars().collect();
            if review_brief(&c) || review_anywhere(&c) {
                return true;
            }
        }
    }
    false
}

/// The verdict word at `at` (`(?P<v>...)\b`), ignoring case: its text and where it ends.
fn verdict_word(c: &[char], at: usize) -> Option<&'static str> {
    // pass(?:ed)?|block(?:ed|ing)?|fail(?:ed|s)?|review\s+incomplete|incomplete|
    // could\s*n[o']?t\s+(?:run|complete|finish)|could\s+not\s+(...)|unable\s+to\s+(?:run|review)
    let ends = |p: usize| boundary(c, p) && p > at;
    let alt = |word: &str, suffixes: &[&str]| -> Option<usize> {
        if !lower_ascii(c, at, word) {
            return None;
        }
        let base = at + word.len();
        for s in suffixes {
            if lower_ascii(c, base, s) && ends(base + s.len()) {
                return Some(base + s.len());
            }
        }
        ends(base).then_some(base)
    };
    if alt("pass", &["ed"]).is_some() {
        return Some("pass");
    }
    if let Some(end) = alt("block", &["ed", "ing"]) {
        let w: String = c[at..end].iter().collect::<String>().to_lowercase();
        return Some(if w == "blocked" { "blocked" } else { "block" });
    }
    if alt("fail", &["ed", "s"]).is_some() {
        return Some("block");
    }
    let spaced = |p: usize, word: &str| -> Option<usize> {
        let sp = (p..c.len()).take_while(|&k| isspace(c[k])).count();
        (sp > 0 && lower_ascii(c, p + sp, word)).then(|| p + sp + word.len())
    };
    if lower_ascii(c, at, "review")
        && let Some(end) = spaced(at + 6, "incomplete")
        && ends(end)
    {
        return Some("incomplete");
    }
    if lower_ascii(c, at, "incomplete") && ends(at + 10) {
        return Some("incomplete");
    }
    if lower_ascii(c, at, "could") {
        let p = at + 5;
        // could\s*n[o']?t\s+(run|complete|finish)
        let sp = (p..c.len()).take_while(|&k| isspace(c[k])).count();
        let q = p + sp;
        if c.get(q).is_some_and(|x| x.eq_ignore_ascii_case(&'n')) {
            let mut r = q + 1;
            if matches!(c.get(r).map(|x| x.to_ascii_lowercase()), Some('o' | '\'')) {
                r += 1;
            }
            if c.get(r).is_some_and(|x| x.eq_ignore_ascii_case(&'t')) {
                for w in ["run", "complete", "finish"] {
                    if let Some(end) = spaced(r + 1, w)
                        && ends(end)
                    {
                        return Some("incomplete");
                    }
                }
            }
        }
        if let Some(n) = spaced(p, "not") {
            for w in ["run", "complete", "finish"] {
                if let Some(end) = spaced(n, w)
                    && ends(end)
                {
                    return Some("incomplete");
                }
            }
        }
    }
    if lower_ascii(c, at, "unable")
        && let Some(to) = spaced(at + 6, "to")
    {
        for w in ["run", "review"] {
            if let Some(end) = spaced(to, w)
                && ends(end)
            {
                return Some("incomplete");
            }
        }
    }
    None
}

/// `_VERDICT.match(line)`: non-word characters, an optional "verdict" lead-in, then the word.
fn verdict_at_start(c: &[char]) -> Option<&'static str> {
    let lead = (0..c.len()).take_while(|&k| !is_word(c[k])).count();
    // (?:(?:overall\s+|final\s+|review\s+)?verdict\s*(?:is\s*)?[:\-–—]?\s*)?
    let mut starts = vec![lead];
    let mut p = lead;
    for pre in ["overall", "final", "review"] {
        if lower_ascii(c, lead, pre) {
            let sp = (lead + pre.len()..c.len()).take_while(|&k| isspace(c[k])).count();
            if sp > 0 {
                p = lead + pre.len() + sp;
            }
        }
    }
    for at in [p, lead] {
        if lower_ascii(c, at, "verdict") {
            let mut q = at + 7;
            q += (q..c.len()).take_while(|&k| isspace(c[k])).count();
            let mut tries = vec![q];
            if lower_ascii(c, q, "is") {
                let r = q + 2 + (q + 2..c.len()).take_while(|&k| isspace(c[k])).count();
                tries.insert(0, r);
            }
            for t in tries {
                let mut u = t;
                if matches!(c.get(u), Some(':' | '-' | '\u{2013}' | '\u{2014}')) {
                    u += 1;
                }
                u += (u..c.len()).take_while(|&k| isspace(c[k])).count();
                starts.insert(0, u);
            }
        }
    }
    for s in starts {
        if let Some(v) = verdict_word(c, s) {
            return Some(v);
        }
    }
    None
}

/// `_VERDICT_LINE.search(line)`: `\bverdict\s*(?:is\s*)?[:\-–—]\s*(pass|block|fail|incomplete)\b`.
fn verdict_line(c: &[char]) -> Option<&'static str> {
    for at in 0..c.len() {
        if !(boundary(c, at) && lower_ascii(c, at, "verdict")) {
            continue;
        }
        let mut q = at + 7;
        q += (q..c.len()).take_while(|&k| isspace(c[k])).count();
        let mut tries = vec![q];
        if lower_ascii(c, q, "is") {
            tries.insert(0, q + 2 + (q + 2..c.len()).take_while(|&k| isspace(c[k])).count());
        }
        for t in tries {
            if !matches!(c.get(t), Some(':' | '-' | '\u{2013}' | '\u{2014}')) {
                continue;
            }
            let u = t + 1 + (t + 1..c.len()).take_while(|&k| isspace(c[k])).count();
            for (w, v) in [
                ("pass", "pass"),
                ("block", "block"),
                ("fail", "block"),
                ("incomplete", "incomplete"),
            ] {
                if lower_ascii(c, u, w) && boundary(c, u + w.len()) {
                    return Some(v);
                }
            }
        }
    }
    None
}

/// `stage.verdict_of(text)`.
pub fn verdict_of(text: Option<&str>) -> Option<&'static str> {
    let lines: Vec<String> = first_line(text, 4000).into_iter().take(12).collect();
    for (i, line) in lines.iter().enumerate() {
        let c: Vec<char> = line.chars().collect();
        let v = (if i < 3 { verdict_at_start(&c) } else { None }).or_else(|| verdict_line(&c));
        match v {
            None => continue,
            Some("pass") => return Some("pass"),
            Some("block") => return Some("block"),
            Some(_) => return Some("incomplete"),
        }
    }
    None
}

#[cfg(test)]
mod owed_while_moving {
    //! Owner feedback 2026-12-07: moving work with an open decision for the owner is building
    //! with the decision open; work that is not moving still waits on the owner. The same rule
    //! and words as `operational/stage.py` `_plain` (tests/test_stage_owed_while_moving.py).
    use super::*;

    fn stage(v: &str, owed_n: usize, seen: Option<&str>) -> (String, String) {
        let state = pyjson::dict([("value", Py::str(v))]);
        let i = StageInputs {
            state: &state, everything: &[], children: &[], execs: &[], owed_n, met: false,
            seen, awaits: None, now: 0.0,
        };
        let out = plain(&state, v, &i, "opr-t").unwrap_or_else(|_| panic!("plain"));
        let get = |k: &str| out.get(k).and_then(Py::as_str).unwrap_or("").to_owned();
        (get("stage"), get("stage_words"))
    }

    #[test]
    fn running_with_one_decision_is_building() {
        assert_eq!(stage("running", 1, None), ("building".into(), "Building \u{b7} 1 decision open for you".into()));
        assert_eq!(stage("continuing", 2, None), ("building".into(), "Building \u{b7} 2 decisions open for you".into()));
        assert_eq!(stage("started-no-end", 1, Some("live")), ("building".into(), "Building \u{b7} 1 decision open for you".into()));
    }

    #[test]
    fn waiting_with_a_decision_still_needs_the_owner() {
        assert_eq!(stage("waiting-on-you", 1, None), ("awaiting_owner".into(), "Needs your decision".into()));
        assert_eq!(stage("waiting-on-you", 3, None), ("awaiting_owner".into(), "Needs your decision \u{b7} 3 open".into()));
        assert_eq!(stage("failed", 1, None).0, "awaiting_owner");
    }
}
