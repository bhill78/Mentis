//! Where a run may place its own posts: `mentis/conversation/threads.py`'s placement rule
//! (`placement_refusal`), decided per target, and the listing its refusal words (`thread_of`).
//!
//! Every read is a point read by an indexed column; the cost is bounded by the causal depth
//! ([`MOST_UP`]) and by the target, never by how many refs a request's lineage names. A value
//! Python would trip on or spell its own way forwards.

use std::collections::{HashMap, HashSet};

use mentis_record::pyjson::Py;
use mentis_record::{Flow, Param};

use crate::artifacts::{Act, R, Rec, delegation, fwd, py_repr, py_str, text_col};
use crate::leases::{Answer, plain_refusal};
use crate::turns::{CONTRIBUTION, CONVERSATION, EXPECTATION, IN_CONVERSATION, links_from};

const MOST_REQUESTS: usize = 4;
const MOST_DEPTH: usize = 12;
/// The most records the listing of a thread reads, and the most posts it lists.
const MOST_NODES: usize = 4 * MOST_DEPTH;
const MOST_REFS: usize = 8;
/// How far up a `caused_by` chain a placement check walks.
const MOST_UP: usize = 32;
const REPLIES_TO: &str = "replies-to";
/// Posts Mentis records for a piece of work beside its answers.
const FOR_THE_WORK: [&str; 2] = ["detached-armed", "detached-reported"];

/// `operational(conversation=conversation, act="conversation-opened")`.
const OPENED_IN: &str = "SELECT caused_by FROM operational WHERE conversation = ?1 \
     AND +act = 'conversation-opened' ORDER BY seq";

pub const STATEMENTS: [&str; 1] = [OPENED_IN];

/// A value that must be text where it is truthy.
fn text_of(value: Option<&Py>) -> R<Option<String>> {
    match value {
        Some(v) if v.truthy() => match v {
            Py::Str(s) => Ok(Some(s.clone())),
            _ => fwd("a record reference that isn't text"),
        },
        _ => Ok(None),
    }
}

/// `value.get(key)` where `value` is a dict or falsy (`x or {}`).
fn member<'a>(value: Option<&'a Py>, key: &str) -> R<Option<&'a Py>> {
    match value {
        Some(v @ Py::Dict(_)) => Ok(v.get(key)),
        Some(v) if v.truthy() => fwd("lineage that isn't an object"),
        _ => Ok(None),
    }
}

/// `replies_to_of`: the post `turn` replies to.
fn replies_to_of(rec: &mut Rec<'_, '_>, turn: &str) -> R<Option<String>> {
    if turn.is_empty() {
        return Ok(None);
    }
    Ok(links_from(rec, turn, REPLIES_TO)?
        .into_iter()
        .next()
        .map(|(_, to)| to))
}

/// `cv.conversation_of(contribution)`.
pub(crate) fn conversation_of(rec: &mut Rec<'_, '_>, entry: &str) -> R<Option<String>> {
    Ok(links_from(rec, entry, IN_CONVERSATION)?
        .into_iter()
        .next()
        .map(|(_, to)| to))
}

/// `requests_of_post`: the requests a post recorded or answered, as `(expectation, recorded)`.
pub(crate) fn requests_of_post(rec: &mut Rec<'_, '_>, turn: &str) -> R<Vec<(String, bool)>> {
    if turn.is_empty() {
        return Ok(Vec::new());
    }
    let mut acts = rec.on_turn(turn)?;
    if acts.iter().any(|a| a.at.is_nan()) {
        return fwd("an act whose `at` isn't a number");
    }
    acts.sort_by(|a, b| a.at.total_cmp(&b.at));
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut add = |expectation: Option<String>, recorded: bool| {
        if let Some(expectation) = expectation.filter(|e| !e.is_empty())
            && !out.iter().any(|(e, _)| *e == expectation)
            && out.len() < MOST_REQUESTS
        {
            out.push((expectation, recorded));
        }
    };
    for a in &acts {
        if a.is(EXPECTATION) {
            let work = match a.detail_get("expects")? {
                None | Some(Py::None) => true,
                Some(Py::Str(s)) => s == "result",
                Some(_) => false,
            };
            if work && !a.detail_get("form")?.is_some_and(Py::truthy) {
                add(Some(a.id.clone()), true);
            }
        } else if a.is("turn-said") {
            add(text_of(a.detail_get("answers_request")?)?, false);
        } else if a.is("outcome-claimed") || a.is("manual-session-outcome-recorded") {
            add(a.caused_by.clone(), false);
        } else if a.is("result-returned")
            && let Some(start) = a.caused_by.as_deref().filter(|c| !c.is_empty())
            && let Some(started) = rec.act(Some(start))?
        {
            add(started.caused_by, false);
        }
    }
    Ok(out)
}

/// `_answers_to`: the posts that answered one request, and those recorded for it.
fn answers_to(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<String>> {
    let mut out = Vec::new();
    for a in rec.children(expectation)? {
        let Some(turn) = a.turn.clone().filter(|t| !t.is_empty()) else {
            continue;
        };
        let counts = if a.is("turn-said") {
            a.detail_get("answers_request")?.and_then(Py::as_str) == Some(expectation)
        } else {
            a.is("outcome-claimed")
                || a.is("manual-session-outcome-recorded")
                || FOR_THE_WORK.contains(&a.act.as_str())
        };
        if counts {
            out.push(turn);
        }
    }
    Ok(out)
}

/// `_related`: the requests and posts a request's recorded lineage names.
fn related(exp: Option<&Act>, most: Option<usize>) -> R<Vec<String>> {
    let Some(exp) = exp else {
        return Ok(Vec::new());
    };
    let routing = exp.detail_get("routing")?;
    let requirements = member(routing, "requirements")?;
    let relation = member(requirements, "relation")?;
    let value = member(relation, "value")?;
    let mut refs: Vec<&Py> = Vec::new();
    let listed = |value: Option<&'_ Py>| -> R<Vec<Py>> {
        match value {
            Some(Py::List(items)) => Ok(items.clone()),
            Some(v) if v.truthy() => fwd("lineage refs that aren't a list"),
            _ => Ok(Vec::new()),
        }
    };
    let named = match value {
        None | Some(Py::None) => Vec::new(),
        Some(Py::Str(s)) if s == "new" => Vec::new(),
        Some(_) => listed(member(relation, "ref")?)?,
    };
    let detected = listed(member(member(relation, "detected")?, "ref")?)?;
    refs.extend(named.iter().chain(detected.iter()));
    let mut out: Vec<String> = Vec::new();
    for r in refs {
        if let Py::Str(r) = r
            && (r.starts_with("opr-") || r.starts_with("ent-"))
            && !out.contains(r)
        {
            out.push(r.clone());
        }
        if most.is_some_and(|most| out.len() >= most) {
            break;
        }
    }
    Ok(out)
}

/// `reply_target_of`, of the act already read: the post the request was asked in reply to.
fn reply_target(rec: &mut Rec<'_, '_>, exp: Option<&Act>) -> R<Option<String>> {
    let Some(exp) = exp.filter(|a| a.is(EXPECTATION)) else {
        return Ok(None);
    };
    if let Some(said @ Py::Dict(_)) = exp.detail_get("in_reply_to")?
        && let Some(turn) = text_of(said.get("turn"))?
    {
        return Ok(Some(turn));
    }
    if delegation(rec, exp)?.is_some() {
        return Ok(None);
    }
    let Some(turn) = exp.turn.clone().filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    let Some(entry) = rec.entry(&turn)? else {
        return Ok(None);
    };
    if entry.attributed_to != exp.actor {
        return Ok(None);
    }
    replies_to_of(rec, &turn)
}

pub(crate) fn reply_target_of(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Option<String>> {
    let act = rec.act(Some(expectation))?;
    reply_target(rec, act.as_ref())
}

/// `_chain_up`: the request and the requests up its `caused_by` chain.
fn chain_up(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let mut current = rec.act(Some(expectation))?;
    while let Some(act) = current {
        if !act.is(EXPECTATION) || out.contains(&act.id) || out.len() > MOST_UP {
            break;
        }
        out.push(act.id.clone());
        current = rec.act(act.caused_by.as_deref())?;
    }
    Ok(out)
}

/// `conversation_allowed`: whether the work carried as `expectation` runs in `conversation`.
pub(crate) fn conversation_allowed(
    rec: &mut Rec<'_, '_>,
    conversation: &str,
    expectation: &str,
) -> R<bool> {
    if conversation.is_empty() || expectation.is_empty() {
        return Ok(false);
    }
    for request in chain_up(rec, expectation)? {
        if rec
            .act(Some(&request))?
            .is_some_and(|a| a.conversation.as_deref() == Some(conversation))
        {
            return Ok(true);
        }
    }
    let mut openers = Vec::new();
    rec.tx
        .query(OPENED_IN, &[Param::Text(conversation)], &mut |row| {
            if let Some(opener) = text_col(row, 0)? {
                openers.push(opener);
            }
            Ok(Flow::Continue)
        })?;
    for opener in openers.into_iter().filter(|o| !o.is_empty()) {
        if chain_up(rec, &opener)?.iter().any(|r| r == expectation) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `_target_requests`: the requests a post belongs to, for placement.
fn target_requests(rec: &mut Rec<'_, '_>, target: &str) -> R<Vec<String>> {
    let mut requests: Vec<String> = requests_of_post(rec, target)?
        .into_iter()
        .map(|(e, _)| e)
        .collect();
    for a in rec.on_turn(target)? {
        if FOR_THE_WORK.contains(&a.act.as_str())
            && let Some(cause) = a.caused_by.filter(|c| !c.is_empty())
        {
            requests.push(cause);
        }
    }
    if let Some(parent) = replies_to_of(rec, target)?.filter(|p| !p.is_empty()) {
        requests.extend(
            requests_of_post(rec, &parent)?
                .into_iter()
                .filter(|(_, recorded)| *recorded)
                .map(|(e, _)| e),
        );
    }
    let mut seen = HashSet::new();
    requests.retain(|r| seen.insert(r.clone()));
    Ok(requests)
}

/// `_follow_up_posts`: the owner's follow-ups attached to the request, and what each replies to.
fn follow_up_posts(rec: &mut Rec<'_, '_>, expectation: &str) -> R<HashSet<String>> {
    let mut out = HashSet::new();
    for a in rec.children(expectation)? {
        let request = text_of(a.detail_get("request")?)?;
        if a.is("follow-up-attached")
            && let Some(request) = request
        {
            let turn = rec.act(Some(&request))?.and_then(|r| r.turn);
            let target = reply_target_of(rec, &request)?;
            out.extend(turn.into_iter().chain(target).filter(|t| !t.is_empty()));
        }
    }
    Ok(out)
}

/// `within_work`: whether a post belongs to the work carried as `expectation`.
pub(crate) fn within_work(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    target: &str,
    participant: Option<&str>,
) -> R<bool> {
    if rec
        .act(Some(expectation))?
        .is_some_and(|a| a.turn.as_deref() == Some(target))
    {
        return Ok(true);
    }
    if let Some(participant) = participant.filter(|p| !p.is_empty())
        && let Some(entry) = rec.entry(target)?
    {
        match entry.body.get("addressed_to") {
            Some(Py::List(to)) if to.iter().any(|t| t.as_str() == Some(participant)) => {
                return Ok(true);
            }
            Some(Py::List(_)) | None => {}
            Some(v) if v.truthy() => return fwd("addressees that aren't a list"),
            Some(_) => {}
        }
    }
    let requests = target_requests(rec, target)?;
    let up = chain_up(rec, expectation)?;
    if requests.iter().any(|r| up.contains(r)) {
        return Ok(true);
    }
    let mut replied = HashSet::new();
    let mut named: HashSet<String> = HashSet::new();
    for request in &up {
        if let Some(t) = reply_target_of(rec, request)?.filter(|t| !t.is_empty()) {
            replied.insert(t);
        }
        let act = rec.act(Some(request))?;
        named.extend(related(act.as_ref(), None)?);
    }
    if replied.contains(target) || named.contains(target) {
        return Ok(true);
    }
    if requests.iter().any(|r| named.contains(r)) {
        return Ok(true);
    }
    if !named.is_empty() {
        for request in &requests {
            let turn = rec.act(Some(request))?.and_then(|a| a.turn);
            let answers = answers_to(rec, request)?;
            if turn
                .iter()
                .chain(answers.iter())
                .any(|post| named.contains(post))
            {
                return Ok(true);
            }
        }
    }
    for request in &requests {
        if chain_up(rec, request)?.iter().any(|r| r == expectation) {
            return Ok(true);
        }
    }
    Ok(follow_up_posts(rec, expectation)?.contains(target))
}

/// `_Budgeted`: every distinct `_act` read counted; past the budget a read answers nothing.
struct Budget {
    left: usize,
    cache: HashMap<String, Option<Act>>,
}

impl Budget {
    fn act(&mut self, rec: &mut Rec<'_, '_>, id: &str) -> R<Option<Act>> {
        if let Some(got) = self.cache.get(id) {
            return Ok(got.clone());
        }
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        let got = rec.act(Some(id))?;
        self.cache.insert(id.to_owned(), got.clone());
        Ok(got)
    }

    fn spent(&self) -> bool {
        self.left == 0
    }
}

/// The listing a refusal words.
#[derive(Default)]
struct Thread {
    own: Option<String>,
    reply_target: Option<String>,
    posts: Vec<String>,
}

impl Thread {
    fn add(&mut self, post: Option<String>) {
        if let Some(post) = post.filter(|p| !p.is_empty())
            && !self.posts.contains(&post)
            && self.posts.len() < MOST_NODES
        {
            self.posts.push(post);
        }
    }

    /// `take(node)`: its post, the posts that answered it, and its attached follow-ups'.
    fn take(&mut self, rec: &mut Rec<'_, '_>, budget: &mut Budget, node: &Act) -> R<()> {
        let answers = answers_to(rec, &node.id)?;
        self.add(node.turn.clone());
        for post in answers {
            self.add(Some(post));
        }
        for a in rec.children(&node.id)? {
            if a.is("follow-up-attached")
                && let Some(request) = text_of(a.detail_get("request")?)?
            {
                let turn = budget.act(rec, &request)?.and_then(|r| r.turn);
                let asked = budget.act(rec, &request)?;
                let target = reply_target(rec, asked.as_ref())?;
                self.add(turn);
                self.add(target);
            }
        }
        Ok(())
    }
}

/// `thread_of`: where a run may place things, as a list to tell it.
fn thread_of(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Thread> {
    let mut budget = Budget {
        left: MOST_NODES,
        cache: HashMap::new(),
    };
    let mut thread = Thread::default();
    let Some(exp) = budget.act(rec, expectation)? else {
        return Ok(thread);
    };
    thread.own = exp.turn.clone();
    let asked = budget.act(rec, expectation)?;
    thread.reply_target = reply_target(rec, asked.as_ref())?;
    let (own, target) = (thread.own.clone(), thread.reply_target.clone());
    thread.add(own);
    thread.add(target);
    thread.take(rec, &mut budget, &exp)?;
    let mut seen: HashSet<String> = HashSet::from([exp.id.clone()]);
    let mut current = exp.clone();
    let mut depth = 0;
    while let Some(cause) = current.caused_by.clone().filter(|c| !c.is_empty()) {
        if depth >= MOST_UP || budget.spent() {
            break;
        }
        let Some(up) = budget.act(rec, &cause)? else {
            break;
        };
        if !up.is(EXPECTATION) || seen.contains(&up.id) {
            break;
        }
        seen.insert(up.id.clone());
        thread.take(rec, &mut budget, &up)?;
        current = up;
        depth += 1;
    }
    let mut frontier = vec![exp.clone()];
    while !frontier.is_empty() && !budget.spent() {
        let mut next = Vec::new();
        for node in &frontier {
            for a in rec.children(&node.id)? {
                if !a.is("work-delegated") {
                    continue;
                }
                let children = match &a.about {
                    Py::List(items) => items.clone(),
                    v if v.truthy() => return fwd("an act whose `about` isn't a list"),
                    _ => Vec::new(),
                };
                for child in children {
                    let Py::Str(child) = child else {
                        return fwd("a delegation about something that isn't an id");
                    };
                    if seen.contains(&child) || budget.spent() {
                        continue;
                    }
                    let Some(work) = budget.act(rec, &child)? else {
                        continue;
                    };
                    seen.insert(child);
                    thread.take(rec, &mut budget, &work)?;
                    next.push(work);
                }
            }
        }
        frontier = next;
    }
    for named in related(Some(&exp), Some(MOST_REFS))? {
        if budget.spent() {
            break;
        }
        let home = exp.conversation.clone();
        if named.starts_with("ent-") {
            if conversation_of(rec, &named)? == home {
                thread.add(Some(named));
            }
        } else if let Some(got) = budget.act(rec, &named)?
            && got.conversation == home
        {
            let answers = answers_to(rec, &named)?;
            thread.add(got.turn);
            for post in answers {
                thread.add(Some(post));
            }
        }
    }
    Ok(thread)
}

/// `placement_refusal`: `None` when a run carrying `expectation` may place a post or record on
/// `target`; otherwise the words that refuse it and list where it may.
pub(crate) fn placement_refusal(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    target: &str,
    participant: Option<&str>,
    what: &str,
) -> R<Option<String>> {
    if expectation.is_empty() || target.is_empty() {
        return Ok(None);
    }
    if !rec.entry(target)?.is_some_and(|e| {
        e.family.as_deref() == Some("entry") && e.def_name.as_deref() == Some(CONTRIBUTION)
    }) {
        return Ok(None);
    }
    if let Some(there) = conversation_of(rec, target)?
        && !conversation_allowed(rec, &there, expectation)?
    {
        let home = rec
            .act(Some(expectation))?
            .and_then(|a| a.conversation)
            .unwrap_or_else(|| "None".into());
        return Ok(Some(format!(
            "{target} is in a Conversation ({there}) the work you carry ({expectation}) does \
             not run in, so you may not {what}. Its own Conversation is {home}, with any opened \
             under it or work it delegated."
        )));
    }
    if within_work(rec, expectation, target, participant)? {
        return Ok(None);
    }
    let thread = thread_of(rec, expectation)?;
    let own = thread.own.filter(|t| !t.is_empty());
    let reply = thread.reply_target.filter(|t| !t.is_empty());
    let mut place = Vec::new();
    if let Some(own) = &own {
        place.push(format!("the request's own post {own}"));
    }
    if let Some(reply) = &reply {
        place.push(format!("the post it replies to {reply}"));
    }
    let rest: Vec<&String> = thread
        .posts
        .iter()
        .filter(|p| Some(*p) != own.as_ref() && Some(*p) != reply.as_ref())
        .collect();
    if !rest.is_empty() {
        let shown: Vec<&str> = rest.iter().take(12).map(|p| p.as_str()).collect();
        place.push(format!(
            "posts of the requests you carry, continue or delegate, for example: {}{}",
            shown.join(", "),
            if rest.len() > 12 { " (and more)" } else { "" }
        ));
    }
    place.push("a post addressed to you".into());
    Ok(Some(format!(
        "{target} is not in the thread of the work you carry ({expectation}), so you may not \
         {what}. You may place it on: {}.",
        place.join("; ")
    )))
}

/// `worker._PLACEMENT_ARGS`.
const PLACEMENT_ARGS: [&str; 4] = ["replies_to", "reply_to", "in_reply_to", "reply_turn"];

/// `_refuse_answer_placement`: an answer is placed under the request's own post, and nowhere
/// else; naming that post is accepted, any other is refused in words that say where it may go.
pub(crate) fn refuse_answer_placement(
    rec: &mut Rec<'_, '_>,
    args: &Py,
    expectation: &str,
    own_turn: Option<&str>,
    actor: &str,
) -> R<Option<Answer>> {
    for key in PLACEMENT_ARGS {
        let named = match args.get(key) {
            None | Some(Py::None) => continue,
            Some(Py::Str(s)) if s.is_empty() || Some(s.as_str()) == own_turn => continue,
            Some(named) => named,
        };
        let listed = placement_refusal(
            rec,
            expectation,
            &py_str(named)?,
            Some(actor),
            "place an answer there",
        )?;
        let said = py_repr(named)?;
        let tail = match listed {
            Some(listed) => format!(" For tools that do place a post or record: {listed}"),
            None => format!(
                " {said} is within this work's thread: put a decision form there with \
                 request_decision(on=...), or cite it in the answer's text."
            ),
        };
        let own = own_turn.unwrap_or("None");
        return Ok(Some(plain_refusal(format!(
            "an answer to the request you carry ({expectation}) is always placed under its own \
             post {own}; `{key}` names {said}, which this call does not take. Leave `{key}` \
             out.{tail}"
        ))));
    }
    Ok(None)
}

/// `_outcome_misplaced`: an outcome recorded with `record_material` names posts of the thread of
/// the work carried, and Conversations that work runs in.
pub(crate) fn outcome_misplaced(
    rec: &mut Rec<'_, '_>,
    args: &Py,
    expectation: &str,
    actor: &str,
) -> R<Option<String>> {
    let mut named = vec![
        args.get("outcome_of").cloned(),
        args.get("in_context").cloned(),
    ];
    match args.get("basis") {
        Some(Py::List(items)) => named.extend(items.iter().cloned().map(Some)),
        // Splatted into single characters, none of which is a reference.
        Some(Py::Str(_)) => {}
        Some(v) if v.truthy() => return fwd("a basis shape Python words"),
        _ => {}
    }
    for reference in named.into_iter().flatten() {
        let Py::Str(reference) = reference else {
            continue;
        };
        if !reference.starts_with("ent-") {
            continue;
        }
        if rec.entry(&reference)?.is_some_and(|e| {
            e.family.as_deref() == Some("entry") && e.def_name.as_deref() == Some(CONVERSATION)
        }) {
            if !conversation_allowed(rec, &reference, expectation)? {
                let home = rec
                    .act(Some(expectation))?
                    .and_then(|a| a.conversation)
                    .unwrap_or_else(|| "None".into());
                return Ok(Some(format!(
                    "{reference} is a Conversation the work you carry ({expectation}) does not \
                     run in; its outcome is recorded in its own ({home}) or one opened under it \
                     or work it delegated"
                )));
            }
            continue;
        }
        let refused = placement_refusal(
            rec,
            expectation,
            &reference,
            Some(actor),
            "record this request's outcome against it",
        )?;
        if refused.is_some() {
            return Ok(refused);
        }
    }
    Ok(None)
}
