//! `operational.reconsider_after` / `offer_reconsideration` at a native run's end: a run ending
//! is when a trunk can become finished, and the owner is then asked, once, in one ordinary
//! decision, about every finding discovered under it that is still deferred. Nothing runs because
//! of it.

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{WriteError, Writer};

use crate::artifacts::{Act, R, Rec, Stop, is_finding};

const EXPECTATION: &str = "expectation-recorded";
const MET: &str = "expectation-met";
const DISCOVERED: &str = "work-discovered";
const OFFERED: &str = "reconsideration-offered";
/// How much of a finding is shown in the post that asks, on its own row, and in a label.
const STATEMENT: usize = 600;
const ROW: usize = 240;
const IN_A_LABEL: usize = 120;

/// The chain up from `start` to the act that began the work, a finding being the root of its own
/// trunk (`trunk_of`): the root, and whether it is a finding.
fn root_of(rec: &mut Rec<'_, '_>, start: &str) -> R<Option<(Act, bool)>> {
    let mut seen: Vec<String> = Vec::new();
    let mut root = None;
    let mut current = Some(start.to_owned());
    while let Some(id) = current.filter(|id| !id.is_empty() && !seen.contains(id)) {
        let Some(act) = rec.act(Some(&id))? else {
            break;
        };
        seen.push(id);
        let finding = act.is(EXPECTATION) && is_finding(rec, &act)?;
        current = act.caused_by.clone();
        root = Some((act, finding));
        if finding {
            break;
        }
    }
    Ok(root)
}

fn last_met(rec: &mut Rec<'_, '_>, expectation: &str) -> R<Option<String>> {
    Ok(crate::outcomes::own_acts(rec, expectation)?
        .into_iter()
        .rfind(|act| act.is(MET))
        .map(|act| act.id))
}

/// Every finding discovered under this trunk, and of them those nothing has followed
/// (`trunk_findings`, findings only).
fn trunk_findings(rec: &mut Rec<'_, '_>, turn: &str) -> R<(Vec<String>, Vec<String>)> {
    let mut stack: Vec<Act> = Vec::new();
    for act in rec.on_turn(turn)? {
        if act.caused_by.as_deref().is_none_or(str::is_empty)
            || (act.is(EXPECTATION) && is_finding(rec, &act)?)
        {
            stack.push(act);
        }
    }
    let mut seen: Vec<String> = stack.iter().map(|act| act.id.clone()).collect();
    let mut found = Vec::new();
    while let Some(top) = stack.pop() {
        for child in rec.children(&top.id)? {
            if seen.contains(&child.id) {
                continue;
            }
            seen.push(child.id.clone());
            if child.is(EXPECTATION) && is_finding(rec, &child)? {
                found.push(child.id.clone());
                continue;
            }
            stack.push(child);
        }
    }
    let mut open = Vec::new();
    for finding in &found {
        if !rec.children(finding)?.is_empty() {
            continue;
        }
        let Some(turn) = rec.act(Some(finding))?.and_then(|act| act.turn) else {
            continue;
        };
        for act in rec.on_turn(&turn)? {
            if act.is(DISCOVERED) && act.about_has(finding)? {
                open.push(finding.clone());
                break;
            }
        }
    }
    Ok((found, open))
}

/// Whether the finding is already in an offer nobody has answered or withdrawn.
fn pending(rec: &mut Rec<'_, '_>, finding: &str) -> R<bool> {
    for offer in crate::session_work::offers_naming(rec, finding)? {
        let named = offer
            .detail_get("findings")?
            .and_then(Py::as_list)
            .is_some_and(|findings| findings.iter().any(|f| f.as_str() == Some(finding)));
        let decision = offer
            .detail_get("decision_expectation")?
            .and_then(Py::as_str)
            .map(str::to_owned);
        let Some(decision) = decision.filter(|_| named) else {
            continue;
        };
        let Some(asked_of) = rec.act(Some(&decision))?.and_then(|act| {
            act.about_first()
                .ok()
                .flatten()
                .and_then(Py::as_str)
                .map(str::to_owned)
        }) else {
            return Ok(true);
        };
        let mut closed = false;
        for act in rec.children(&decision)? {
            if act.is(MET)
                && act.actor.as_deref() == Some(asked_of.as_str())
                && (act.detail_get("selections")?.is_some()
                    || act.detail_get("withdrawn")?.is_some_and(Py::truthy))
            {
                closed = true;
            }
        }
        if !closed {
            return Ok(true);
        }
    }
    Ok(false)
}

fn one_line(text: &str) -> String {
    text.split(space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// What a finding is: the words of its Turn, else its reason (`finding_words`).
pub(crate) fn words_of(rec: &mut Rec<'_, '_>, finding: &Act) -> R<Option<String>> {
    let mut words = String::new();
    if let Some(turn) = finding.turn.as_deref()
        && let Some(entry) = rec.entry(turn)?
    {
        words = entry
            .body
            .get("parts")
            .and_then(Py::as_list)
            .unwrap_or_default()
            .iter()
            .filter(|part| part.get("type").and_then(Py::as_str) == Some("text"))
            .map(|part| part.get("text").and_then(Py::as_str).unwrap_or(""))
            .collect::<Vec<_>>()
            .join(" ")
            .trim_matches(space)
            .to_owned();
    }
    Ok(Some(words)
        .filter(|words| !words.is_empty())
        .or_else(|| finding.because.clone().filter(|why| !why.is_empty())))
}

/// A finding's words on one line, cut at a word with an ellipsis (`_label`).
fn label(words: Option<&str>, fallback: &str, limit: usize) -> String {
    let said = one_line(words.filter(|w| !w.is_empty()).unwrap_or(fallback));
    if said.chars().count() <= limit {
        return said;
    }
    let head: String = said.chars().take(limit - 1).collect();
    let cut = match head.rsplit_once(' ') {
        Some((before, _)) if !before.is_empty() => before,
        _ => head.as_str(),
    };
    format!("{}…", cut.trim_end_matches([' ', ',', ';', ':', '(']))
}

fn texts(items: &[String]) -> Py {
    Py::List(items.iter().map(Py::str).collect())
}

/// The alternatives, each carrying what it selects as data (`_options`).
fn options(findings: &[String], labels: &[String], rows: &[String], whys: &[Option<String>]) -> Py {
    let every = |choice: &str| {
        Py::Dict(
            findings
                .iter()
                .map(|finding| (finding.clone(), Py::str(choice)))
                .collect(),
        )
    };
    let option = |label: String, consequence: &str, choice: &str| {
        pyjson::dict([
            ("label", Py::str(label)),
            ("consequence", Py::str(consequence)),
            ("selections", every(choice)),
        ])
    };
    let pursue = "becomes its own piece of work, assigned and started for you; where it was found stays recorded";
    if let [one] = labels {
        return Py::List(vec![
            option(format!("Pursue: {one}"), pursue, "pursue"),
            option(
                format!("Keep deferred: {one}"),
                "stays recorded and unassigned; nothing runs",
                "defer",
            ),
            option(
                format!("Dismiss: {one}"),
                "kept in the record as dismissed; it can no longer be picked up",
                "dismiss",
            ),
        ]);
    }
    let each = findings
        .iter()
        .zip(rows.iter().zip(whys))
        .map(|(finding, (row, why))| {
            let mut held = pyjson::dict([("ref", Py::str(finding)), ("label", Py::str(row))]);
            if let Some(why) = why {
                held.set("why", Py::str(why));
            }
            held
        })
        .collect();
    Py::List(vec![
        option("Pursue all findings".into(), pursue, "pursue"),
        option(
            "Keep all deferred".into(),
            "they stay recorded and unassigned; nothing runs",
            "defer",
        ),
        option(
            "Dismiss all findings".into(),
            "kept in the record as dismissed",
            "dismiss",
        ),
        pyjson::dict([
            ("label", Py::str("Decide each finding")),
            (
                "consequence",
                Py::str("pursue, keep deferred or dismiss each one"),
            ),
            ("per_finding", Py::Bool(true)),
            ("findings", Py::List(each)),
        ]),
    ])
}

/// Whose work a trunk is: whoever asked for it, through the work its finding was found under.
fn owner_of(rec: &mut Rec<'_, '_>, trunk: &Act) -> R<Option<String>> {
    let mut current = trunk.clone();
    let mut seen: Vec<String> = Vec::new();
    while !seen.contains(&current.id) {
        seen.push(current.id.clone());
        let under = match root_of(rec, &current.id)? {
            Some((root, true)) => root.caused_by,
            _ => None,
        };
        let Some(under) = under.filter(|under| !under.is_empty()) else {
            break;
        };
        match root_of(rec, &under)? {
            Some((up, _)) if up.is(EXPECTATION) => current = up,
            _ => break,
        }
    }
    Ok(current.actor)
}

/// What `reconsider_after` finds for a finished trunk: the offer of this completion.
pub(crate) enum Offer {
    /// Written now: the `reconsideration-offered` act and the decision it asks.
    Written { act: String, decision: String },
    /// This completion's offer was already written: its act, the latest.
    Held { act: String },
}

impl Offer {
    /// The `reconsideration-offered` act.
    pub(crate) fn act(&self) -> &str {
        match self {
            Offer::Written { act, .. } | Offer::Held { act } => act,
        }
    }
}

pub(crate) fn offer(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Option<Offer>> {
    let Some(turn) = root_of(rec, expectation)?
        .and_then(|(root, _)| root.turn)
        .filter(|turn| !turn.is_empty())
    else {
        return Ok(None);
    };
    // `trunk_state(...)["complete"]`: every request on the Turn claimed met, and waiting on
    // nothing it declared.
    let requests: Vec<Act> = rec
        .on_turn(&turn)?
        .into_iter()
        .filter(|act| act.is(EXPECTATION))
        .collect();
    let Some(trunk) = requests.first().cloned() else {
        return Ok(None);
    };
    for request in &requests {
        if last_met(rec, &request.id)?.is_none() || crate::resumption::is_waiting(rec, &request.id)?
        {
            return Ok(None);
        }
    }
    let Some(met) = last_met(rec, &trunk.id)? else {
        return Ok(None);
    };
    let (found, open) = trunk_findings(rec, &turn)?;
    // Once per completion: an offer of this one is already written, and is what is answered.
    let mut held: Option<(i64, String)> = None;
    for finding in &found {
        for offered in crate::session_work::offers_naming(rec, finding)? {
            if offered.detail_get("completion")?.and_then(Py::as_str) == Some(met.as_str())
                && held.as_ref().is_none_or(|(seq, _)| offered.seq > *seq)
            {
                held = Some((offered.seq, offered.id.clone()));
            }
        }
    }
    if let Some((_, act)) = held {
        return Ok(Some(Offer::Held { act }));
    }
    // A finding in an unanswered offer is not asked again, and a deferral or dismissal the owner
    // decided stands.
    let mut findings = Vec::new();
    for finding in open {
        if pending(rec, &finding)? {
            continue;
        }
        let decided = crate::session_work::owner_decided(rec, &finding)?;
        if !matches!(decided, Some("kept deferred" | "dismissed")) {
            findings.push(finding);
        }
    }
    if findings.is_empty() {
        return Ok(None);
    }
    let (Some(conversation), Some(owner)) = (trunk.conversation.clone(), owner_of(rec, &trunk)?)
    else {
        return Ok(None);
    };
    let carrier = crate::session_work::assigned_carrier(rec, &trunk)?
        .0
        .filter(|carrier| !carrier.is_empty());
    let Some(by) = carrier.or_else(|| trunk.actor.clone()) else {
        return Ok(None);
    };
    let mut words = Vec::new();
    let mut whys = Vec::new();
    for finding in &findings {
        let act = rec.act(Some(finding))?;
        let said = match act.as_ref() {
            Some(act) => words_of(rec, act)?,
            None => None,
        };
        // Why it was set aside, where that says more than the statement itself.
        let why = one_line(
            act.as_ref()
                .and_then(|act| act.because.as_deref())
                .unwrap_or(""),
        );
        let same = one_line(said.as_deref().unwrap_or(""));
        whys.push(Some(why).filter(|why| !why.is_empty() && *why != same));
        words.push(said);
    }
    let question = if findings.len() == 1 {
        "Finished. One thing found along the way was set aside, and nothing has been started on it"
            .to_owned()
    } else {
        format!(
            "Finished. {} things found along the way were set aside, and nothing has been started on them",
            findings.len()
        )
    };
    let question = format!(
        "{question}. Your choice for each: pursue (it becomes its own piece of work, assigned and started for you), keep deferred (it stays recorded and nothing runs) or dismiss (it is kept in the record as dismissed)."
    );
    let mut lines = vec![question];
    for (n, ((finding, said), why)) in findings.iter().zip(&words).zip(&whys).enumerate() {
        lines.push(String::new());
        lines.push(format!(
            "{}. {}",
            n + 1,
            label(said.as_deref(), finding, STATEMENT)
        ));
        if let Some(why) = why {
            lines.push(format!(
                "   Why it was set aside: {}",
                label(Some(why), "", STATEMENT)
            ));
        }
    }
    let part = pyjson::dict([
        ("type", Py::str("text")),
        ("text", Py::str(lines.join("\n"))),
    ]);
    let asked = crate::turns::say_at(
        rec,
        now,
        new_id,
        &conversation,
        &by,
        vec![part],
        Some(&turn),
        &None,
        vec![Py::str(&owner)],
        false,
    )?;
    let labels: Vec<String> = findings
        .iter()
        .zip(&words)
        .map(|(finding, said)| label(said.as_deref(), finding, IN_A_LABEL))
        .collect();
    let rows: Vec<String> = findings
        .iter()
        .zip(&words)
        .map(|(finding, said)| label(said.as_deref(), finding, ROW))
        .collect();
    let row_whys: Vec<Option<String>> = whys
        .iter()
        .map(|why| why.as_deref().map(|why| label(Some(why), "", ROW)))
        .collect();
    let one = if findings.len() == 1 {
        "What should happen to the one thing found along the way?".to_owned()
    } else {
        format!(
            "What should happen to the {} things found along the way?",
            findings.len()
        )
    };
    let decision = crate::turns::act_at(
        rec,
        now,
        new_id,
        &by,
        EXPECTATION,
        Some(&conversation),
        Some(&asked),
        None,
        Py::str("what to do with work found along the way"),
        Some(&met),
        vec![Py::str(&owner)],
        pyjson::dict([
            ("options", options(&findings, &labels, &rows, &row_whys)),
            ("question", Py::str(one)),
            (
                "reconsideration",
                pyjson::dict([
                    ("originating_turn", Py::str(&turn)),
                    ("findings", texts(&findings)),
                ]),
            ),
            ("expects", Py::str("decision")),
        ]),
    )?;
    let mut about = vec![Py::str(&decision)];
    about.extend(findings.iter().map(Py::str));
    let act = crate::turns::act_at(
        rec,
        now,
        new_id,
        &by,
        OFFERED,
        Some(&conversation),
        Some(&asked),
        None,
        Py::None,
        Some(&decision),
        about,
        pyjson::dict([
            ("originating_turn", Py::str(&turn)),
            ("decision_expectation", Py::str(&decision)),
            ("findings", texts(&findings)),
            ("completion", Py::str(&met)),
        ]),
    )?;
    Ok(Some(Offer::Written { act, decision }))
}

/// A run of `expectation` ended: offer its trunk's findings, if it is done. One transaction, so a
/// retry or two runs ending together write one offer. Returns the decision written, if any.
pub fn after_run(
    writer: &Writer,
    root: &std::path::Path,
    expectation: &str,
    now: f64,
    new_id: impl FnMut(&str) -> String + Send + 'static,
) -> Result<Option<String>, String> {
    let (root, expectation) = (root.to_path_buf(), expectation.to_owned());
    let mut new_id = new_id;
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            match offer(&mut rec, &expectation, now, &mut new_id) {
                Ok(Some(Offer::Written { decision, .. })) => Ok(Some(decision)),
                Ok(_) => Ok(None),
                Err(Stop::Write(error)) => Err(error),
                Err(Stop::Forward(why)) => Err(WriteError::Refused { detail: why.into() }),
            }
        })
        .map_err(|error| {
            format!("the findings under finished work were not offered to the owner: {error}")
        })
}
