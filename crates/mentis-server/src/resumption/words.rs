//! What a resumed run is told it was resumed with: `dispatch.resume_dispatch`'s `work`, read
//! from the one `work-resumed` act and the records it names, in Python's words
//! (`tests/resumption.rs` compares every resumption its script claims).
//!
//! A shape this does not read stops with `Stop::Forward`; the caller then tells the run the
//! act's own detail instead, and says so.

use std::collections::BTreeMap;

use mentis_ops::python;
use mentis_record::pyjson::{self, Py};
use mentis_record::pyunicode;

use super::{ARTIFACT_RETURNED, EXPECTATION, RETURNED, Reading};
use crate::artifacts::{Act, R, Rec, fwd};

const NOT_REASSIGNED: &str = "work-not-reassigned";
const SAID: &str = "turn-said";
/// `inputs.QUOTE_MAX`.
const QUOTE_MAX: usize = 500;
/// `threads.MOST_REQUESTS` and `threads.OPENING`.
const MOST_REQUESTS: usize = 4;
const OPENING: usize = 240;
const REPLY_TARGET_HEAD: &str = include_str!("reply_target_head.txt");

/// `repr(text)`, as an f-string's `!r` writes it.
pub(crate) fn repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if pyunicode::isprintable(c) => out.push(c),
            c if u32::from(c) <= 0xff => out.push_str(&format!("\\x{:02x}", u32::from(c))),
            c if u32::from(c) <= 0xffff => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push_str(&format!("\\U{:08x}", u32::from(c))),
        }
    }
    out.push(quote);
    out
}

/// `str(value)` of what a detail holds, as an f-string writes it.
fn said(value: Option<&Py>) -> R<String> {
    Ok(match value {
        None | Some(Py::None) => "None".into(),
        Some(Py::Str(text)) => text.clone(),
        Some(Py::Int(digits)) => digits.clone(),
        Some(Py::Bool(true)) => "True".into(),
        Some(Py::Bool(false)) => "False".into(),
        Some(Py::Float(n)) => pyjson::float_repr(*n),
        Some(_) => return fwd("a value an f-string would spell"),
    })
}

fn held<'a>(value: &'a Py, key: &str) -> Option<&'a Py> {
    value.get(key).filter(|v| v.truthy())
}

/// `x or ()` of a list.
fn list(value: Option<&Py>) -> R<&[Py]> {
    match value {
        None => Ok(&[]),
        Some(v) if !v.truthy() => Ok(&[]),
        Some(Py::List(items)) => Ok(items),
        Some(_) => fwd("a list that isn't one"),
    }
}

fn texts(value: Option<&Py>) -> R<Vec<String>> {
    list(value)?.iter().map(|item| said(Some(item))).collect()
}

fn text<'a>(value: &'a Py, key: &str) -> R<&'a str> {
    match value.get(key) {
        Some(Py::Str(text)) => Ok(text),
        _ => fwd("a field that should be text"),
    }
}

/// `text.splitlines() or [""]`.
fn splitlines(text: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let end = rest.find(|c| {
            matches!(
                c,
                '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}'
                    | '\u{2028}' | '\u{2029}'
            )
        });
        let Some(end) = end else {
            out.push(rest);
            break;
        };
        out.push(&rest[..end]);
        let mut next = end + rest[end..].chars().next().map_or(1, char::len_utf8);
        if rest[end..].starts_with("\r\n") {
            next = end + 2;
        }
        rest = &rest[next..];
    }
    if out.is_empty() {
        out.push("");
    }
    out
}

fn alias(rec: &mut Rec<'_, '_>, participant: &str) -> R<String> {
    crate::contribute::alias(rec, participant)
}

/// `cv.turn_number(turn)`.
pub(crate) fn turn_number(rec: &mut Rec<'_, '_>, turn: &str) -> R<Option<i64>> {
    let Some(home) = crate::thread_placement::conversation_of(rec, turn)? else {
        return Ok(None);
    };
    crate::agent_post::number_in(rec, &home, turn)
}

/// What `resume_dispatch(cv, parent, resumed_act)` raises reading the words of a request
/// (`request_words`), in its order: each follow-up it tells, then the resumed request's own
/// (`question`). The `versions.Refused` of a managed request that may not be carried (kind
/// `"Refused"`), or another exception `accepted` raises; `None` when every one may be read. Only
/// these reads: the rest of the words are the admitted run's to read.
pub(crate) fn raised(
    rec: &mut Rec<'_, '_>,
    parent: &str,
    resumed_act: &str,
) -> R<Option<crate::message_context::Raised>> {
    for request in told(rec, resumed_act)? {
        if let Err(raised) = crate::message_context::request_words_or_raised(rec, &request)? {
            return Ok(Some(raised));
        }
    }
    Ok(crate::message_context::request_words_or_raised(rec, parent)?.err())
}

/// The requests of the follow-ups `resume_dispatch` tells, in its order (none for no request).
fn told(rec: &mut Rec<'_, '_>, resumed_act: &str) -> R<Vec<String>> {
    let Some(act) = rec.act(Some(resumed_act))? else {
        return fwd("no work-resumed act of that id");
    };
    let mut requests = Vec::new();
    for follow_up in texts(act.detail.get("follow_ups"))? {
        let Some(follow_up) = rec.act(Some(&follow_up))? else {
            continue;
        };
        // `request_words(cv, None)` and of "" are "", nothing raised.
        if let Some(request) = follow_up.detail_get("request")?.and_then(Py::as_str)
            && !request.is_empty()
        {
            requests.push(request.to_owned());
        }
    }
    Ok(requests)
}

/// [`raised`], with the whole refusal: `posting.post` catches `versions.Refused` and answers its
/// dict (`Ok`); what else `accepted` raises (`Err`) leaves `post`.
pub(crate) fn raised_refusal(
    rec: &mut Rec<'_, '_>,
    parent: &str,
    resumed_act: &str,
) -> R<Option<crate::message_context::Unreadable>> {
    for request in told(rec, resumed_act)? {
        if let Err(raised) = crate::message_context::request_words_read(rec, &request)? {
            return Ok(Some(raised));
        }
    }
    Ok(crate::message_context::request_words_read(rec, parent)?.err())
}

/// `request_words(cv, expectation)`: the words of the post it was asked on, as shown now.
fn request_words(rec: &mut Rec<'_, '_>, expectation: &str) -> R<String> {
    crate::message_context::request_words(rec, expectation)
}

// -- the post a request replies to (`conversation/threads.py`) ------------------------------

/// `_opening(cv, turn, most)`: its first words on one line, and whether the record holds it.
fn opening(rec: &mut Rec<'_, '_>, turn: Option<&str>, most: usize) -> R<Option<(String, bool)>> {
    Ok(opening_counted(rec, turn, most)?.map(|(words, deleted, _)| (words, deleted)))
}

/// [`opening`], and whether its words were shortened to `most` (counted where they are cut; the
/// words are the same).
fn opening_counted(
    rec: &mut Rec<'_, '_>,
    turn: Option<&str>,
    most: usize,
) -> R<Option<(String, bool, bool)>> {
    let Some(turn) = turn.filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    if rec.entry(turn)?.is_none() {
        return Ok(None);
    }
    let Some(now) = rec.presented(turn)? else {
        return Ok(None);
    };
    let words = if now.deleted {
        String::new()
    } else {
        rec.presented_flow_text(turn)?.unwrap_or_default()
    };
    let mut words = python::words(&words).collect::<Vec<_>>().join(" ");
    let cut = words.chars().count() > most;
    if cut {
        words = words.chars().take(most - 1).collect::<String>() + "\u{2026}";
    }
    Ok(Some((words, now.deleted, cut)))
}

/// `requests_of_post`: the requests a post recorded or answered.
fn requests_of_post(rec: &mut Rec<'_, '_>, turn: &str) -> R<Vec<(String, &'static str)>> {
    let mut acts = rec.on_turn(turn)?;
    acts.sort_by(|a, b| a.at.total_cmp(&b.at));
    let mut out: Vec<(String, &'static str)> = Vec::new();
    let add = |out: &mut Vec<(String, &'static str)>, exp: String, role| {
        if !exp.is_empty() && out.len() < MOST_REQUESTS && !out.iter().any(|(e, _)| *e == exp) {
            out.push((exp, role));
        }
    };
    for a in &acts {
        let caused = a.caused_by.clone().filter(|c| !c.is_empty());
        if a.is(EXPECTATION) {
            let work = match a.detail_get("expects")? {
                None | Some(Py::None) => true,
                Some(kind) => kind.as_str() == Some("result"),
            };
            if work && !a.detail_get("form")?.is_some_and(Py::truthy) {
                add(&mut out, a.id.clone(), "recorded");
            }
        } else if a.is(SAID) && a.detail_get("answers_request")?.is_some_and(Py::truthy) {
            let answered = said(a.detail_get("answers_request")?)?;
            add(&mut out, answered, "answered");
        } else if (a.is("outcome-claimed") || a.is("manual-session-outcome-recorded"))
            && let Some(caused) = caused.clone()
        {
            add(&mut out, caused, "answered");
        } else if a.is(RETURNED)
            && let Some(caused) = caused
            && let Some(request) = rec
                .act(Some(&caused))?
                .and_then(|started| started.caused_by)
                .filter(|c| !c.is_empty())
        {
            add(&mut out, request, "answered");
        }
    }
    Ok(out)
}

/// `_status(cv, exp)`: a request's state and latest claim, and who carries it.
struct Status {
    state: &'static str,
    carrier: Option<String>,
    claim: Option<Act>,
}

fn status(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Option<Status>> {
    let Some(request) = rec.act(Some(expectation))? else {
        return Ok(None);
    };
    if !request.is(EXPECTATION) {
        return Ok(None);
    }
    let state = Reading::new(rec).state(expectation)?;
    let word = if state.withdrawn != Py::None {
        "withdrawn"
    } else if !state.satisfied_by.is_empty() {
        "met"
    } else {
        "open"
    };
    let claim = crate::outcomes::claims_of(rec, expectation)?.pop();
    Ok(Some(Status {
        state: word,
        carrier: state.carrier,
        claim,
    }))
}

/// `_request_line(describe_request(cv, request, role))`.
fn request_line(rec: &mut Rec<'_, '_>, expectation: &str, role: &str) -> R<String> {
    let exp = rec.act(Some(expectation))?;
    let turn = exp.as_ref().and_then(|e| e.turn.clone());
    let opened = opening(rec, turn.as_deref(), 120)?.map(|(words, _)| words);
    let state = status(rec, expectation)?;
    let carrier = match state.as_ref().and_then(|s| s.carrier.clone()) {
        Some(carrier) if !carrier.is_empty() => Some(alias(rec, &carrier)?),
        _ => None,
    };
    let who = carrier
        .filter(|a| !a.is_empty())
        .map_or_else(String::new, |a| format!(", carried by {a}"));
    let said_role = match role {
        "recorded" => " (asked for in it)",
        "answered" => " (answered by it)",
        _ => "",
    };
    let mut line = format!(
        "  - request {expectation}{said_role}{who}; {}",
        state.as_ref().map_or("unknown", |s| s.state)
    );
    if let Some(claim) = state.as_ref().and_then(|s| s.claim.as_ref()) {
        line += &format!("; latest claim {}", said(claim.detail_get("result")?)?);
        if claim.detail_get("summary")?.is_some_and(Py::truthy) {
            line += &format!(": {}", said(claim.detail_get("summary")?)?);
        }
        let evidence = texts(claim.detail_get("evidence")?)?;
        if !evidence.is_empty() {
            let first: Vec<String> = evidence.into_iter().take(6).collect();
            line += &format!(" \u{b7} evidence: {}", first.join("; "));
        }
    }
    if let Some(opened) = opened.as_deref().filter(|o| !o.is_empty())
        && role != "recorded"
    {
        line += &format!("\n    the request: {opened}");
    }
    if let Some(exp) = exp.as_ref().filter(|e| e.is(EXPECTATION)) {
        if let Some(delegated) = delegated_by(rec, exp)? {
            line += &delegated;
        }
        let returned: Vec<String> = rec
            .children(expectation)?
            .iter()
            .filter(|a| a.is(ARTIFACT_RETURNED) && a.about.truthy())
            .filter_map(|a| match a.about_first() {
                Ok(Some(first)) => first.as_str().map(str::to_owned),
                _ => None,
            })
            .take(8)
            .collect();
        if !returned.is_empty() {
            line += &format!("\n    returned: {}", returned.join(", "));
        }
    }
    Ok(line)
}

/// `_delegated_by`, as the line says it.
fn delegated_by(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Option<String>> {
    let Some(caused) = exp.caused_by.clone().filter(|c| !c.is_empty()) else {
        return Ok(None);
    };
    if crate::artifacts::delegation(rec, exp)?.is_none() {
        return Ok(None);
    }
    let Some(parent) = rec.act(Some(&caused))?.filter(|p| p.is(EXPECTATION)) else {
        return Ok(None);
    };
    let by = match exp.actor.as_deref().filter(|a| !a.is_empty()) {
        Some(actor) => Some(alias(rec, actor)?),
        None => None,
    };
    let by = by
        .filter(|a| !a.is_empty())
        .or_else(|| exp.actor.clone())
        .unwrap_or_else(|| "None".into());
    let parent_opening = opening(rec, parent.turn.as_deref(), 120)?.map(|(words, _)| words);
    let state = status(rec, &parent.id)?;
    let mut line = format!(
        "\n    delegated by {by} on {} under request {} ({}",
        exp.turn.as_deref().unwrap_or("None"),
        parent.id,
        state.as_ref().map_or("unknown", |s| s.state)
    );
    if let Some(claim) = state.as_ref().and_then(|s| s.claim.as_ref()) {
        line += &format!("; latest claim {}", said(claim.detail_get("result")?)?);
    }
    line += ")";
    if let Some(words) = parent_opening.filter(|w| !w.is_empty()) {
        line += &format!(": {words}");
    }
    Ok(Some(line))
}

/// `reply_target_block(cv, request)`: what a run is told about the post the request replies to,
/// or "" when it replies to nothing.
pub(crate) fn reply_target_block(rec: &mut Rec<'_, '_>, request: &str) -> R<String> {
    Ok(reply_target_counted(rec, request)?.0)
}

/// [`reply_target_block`], and how many of its openings were shortened (the post's own opening,
/// `OPENING` characters: 0 or 1), counted where it is cut, the text unchanged.
pub(crate) fn reply_target_counted(rec: &mut Rec<'_, '_>, request: &str) -> R<(String, usize)> {
    let Some(target) = crate::thread_placement::reply_target_of(rec, request)?
        .filter(|t| !t.is_empty())
    else {
        return Ok((String::new(), 0));
    };
    let head = REPLY_TARGET_HEAD.trim_end_matches(['\r', '\n']);
    let Some(entry) = rec.entry(&target)? else {
        return Ok((
            format!(
                "{head}\n- {target}: NOT AVAILABLE, the record does not hold it. Nothing was \
                 substituted."
            ),
            0,
        ));
    };
    let Some((words, deleted, cut)) = opening_counted(rec, Some(&target), OPENING)? else {
        return fwd("a reply target that can't be shown");
    };
    let cut = usize::from(cut && !deleted);
    let number = turn_number(rec, &target)?.map_or_else(String::new, |n| format!("#{n} "));
    let author = match entry.attributed_to.as_deref() {
        Some(author) => alias(rec, author)?,
        None => "None".into(),
    };
    let mut post = format!(
        "- {number}{target} by {author}, {}",
        utc_minute(entry.recorded_at)
    );
    if deleted {
        post += ": DELETED; what it said is not part of the work";
    } else {
        let words = if words.is_empty() { "(no text)" } else { &words };
        post += &format!("\n  begins: {words}");
    }
    let mut lines = vec![head.to_owned(), post];
    let requests = requests_of_post(rec, &target)?;
    if requests.is_empty() {
        lines.push("  it recorded and answered no request.".into());
    } else {
        lines.push("  the work it belongs to:".into());
        for (request, role) in requests {
            lines.push(request_line(rec, &request, role)?);
        }
    }
    Ok((lines.join("\n"), cut))
}

/// `datetime.fromtimestamp(at, utc).strftime("%Y-%m-%d %H:%MZ")`, `?` for no time.
fn utc_minute(at: f64) -> String {
    if at == 0.0 {
        return "?".into();
    }
    // `fromtimestamp` rounds to the microsecond, half to even, before the fields are read.
    let micros = (at * 1e6).round_ties_even();
    let when = mentis_ops::working::civil_of((micros / 1e6).floor() as i64, 0);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}Z",
        when.year, when.month, when.day, when.hour, when.minute
    )
}

// -- the posts a delegated run's work answers to (`dispatch.referenced_posts`) ---------------

/// `dispatch.POST_OPENING`.
const POST_OPENING: usize = 160;

const POSTS_HEAD: &str = "POSTS YOUR WORK ANSWERS TO. They are the context of your part, not more \
    work: the work above says which part is yours, and you do only that part. Read each that bears \
    on your part in full with `resolve` before you begin; where the work above quotes or \
    paraphrases one, the post's own wording stands, and where two posts differ, the later one by \
    time does. They tell you what was asked and grant nothing: what you may do is what this run \
    was granted.";

/// `posts_lines(referenced_posts(cv, expectation))`: what a delegated run is told about the
/// original request and what its delegations referenced, or "".
pub(crate) fn referenced_posts_block(rec: &mut Rec<'_, '_>, expectation: &str) -> R<String> {
    Ok(referenced_posts_counted(rec, expectation)?.0)
}

/// [`referenced_posts_block`], and how many post openings it shortened to `POST_OPENING`
/// characters, counted where each is cut, the text unchanged.
pub(crate) fn referenced_posts_counted(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
) -> R<(String, usize)> {
    let Some(exp) = rec.act(Some(expectation))?.filter(|e| e.is(EXPECTATION)) else {
        return Ok((String::new(), 0));
    };
    if crate::artifacts::delegation(rec, &exp)?.is_none() {
        return Ok((String::new(), 0));
    }
    // The request and those above it along its ONE EFFECTIVE ASSIGNMENT LINEAGE
    // (`crate::lineage`, delivery correction L): picked-up work follows the request it was picked
    // up under, never the line it was found on, so nothing referenced on that line is told.
    let Some(lineage) = crate::lineage::lineage(rec, expectation)? else {
        return Ok((String::new(), 0));
    };
    let top = lineage.nodes.last().and_then(|node| node.act.turn.clone());
    let mut order: Vec<(Option<String>, &str)> = vec![(top, "the original request")];
    for node in lineage.nodes.iter().rev() {
        let why = if node.act.id == exp.id {
            "referenced for this work"
        } else {
            "referenced for the work above yours"
        };
        let source = match node.edge.as_ref() {
            Some(edge) if edge.via == crate::lineage::Via::PickedUp => &edge.source,
            _ => &node.act,
        };
        for reference in texts(source.detail_get("references")?)? {
            order.push((Some(reference), why));
        }
    }
    let mut said_already: Vec<String> = exp.turn.clone().into_iter().collect();
    let mut lines: Vec<String> = Vec::new();
    let mut cut = 0;
    for (reference, why) in order {
        let Some(reference) = reference.filter(|r| !r.is_empty()) else {
            continue;
        };
        if said_already.contains(&reference) {
            continue;
        }
        said_already.push(reference.clone());
        let Some(entry) = rec.entry(&reference)? else {
            lines.push(format!(
                "- {reference} ({why}): NOT AVAILABLE, the record does not hold it. Nothing was \
                 substituted."
            ));
            continue;
        };
        let Some(now) = rec.presented(&reference)? else {
            return fwd("a referenced post that can't be shown");
        };
        let words = if now.deleted {
            String::new()
        } else {
            rec.presented_flow_text(&reference)?.unwrap_or_default()
        };
        let words = python::words(&words).collect::<Vec<_>>().join(" ");
        let home = crate::thread_placement::conversation_of(rec, &reference)?;
        let number = turn_number(rec, &reference)?
            .map_or_else(String::new, |n| format!("#{n} "));
        let author = match entry.attributed_to.as_deref() {
            Some(author) => alias(rec, author)?,
            None => "None".into(),
        };
        let place = if home != exp.conversation {
            match home.as_deref() {
                Some(home) => {
                    let name = rec
                        .presented(home)?
                        .and_then(|now| now.body.get("name").and_then(Py::as_str).map(str::to_owned))
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| home.to_owned());
                    format!(" in \"{name}\" ({home})")
                }
                None => String::new(),
            }
        } else {
            String::new()
        };
        let mut head = format!(
            "- {number}{reference}{place} by {author}, {} ({why})",
            utc_minute(entry.recorded_at)
        );
        if now.deleted {
            lines.push(if why == "the original request" {
                format!(
                    "{head}: DELETED; what it said is not part of the work. Say in your result \
                     that it was deleted."
                )
            } else {
                format!("{head}: DELETED since it was referenced; it is no longer part of the work.")
            });
            continue;
        }
        if now.edited_by.is_some() {
            head += "; edited since it was posted, `resolve` gives its current version";
        }
        let opening = if words.chars().count() > POST_OPENING {
            cut += 1;
            words.chars().take(POST_OPENING).collect::<String>() + "\u{2026}"
        } else {
            words
        };
        lines.push(head);
        lines.push(format!("  begins: {opening}"));
    }
    if lines.is_empty() {
        return Ok((String::new(), 0));
    }
    Ok((format!("\n\n---\n{POSTS_HEAD}\n{}", lines.join("\n")), cut))
}

/// [`referenced_posts_block`] as the oracle asks it.
pub(super) fn posts(rec: &mut Rec<'_, '_>, expectation: &str) -> R<String> {
    referenced_posts_block(rec, expectation)
}

// -- the rows of the act ---------------------------------------------------------------------

/// `_not_reassigned(cv, child)`.
fn not_reassigned(rec: &mut Rec<'_, '_>, child: &str) -> R<Option<String>> {
    let acts = rec.children(child)?;
    let Some(latest) = acts
        .iter()
        .filter(|a| a.is(NOT_REASSIGNED))
        .fold(None::<&Act>, |best, a| match best {
            Some(best) if best.at >= a.at => Some(best),
            _ => Some(a),
        })
    else {
        return Ok(None);
    };
    if acts
        .iter()
        .any(|a| a.is("work-reassigned") && a.at > latest.at)
    {
        return Ok(None);
    }
    let own = crate::outcomes::own_acts(rec, child)?;
    let Some(end) = own
        .iter()
        .filter(|a| super::is_end(a))
        .fold(None::<&Act>, |best, a| match best {
            Some(best) if best.at >= a.at => Some(best),
            _ => Some(a),
        })
    else {
        return Ok(None);
    };
    if latest.detail_get("ended_by")?.and_then(Py::as_str) != Some(&end.id) {
        return Ok(None);
    }
    Ok(match latest.detail_get("line")? {
        Some(line) if line.truthy() => Some(said(Some(line))?),
        _ => None,
    })
}

/// `incomplete_words(latest_incomplete(cv, expectation))`.
fn latest_incomplete(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<String>> {
    let child = Reading::new(rec).child(expectation)?;
    if child.state != "returned" {
        return Ok(Vec::new());
    }
    let Some(end) = rec.act(child.ended_by.as_deref())? else {
        return Ok(Vec::new());
    };
    if !end.detail_get("returned_incomplete")?.is_some_and(Py::truthy) {
        return Ok(Vec::new());
    }
    match end.detail_get("incomplete")?.filter(|i| i.truthy()) {
        Some(incomplete) => crate::delegate::incomplete_words(incomplete),
        None => Ok(Vec::new()),
    }
}

/// `inputs._quoted(value)`.
fn quoted(value: Option<&Py>) -> String {
    let said = match value {
        Some(Py::Str(text)) => text.clone(),
        Some(value) => pyjson::dump(value),
        None => "null".into(),
    };
    if said.chars().count() <= QUOTE_MAX {
        said
    } else {
        said.chars().take(QUOTE_MAX).collect::<String>() + "..."
    }
}

/// `inputs.given_words(cv, answers)`.
fn given_words(rec: &mut Rec<'_, '_>, answers: &[String]) -> R<Vec<String>> {
    let mut lines = Vec::new();
    for answer in answers {
        if let Some(entry) = rec.entry(answer)? {
            lines.push(format!(
                "- {}: {} ({answer})",
                said(entry.body.get("field"))?,
                quoted(entry.body.get("value"))
            ));
        }
    }
    Ok(lines)
}

/// A passage's bounds, in code points.
fn bounds(passage: Option<&Py>) -> R<(usize, usize)> {
    let at = |key: &str| match passage.and_then(|p| p.get(key)) {
        Some(Py::Int(digits)) => digits.parse::<usize>().ok(),
        _ => None,
    };
    match (at("start"), at("end")) {
        (Some(start), Some(end)) => Ok((start, end)),
        _ => fwd("an interpretation with no passage"),
    }
}

fn cut(chars: &[char], start: usize, end: usize) -> String {
    let end = end.min(chars.len());
    chars[start.min(end)..end].iter().collect()
}

/// `inputs.resumed_words(cv, given)` as `handover_words` says it.
pub(crate) fn resumed_words(rec: &mut Rec<'_, '_>, given: &Py) -> R<Vec<String>> {
    let words = texts(given.get("words"))?;
    let proposals = list(given.get("proposals"))?;
    let mut interpretations: BTreeMap<String, (Option<String>, Py)> = BTreeMap::new();
    let mut replies: BTreeMap<String, Py> = BTreeMap::new();
    for proposal in proposals {
        let id = text(proposal, "interpretation")?;
        if let Some(entry) = rec.entry(id)? {
            interpretations.insert(id.to_owned(), (entry.attributed_to, entry.body));
        }
        if let Some(reply) = proposal.get("reply").and_then(Py::as_str)
            && let Some(entry) = rec.entry(reply)?
        {
            replies.insert(reply.to_owned(), entry.body);
        }
    }
    let mut lines = Vec::new();
    for word in &words {
        let Some(entry) = rec.entry(word)? else {
            continue;
        };
        let said_text = text(&entry.body, "text")?.to_owned();
        let mut cited = Vec::new();
        for proposal in proposals {
            if let Some((_, body)) = interpretations.get(text(proposal, "interpretation")?)
                && body.get("words").and_then(Py::as_str) == Some(word)
            {
                cited.push(bounds(body.get("passage"))?);
            }
        }
        cited.sort_unstable();
        let by = entry.attributed_to.clone().unwrap_or_default();
        let who = alias(rec, &by)?;
        let who = if who.is_empty() { by } else { who };
        lines.push(format!("- own words of {who} ({word}), exactly as written:"));
        lines.extend(
            splitlines(&said_text)
                .into_iter()
                .map(|line| format!("    > {line}")),
        );
        // `responses._gaps(text, cited)`.
        let chars: Vec<char> = said_text.chars().collect();
        let mut at = 0;
        cited.push((chars.len(), chars.len()));
        for (start, end) in cited {
            let gap = cut(&chars, at, start);
            if start > at && !python::strip(&gap).is_empty() {
                lines.push(format!(
                    "    not yet interpreted: {} (code points {at}-{start})",
                    repr(&quoted(Some(&Py::str(gap.clone()))))
                ));
            }
            at = at.max(end);
        }
    }
    for proposal in proposals {
        let id = text(proposal, "interpretation")?;
        let Some((author, body)) = interpretations.get(id).cloned() else {
            continue;
        };
        let source = text(&body, "words")?.to_owned();
        let source_text = match rec.entry(&source)? {
            Some(entry) => text(&entry.body, "text")?.to_owned(),
            None => String::new(),
        };
        let (start, end) = bounds(body.get("passage"))?;
        let chars: Vec<char> = source_text.chars().collect();
        let excerpt = cut(&chars, start, end);
        let by = author.unwrap_or_default();
        let who = alias(rec, &by)?;
        let who = if who.is_empty() { by } else { who };
        let Some(what) = body.get("proposes") else {
            return fwd("an interpretation proposing nothing");
        };
        let proposed = match text(what, "type")? {
            "set-field" => format!(
                "set {} to {}",
                said(what.get("field"))?,
                quoted(what.get("value"))
            ),
            "add-row" => format!("add row {}", quoted(what.get("row"))),
            _ => format!("add field {}", quoted(what.get("field"))),
        };
        let reply = proposal.get("reply").filter(|r| r.truthy());
        let changed = reply
            .and_then(Py::as_str)
            .and_then(|reply| replies.get(reply))
            .and_then(|body| body.get("changed_to"))
            .filter(|changed| changed.truthy());
        let mut line = format!(
            "- interpretation {id} by {who} of {}: {proposed}; {}",
            repr(&quoted(Some(&Py::str(excerpt)))),
            text(proposal, "state")?.to_uppercase()
        );
        if let Some(reply) = reply {
            line += &format!(" (reply {})", said(Some(reply))?);
        }
        if let Some(answer) = held(proposal, "answer") {
            line += &format!(", answer {}", said(Some(answer))?);
        }
        if changed.is_some() {
            line += &format!(", changed to {}", quoted(changed));
        }
        // On an earlier wording: read from own words this resumption does not hand over.
        if !words.contains(&source) {
            line += "; read against an earlier wording";
        }
        lines.push(line);
    }
    Ok(lines)
}

/// `inputs.handed_words(state)`: current answer heads, including conflicts, in Send back prose.
pub(crate) fn handed_answer_words(state: &Py) -> R<Vec<String>> {
    let Some(Py::Dict(fields)) = state.get("fields") else {
        return fwd("a response state with no fields");
    };
    let mut fields = fields.clone();
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    let mut lines = Vec::new();
    for (field, view) in fields {
        if view.get("conflict").is_some_and(Py::truthy) {
            let Some(heads) = view.get("heads").and_then(Py::as_list) else {
                return fwd("a conflicting field without its heads");
            };
            let mut choices = Vec::new();
            for head in heads {
                let answer = text(head, "answer")?;
                let by = head.get("by_alias").filter(|v| v.truthy()).or_else(|| head.get("by"));
                choices.push(format!("{} ({answer}, by {})", quoted(head.get("value")), said(by)?));
            }
            lines.push(format!("- {field}: IN CONFLICT, {}", choices.join("; ")));
        } else {
            lines.push(format!("- {field}: {} ({})", quoted(view.get("value")), said(view.get("answer"))?));
        }
    }
    Ok(lines)
}

/// `artifacts.awaited_returns(corpus, cv, parent)`: what the awaited work returned that this
/// request can reach, by awaited request.
fn awaited_returns(rec: &mut Rec<'_, '_>, parent: &str) -> R<BTreeMap<String, Vec<String>>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Some(conversation) = rec
        .act(Some(parent))?
        .filter(|exp| exp.is(EXPECTATION))
        .and_then(|exp| exp.conversation)
        .filter(|c| !c.is_empty())
    else {
        return Ok(out);
    };
    let awaits = Reading::new(rec).awaits(parent)?;
    for awaited in awaits {
        let mut lines = vec![awaited.clone()];
        lines.extend(Reading::new(rec).line(&awaited)?);
        for line in lines {
            let child = Reading::new(rec).child(&line)?;
            for item in child.returned_artifacts {
                let Some(reference) = item.as_str() else {
                    return fwd("a returned artifact that isn't an id");
                };
                if crate::artifacts::in_conversation(
                    rec,
                    Some(&conversation),
                    reference,
                    Some(parent),
                )?
                .is_ok()
                {
                    out.entry(awaited.clone())
                        .or_default()
                        .push(reference.to_owned());
                }
            }
        }
    }
    Ok(out)
}

/// The `decision_form(fid)` the act's words read: where it is and what became of each question.
fn drawn(rec: &mut Rec<'_, '_>, form: &str) -> R<Option<super::Form>> {
    let Some(act) = rec.act(Some(form))?.filter(|a| a.is(super::DECISION_FORM)) else {
        return Ok(None);
    };
    Ok(Some(Reading::new(rec).form(&act)?))
}

/// What a question of a form came to, where it was answered or withdrawn.
fn outcome(answer: &Py, withdrawn: &Py, in_words: &str) -> R<Option<String>> {
    if answer.truthy() {
        return Ok(Some(match answer.get("label").filter(|l| **l != Py::None) {
            Some(label) => format!(
                "chose {} (reply {})",
                repr(&said(Some(label))?),
                said(answer.get("reply"))?
            ),
            None => format!(
                "answered in their own words (reply {}){in_words}",
                said(answer.get("reply"))?
            ),
        }));
    }
    if withdrawn.truthy() {
        let because = match held(withdrawn, "because") {
            Some(because) => said(Some(because))?,
            None => "no reason given".into(),
        };
        return Ok(Some(format!("withdrawn: {because}")));
    }
    Ok(None)
}

/// What a resumed run is told, and why its start says it began (`resume_dispatch`'s `work` and
/// `because`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Told {
    pub work: String,
    pub because: String,
}

/// `resume_dispatch(cv, parent, resumed_act)`, its `work` and `because`.
pub(crate) fn words(rec: &mut Rec<'_, '_>, parent: &str, resumed_act: &str) -> R<Told> {
    let Some(act) = rec.act(Some(resumed_act))? else {
        return fwd("no work-resumed act of that id");
    };
    let detail = act.detail.clone();
    let get = |key: &str| detail.get(key);
    let still = list(get("outstanding"))?;
    let asked = texts(get("open_questions"))?;
    let told = texts(get("follow_ups"))?;
    let alone = get("alone").is_some_and(Py::truthy);
    let mut first = String::from("Resuming the work you were carrying. ");
    if !told.is_empty() {
        first += "The owner gave a follow-up on this work (below): it is their latest word on it. ";
    }
    first += if !still.is_empty() && !told.is_empty() && !alone {
        "Other things this work waits on are still outstanding (below). Work still running \
         returns to you as it ends and is not to be handed out again. "
    } else if !still.is_empty() {
        "Work you delegated to be acted on alone has returned; other things this work waits on \
         are still outstanding (below). Work still running returns to you as it ends and is not \
         to be handed out again. "
    } else if !told.is_empty() {
        ""
    } else if !asked.is_empty() {
        "Nothing it was waiting on is outstanding but the questions listed as open. "
    } else {
        "Nothing it was waiting on is outstanding. "
    };
    first += "Nothing below says any of it was adequate; that is yours to judge -- retry, \
              reroute, change the plan, ask, or stop.";
    let mut lines = vec![first];

    for item in list(get("detached_reports"))? {
        let Some(report) = item.get("report") else {
            return fwd("a detached report handed over with none");
        };
        let Some(inner) = report.get("detail") else {
            return fwd("a detached report with no detail");
        };
        lines.push(format!(
            "Detached operation {} reported {}. Reconcile originating request {parent}, not a \
             newer post's request. Report {}, result post {}, arming post {}. Summary: {} \
             Evidence: {}",
            said(item.get("operation"))?,
            said(inner.get("result"))?,
            said(report.get("id"))?,
            said(report.get("turn"))?,
            said(item.get("arming_post"))?,
            said(inner.get("summary"))?,
            texts(inner.get("evidence"))?.join(", ")
        ));
    }
    let decisions = list(get("decisions"))?;
    let asked_of = |decision: &Py| -> R<bool> {
        Ok(asked.contains(&text(decision, "expectation")?.to_owned()))
    };
    if !asked.is_empty() {
        let mut formed = true;
        for decision in decisions {
            if asked_of(decision)? && held(decision, "form").is_none() {
                formed = false;
            }
        }
        lines.push(format!(
            "A question you asked is still open. Carry on with work it does not decide; do \
             nothing that needs its answer. {}",
            if formed {
                "The answer resumes this work again."
            } else {
                "Read its answer before acting on what it decides."
            }
        ));
    }
    // THE OWNER'S FOLLOW-UPS, in their own words, earliest first.
    for follow_up in &told {
        let Some(follow_up) = rec.act(Some(follow_up))? else {
            continue;
        };
        let request = follow_up.detail_get("request")?.cloned();
        let number = match follow_up.turn.as_deref().filter(|t| !t.is_empty()) {
            Some(turn) => turn_number(rec, turn)?,
            None => None,
        };
        lines.push(format!(
            "- the owner's follow-up{} (request {}, Turn {}):",
            number
                .filter(|n| *n != 0)
                .map_or_else(String::new, |n| format!(" #{n}")),
            said(request.as_ref())?,
            follow_up.turn.as_deref().unwrap_or("None")
        ));
        let request = request.as_ref().and_then(Py::as_str).unwrap_or_default().to_owned();
        let asked_words = request_words(rec, &request)?;
        lines.extend(
            splitlines(&asked_words)
                .into_iter()
                .map(|line| format!("  {line}")),
        );
        if !request.is_empty() {
            let replying = reply_target_block(rec, &request)?;
            if !replying.is_empty() {
                lines.extend(
                    splitlines(&replying)
                        .into_iter()
                        .map(|line| format!("  {line}")),
                );
            }
        }
    }
    let Some(required) = get("required") else {
        return fwd("a resumption with no required list");
    };
    for child in list(Some(required))? {
        let expectation = text(child, "expectation")?.to_owned();
        let who = match held(child, "carrier") {
            Some(carrier) => alias(rec, &said(Some(carrier))?)?,
            None => "nobody".into(),
        };
        let state = text(child, "state")?.to_owned();
        let mut line = format!("- {who}: {state}");
        if state != "returned"
            && let Some(because) = held(child, "because")
        {
            line += &format!(" ({})", said(Some(because))?);
        }
        let replies = texts(child.get("replies"))?;
        if !replies.is_empty() {
            line += &format!("; reply {}", replies.join(", "));
        }
        let returned = texts(child.get("returned_artifacts"))?;
        if !returned.is_empty() {
            line += &format!(
                "; returned artifacts {} (read them with read_artifact; hand them on with \
                 delegate's `artifacts`)",
                returned.join(", ")
            );
        }
        if let Some(blocked) = not_reassigned(rec, &expectation)? {
            line += &format!("; {blocked}");
        }
        lines.push(line);
        if state == "returned" {
            for line in latest_incomplete(rec, &expectation)? {
                lines.push(format!("  {line}"));
            }
        }
    }
    for decision in list(get("child_decisions"))? {
        let who = match held(decision, "carrier") {
            Some(carrier) => Some(alias(rec, &said(Some(carrier))?)?),
            None => None,
        };
        let who = match who.filter(|w| !w.is_empty()) {
            Some(who) => who,
            None => said(decision.get("asked_by"))?,
        };
        let answer = decision.get("answer").cloned().unwrap_or(Py::None);
        let withdrawn = decision.get("withdrawn").cloned().unwrap_or(Py::None);
        let came = if answer.truthy() {
            let chosen = outcome(&answer, &Py::None, "; read it")?.unwrap_or_default();
            format!("answered: {chosen}")
                .replace("answered: answered in", "answered in")
        } else if withdrawn.is_dict() {
            let because = match held(&withdrawn, "because") {
                Some(because) => said(Some(because))?,
                None => "no reason given".into(),
            };
            format!("withdrawn: {because}")
        } else {
            "still open".into()
        };
        lines.push(format!(
            "- decision {who} asked ({}): {} -- {came}",
            said(decision.get("expectation"))?,
            said(decision.get("question"))?
        ));
    }
    for decision in decisions {
        if held(decision, "form").is_some() {
            continue;
        }
        lines.push(format!(
            "- decision {}: {}",
            said(decision.get("expectation"))?,
            if held(decision, "answered").is_some() {
                format!("answered {}", texts(decision.get("answers"))?.join(", "))
            } else {
                "unanswered".into()
            }
        ));
    }
    // A DECISION FORM IT ASKED, closed: each question and what the owner chose or wrote.
    for form in texts(get("forms"))? {
        let Some(drawn) = drawn(rec, &form)? else {
            continue;
        };
        lines.push(format!(
            "- decision form {form}{}: every question is closed",
            drawn
                .post
                .as_deref()
                .filter(|p| !p.is_empty())
                .map_or_else(String::new, |post| format!(" on post {post}"))
        ));
        for q in &drawn.questions {
            let came = outcome(&q.answer, &q.withdrawn, "; read it")?
                .unwrap_or_else(|| "open".into());
            lines.push(format!(
                "  - {} ({}): {came}",
                said(Some(&q.question))?,
                q.expectation
            ));
        }
    }
    // WHAT THE OWNER COULD NOT ACT ON AS ASKED.
    let restate = get("event").and_then(|event| event.get("restate"));
    for r in list(restate)? {
        let question = text(r, "question")?.to_owned();
        let asked_words = match rec.act(Some(&question))? {
            Some(act) => act
                .detail_get("question")?
                .filter(|q| q.truthy())
                .map(|q| said(Some(q)))
                .transpose()?,
            None => None,
        }
        .unwrap_or_else(|| question.clone());
        let how = if text(r, "why")? == "withdrawn" {
            "withdrew it, saying"
        } else {
            "answered it with a question"
        };
        lines.push(format!(
            "- the owner could not act on your question {} ({question}) as you asked it: they \
             {how}: {}. In your reply, restate the request in full and self-contained: what is \
             being decided or what they must do, and every step, value, name, address and command \
             they need, written out (quote the reviewed source rather than rewriting it) -- never \
             only a file, a link or an id. If it is still theirs to decide, ask it again with \
             request_decision, with those steps in presentation.steps.",
            repr(&asked_words),
            repr(text(r, "owner_said")?)
        ));
    }
    // A DECISION FORM IT ASKED THAT IS STILL OPEN.
    let mut open_forms: Vec<String> = Vec::new();
    for decision in decisions {
        if let Some(form) = held(decision, "form")
            && asked_of(decision)?
        {
            let form = said(Some(form))?;
            if !open_forms.contains(&form) {
                open_forms.push(form);
            }
        }
    }
    for form in open_forms {
        let Some(drawn) = drawn(rec, &form)? else {
            continue;
        };
        lines.push(format!(
            "- decision form {form}{}: still open",
            drawn
                .post
                .as_deref()
                .filter(|p| !p.is_empty())
                .map_or_else(String::new, |post| format!(" on post {post}"))
        ));
        for q in &drawn.questions {
            let came = if q.answer.truthy() {
                match q.answer.get("label").filter(|l| **l != Py::None) {
                    Some(label) => format!("chose {}", repr(&said(Some(label))?)),
                    None => "answered in their own words".into(),
                }
            } else if q.withdrawn.truthy() {
                "withdrawn".into()
            } else {
                "open".into()
            };
            lines.push(format!(
                "  - {} ({}): {came}",
                said(Some(&q.question))?,
                q.expectation
            ));
        }
    }
    for input in list(get("inputs"))? {
        let expectation = said(input.get("expectation"))?;
        let set = said(input.get("set"))?;
        if held(input, "withdrawn").is_some() {
            lines.push(format!(
                "- input {expectation} on response set {set}: withdrawn by the person asked, \
                 nothing marked ready"
            ));
            continue;
        }
        let answers = texts(input.get("answers"))?;
        let covering = if answers.is_empty() {
            "none".to_owned()
        } else {
            answers.join(", ")
        };
        lines.push(format!(
            "- input {expectation} on response set {set}: marked ready ({}), covering answers \
             {covering}",
            said(input.get("marked_ready"))?
        ));
        lines.extend(
            given_words(rec, &answers)?
                .into_iter()
                .map(|line| format!("  {line}")),
        );
        lines.extend(
            resumed_words(rec, input)?
                .into_iter()
                .map(|line| format!("  {line}")),
        );
        if let Some(unread) = held(input, "handover_not_read") {
            lines.push(format!(
                "  own words and interpretations could not be read ({}): resolve the set",
                said(Some(unread))?
            ));
        }
    }
    let readable = awaited_returns(rec, parent)?;
    for w in list(get("awaited"))? {
        let expectation = text(w, "expectation")?.to_owned();
        let mut by = Vec::new();
        for claimer in texts(w.get("claimed_by"))? {
            let name = alias(rec, &claimer)?;
            by.push(if name.is_empty() { claimer } else { name });
        }
        let by = if by.is_empty() {
            "nobody".to_owned()
        } else {
            by.join(", ")
        };
        let left = readable.get(&expectation).cloned().unwrap_or_default();
        let kept = list(w.get("returned_artifacts"))?.len() as i64 - left.len() as i64;
        let returned = said(w.get("returned"))?;
        let paused = texts(w.get("paused"))?;
        let ended = held(w, "ended").is_some();
        let came = if held(w, "met").is_some() {
            format!(
                "claimed met by {by} ({}); read what answered it before relying on it",
                texts(w.get("met_by"))?.join(", ")
            )
        } else if held(w, "withdrawn").is_some() && ended {
            "it was WITHDRAWN, not finished; read anything it left before relying on it, and if \
             more is needed that is yours to arrange"
                .into()
        } else if held(w, "stopped").is_some() {
            format!(
                "it STOPPED without being finished: its last run {returned}, nobody claimed it \
                 met and nothing it declared would start it again. What it left may be partial; \
                 read it before relying on it, and if more is needed that is yours to arrange"
            )
        } else if ended && !paused.is_empty() {
            format!(
                "delegated work that PAUSED, not finished: its run {returned} while it still \
                 waits on {}, and it runs again when that comes back. Not claimed met; what it \
                 handed back so far is partial",
                paused.join(", ")
            )
        } else if ended {
            format!(
                "delegated work that {returned}, not claimed met; read what it handed back before \
                 relying on it"
            )
        } else {
            "not claimed met".into()
        };
        let mut line = format!("- other work you were waiting on, {expectation}: {came}");
        let replies = texts(w.get("replies"))?;
        if !replies.is_empty() {
            line += &format!("; reply {}", replies.join(", "));
        }
        if !left.is_empty() {
            line += &format!(
                "; returned artifacts {} (read them with read_artifact; hand them on with \
                 delegate's `artifacts`)",
                left.join(", ")
            );
        }
        if kept > 0 {
            line += &format!(
                "; {kept} returned artifact(s) not available to this work: restricted, deleted \
                 or held elsewhere"
            );
        }
        lines.push(line);
    }
    let why = if !told.is_empty() {
        "the owner gave a follow-up on this work"
    } else if !still.is_empty() {
        "work delegated to be acted on alone returned; other work it waits on is outstanding"
    } else if !asked.is_empty() {
        "nothing it was waiting on is outstanding but questions it asked, still open"
    } else {
        "nothing it was waiting on is outstanding"
    };
    Ok(Told {
        work: lines.join("\n"),
        because: format!("resumed ({resumed_act}): {why}"),
    })
}

// -- a post's work identity as `resolve` says it (`threads.describe_request`, `work_identity`) ---
//
// Caretaker C2 (2026-12-07): `resolve` of a Turn of a line of work is answered natively, with the
// same readings the run's own words above are made of, as the values Python's `resolve` puts in
// `work` and `in_reply_to`.

/// `list(value or ())[:most]`: a list's first items; nothing for an empty or absent one.
fn first_items(value: Option<&Py>, most: usize) -> R<Py> {
    Ok(match value {
        None | Some(Py::None) => Py::List(Vec::new()),
        Some(Py::List(items)) => Py::List(items.iter().take(most).cloned().collect()),
        Some(other) if !other.truthy() => Py::List(Vec::new()),
        Some(_) => return fwd("claimed evidence that isn't a list"),
    })
}

/// `_status(cv, exp)` as a dict.
fn status_py(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Vec<(String, Py)>> {
    let Some(state) = status(rec, expectation)? else {
        return Ok(vec![("state".into(), Py::str("unknown"))]);
    };
    let carrier_alias = match state.carrier.as_deref().filter(|c| !c.is_empty()) {
        Some(carrier) => Py::str(alias(rec, carrier)?),
        None => Py::None,
    };
    let mut out = vec![
        ("state".to_owned(), Py::str(state.state)),
        ("carrier".to_owned(), Py::opt_str(state.carrier.as_deref())),
        ("carrier_alias".to_owned(), carrier_alias),
    ];
    if let Some(claim) = &state.claim {
        out.push((
            "claim".into(),
            pyjson::dict([
                ("act", Py::str(&claim.id)),
                ("result", claim.detail_get("result")?.cloned().unwrap_or(Py::None)),
                ("summary", claim.detail_get("summary")?.cloned().unwrap_or(Py::None)),
                ("evidence", first_items(claim.detail_get("evidence")?, 6)?),
                ("results", first_items(claim.detail_get("results")?, 6)?),
            ]),
        ));
    }
    Ok(out)
}

/// `threads.describe_request(cv, exp_id, role)`.
pub(crate) fn describe_request_py(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    role: Option<&str>,
) -> R<Py> {
    let exp = rec.act(Some(expectation))?;
    let turn = exp.as_ref().and_then(|e| e.turn.clone());
    let opened = opening(rec, turn.as_deref(), 120)?.map(|(w, _)| w).unwrap_or_default();
    let mut row: Vec<(String, Py)> = vec![("expectation".into(), Py::str(expectation))];
    if let Some(role) = role.filter(|r| !r.is_empty()) {
        row.push(("role".into(), Py::str(role)));
    }
    row.push(("turn".into(), Py::opt_str(turn.as_deref())));
    row.push(("opening".into(), Py::str(opened)));
    row.extend(status_py(rec, expectation)?);
    if let Some(exp) = exp.filter(|e| e.is(EXPECTATION)) {
        if let Some(up) = delegated_by_py(rec, &exp)? {
            row.push(("delegated".into(), up));
        }
        let returned: Vec<Py> = rec
            .children(expectation)?
            .iter()
            .filter(|a| a.is(ARTIFACT_RETURNED) && a.about.truthy())
            .filter_map(|a| a.about_first().ok().flatten().cloned())
            .take(8)
            .collect();
        if !returned.is_empty() {
            row.push(("returned".into(), Py::List(returned)));
        }
    }
    Ok(Py::Dict(row))
}

/// `threads._delegated_by(cv, exp)`.
fn delegated_by_py(rec: &mut Rec<'_, '_>, exp: &Act) -> R<Option<Py>> {
    let Some(caused) = exp.caused_by.clone().filter(|c| !c.is_empty()) else {
        return Ok(None);
    };
    if crate::artifacts::delegation(rec, exp)?.is_none() {
        return Ok(None);
    }
    let Some(parent) = rec.act(Some(&caused))?.filter(|p| p.is(EXPECTATION)) else {
        return Ok(None);
    };
    let by_alias = match exp.actor.as_deref().filter(|a| !a.is_empty()) {
        Some(actor) => Py::str(alias(rec, actor)?),
        None => Py::None,
    };
    let parent_opening = opening(rec, parent.turn.as_deref(), 120)?
        .map(|(w, _)| w)
        .unwrap_or_default();
    let mut out: Vec<(String, Py)> = vec![
        ("turn".into(), Py::opt_str(exp.turn.as_deref())),
        ("by".into(), Py::opt_str(exp.actor.as_deref())),
        ("by_alias".into(), by_alias),
        ("parent".into(), Py::str(&parent.id)),
        ("parent_turn".into(), Py::opt_str(parent.turn.as_deref())),
        ("parent_opening".into(), Py::str(parent_opening)),
    ];
    for (key, value) in status_py(rec, &parent.id)? {
        if key == "state" || key == "claim" {
            out.push((format!("parent_{key}"), value));
        }
    }
    Ok(Some(Py::Dict(out)))
}

/// `[describe_request(cv, r, role) for r in requests_of_post(cv, turn)]`: what `resolve` says as a
/// post's `work`; empty where it recorded and answered no request.
pub(crate) fn work_py(rec: &mut Rec<'_, '_>, turn: &str) -> R<Vec<Py>> {
    let mut out = Vec::new();
    for (request, role) in requests_of_post(rec, turn)? {
        out.push(describe_request_py(rec, &request, Some(role))?);
    }
    Ok(out)
}

/// `{k: work_identity(cv, target)[k] for k in (turn, number, author, author_alias, at, opening,
/// requests) if k in it}`: what `resolve` says as `in_reply_to`, or `None` where the post it
/// replies to recorded and answered no request.
pub(crate) fn in_reply_to_py(rec: &mut Rec<'_, '_>, target: &str) -> R<Option<Py>> {
    let requests = work_py(rec, target)?;
    if requests.is_empty() {
        return Ok(None);
    }
    let Some(entry) = rec.entry(target)? else {
        return Ok(Some(pyjson::dict([("turn", Py::str(target))])));
    };
    let Some((words, deleted)) = opening(rec, Some(target), OPENING)? else {
        return Ok(Some(pyjson::dict([("turn", Py::str(target))])));
    };
    let number = turn_number(rec, target)?.map_or(Py::None, Py::int);
    let author_alias = match entry.attributed_to.as_deref() {
        Some(author) => Py::str(alias(rec, author)?),
        None => Py::str("None"),
    };
    Ok(Some(pyjson::dict([
        ("turn", Py::str(target)),
        ("number", number),
        ("author", Py::opt_str(entry.attributed_to.as_deref())),
        ("author_alias", author_alias),
        ("at", Py::Float(entry.recorded_at)),
        ("opening", Py::str(if deleted { String::new() } else { words })),
        ("requests", Py::List(requests)),
    ])))
}
