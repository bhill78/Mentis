//! What Mentis does with the answer post of a run that has ended
//! (`dispatch`'s completion path): decision forms the run asked with no post go on it
//! (`attach_pending_forms`); for the reply this boundary wrote, its Markdown is checked
//! (`render_check.of_turn`), a choice for the owner written into it instead of asked is asked
//! (`web/prose_decisions.raise_from_reply`), and both are said on the end act (`rendering`).
//!
//! None of it can lose the reply or the run's end: each step is its own writer transaction, and
//! one that fails is said where Python says it, or logged.

use mentis_ops::choices::{self, Question};
use mentis_ops::render_report;
use mentis_ops::window::Window;
use mentis_record::pyjson::{self, Py};
use mentis_record::write::{ActRecord, WriteError, Writer};

use crate::artifacts::{InTxn, R, Rec, Stop};
use crate::turns::{DECISION_FORM, EXPECTATION, act_at, owner};

/// Whom a post was addressed to after it was written (`idx_operational_turn`).
const ADDRESSED_LATER: &str = "SELECT json_extract(about, '$[0]') FROM operational WHERE turn = ?1      AND +act = 'turn-addressed'";

/// The statements this module adds to the door's plan guard: `respond` asks a written choice in
/// its writer job.
pub const STATEMENTS: [&str; 1] = [ADDRESSED_LATER];

const DECISION_REQUESTED: &str = "decision-requested";
const FORM_BECAUSE: &str = "choices written in the reply instead of asked";
/// `worker.DECISION_QUESTIONS_MAX`.
pub(crate) const QUESTIONS_MAX: usize = 20;

/// A clock for the acts written here, each after the last.
type Clock = fn() -> f64;
type Ids = fn(&str) -> String;

/// `dispatch._attach_answer_forms`: every decision form this run asked with no post goes on its
/// answer post. A failure is returned as the end act records it (`pending_forms_unattached`).
pub fn attach_forms(
    writer: &Writer,
    start: &ActRecord,
    reply: &str,
    now: Clock,
    new_id: Ids,
) -> Option<Py> {
    let execution = start.execution.clone().unwrap_or_default();
    let actor = start.actor.clone();
    let turn = reply.to_owned();
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, std::path::Path::new(""));
            let mut ids = new_id;
            crate::turns::attach_pending_forms(&mut rec, now(), &mut ids, &execution, &turn, &actor)
                .map(|_| ())
                .map_err(refused)
        })
        .err()
        .map(|error| {
            pyjson::dict([
                ("reply_turn", Py::str(reply)),
                ("why", Py::Str(error.to_string())),
            ])
        })
}

/// The `rendering` of the reply this boundary wrote, after asking any choice written into it.
pub fn check(
    writer: &Writer,
    window: &Window,
    start: &ActRecord,
    reply: &str,
    text: &str,
    now: Clock,
    new_id: Ids,
) -> Py {
    let report = render_report::check_of_text(text, window);
    let (execution, root) = (
        start.execution.clone().unwrap_or_default(),
        window.root().to_path_buf(),
    );
    // WHAT IS ASKED ONLY OF THE RECORD, in one transaction: the timer warnings and whether this
    // run has asked a decision of its own.
    let read = {
        let (execution, root, report) = (execution.clone(), root.clone(), report.clone());
        writer.run(move |tx| {
            let report = {
                let mut scope = InTxn { tx: &mut *tx, n: 0 };
                render_report::about_of_written(report, &mut scope)
            };
            let mut rec = Rec::new(tx, &root);
            let raised = raised_decision(&mut rec, &execution).map_err(refused)?;
            Ok((report, raised))
        })
    };
    let (mut report, raised) = read.unwrap_or_else(|error| {
        eprintln!("the native reply's check read nothing of the record: {error}");
        (report, false)
    });
    if let Some(words) = render_report::said_of_posted(&report) {
        report.set("note", Py::Str(words));
    }
    let asked = if raised {
        None
    } else {
        raise(writer, root, start, reply, text, now, new_id).unwrap_or_else(|error| {
            eprintln!("the choice written in the native reply was not asked: {error}");
            None
        })
    };
    // Asking it made this run one that raised a decision: `asked` then says which.
    render_report::with_choices(report, text, raised, asked.as_deref())
}

pub(crate) fn raised_decision(rec: &mut Rec<'_, '_>, execution: &str) -> R<bool> {
    Ok(!execution.is_empty()
        && rec
            .of_execution(execution)?
            .iter()
            .any(|a| a.is(DECISION_REQUESTED)))
}

/// `prose_decisions.raise_from_reply`: the owner's choices written in `reply`, as one decision
/// form on it, or nothing where there is none to ask or it may not be asked there.
fn raise(
    writer: &Writer,
    root: std::path::PathBuf,
    start: &ActRecord,
    reply: &str,
    text: &str,
    now: Clock,
    new_id: Ids,
) -> Result<Option<String>, WriteError> {
    let Ok(questions) = choices::questions_in(&[text]) else {
        return Ok(None);
    };
    if questions.is_empty() || questions.len() > QUESTIONS_MAX {
        return Ok(None);
    }
    let start = start.clone();
    let reply = reply.to_owned();
    writer.run(move |tx| {
        let mut rec = Rec::new(tx, &root);
        let (mut at, mut ids) = (now, new_id);
        write_form(&mut rec, &start, &reply, &questions, &mut at, &mut ids).map_err(refused)
    })
}

/// `worker._write_decision_form` as the prose path calls it: on the reply, never folded.
/// `start` says who asks, for which request and in which execution: a run's start act, or
/// `respond`'s grant.
pub(crate) fn write_form(
    rec: &mut Rec<'_, '_>,
    start: &ActRecord,
    reply: &str,
    questions: &[Question],
    now: &mut dyn FnMut() -> f64,
    ids: &mut dyn FnMut(&str) -> String,
) -> R<Option<String>> {
    let actor = start.actor.clone();
    let Some(parent) = start.caused_by.clone().filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    if start.execution.as_deref().is_none_or(str::is_empty) {
        return Ok(None);
    }
    let requested_by = rec
        .expectation(Some(&parent))?
        .and_then(|request| request.actor);
    // ONLY THE OWNER'S CHOICES: the work was asked for by them, or the reply is addressed to them.
    let Some(owner) = owner(rec)? else {
        return Ok(None);
    };
    if requested_by.as_deref() != Some(owner.as_str()) && !addressed_to(rec, reply, &owner)? {
        return Ok(None);
    }
    let Some(conversation) = crate::thread_placement::conversation_of(rec, reply)? else {
        return Ok(None);
    };
    if crate::thread_placement::placement_refusal(
        rec,
        &parent,
        reply,
        Some(&actor),
        "put a decision form there",
    )?
    .is_some()
    {
        return Ok(None);
    }
    let run = (start.execution.clone(), start.runtime.clone());
    let asked_by = Py::opt_str(requested_by.as_deref());
    let form = act_at(
        rec,
        now(),
        &mut *ids,
        &actor,
        DECISION_FORM,
        Some(&conversation),
        Some(reply),
        Some((&run.0, &run.1)),
        Py::str(FORM_BECAUSE),
        Some(&parent),
        Vec::new(),
        pyjson::dict([
            ("questions", Py::int(questions.len())),
            ("on", Py::str(reply)),
            ("requester", asked_by.clone()),
            ("from_prose", Py::Bool(true)),
        ]),
    )?;
    let mut expectations = Vec::new();
    for (index, question) in questions.iter().enumerate() {
        let mut detail = Py::Dict(Vec::new());
        if !question.options.is_empty() {
            detail.set(
                "options",
                Py::List(
                    question
                        .options
                        .iter()
                        .map(|label| pyjson::dict([("label", Py::str(label))]))
                        .collect(),
                ),
            );
        }
        detail.set("form", Py::str(&form));
        detail.set("index", Py::int(index));
        detail.set("question", Py::str(&question.question));
        detail.set("requester", asked_by.clone());
        detail.set("expects", Py::str("decision"));
        expectations.push(act_at(
            rec,
            now(),
            &mut *ids,
            &actor,
            EXPECTATION,
            Some(&conversation),
            Some(reply),
            None,
            Py::str(question.because),
            Some(&parent),
            vec![Py::str(&owner)],
            detail,
        )?);
    }
    let mut about: Vec<Py> = expectations.iter().map(Py::str).collect();
    about.push(Py::str(&form));
    act_at(
        rec,
        now(),
        &mut *ids,
        &actor,
        DECISION_REQUESTED,
        Some(&conversation),
        Some(reply),
        Some((&run.0, &run.1)),
        Py::None,
        Some(&parent),
        about,
        pyjson::dict([("form", Py::str(&form))]),
    )?;
    Ok(Some(form))
}

/// `participant in cv.addressees_of(turn)["all"]`: as written, or added since.
fn addressed_to(rec: &mut Rec<'_, '_>, turn: &str, participant: &str) -> R<bool> {
    let written = rec.entry(turn)?.is_some_and(|entry| {
        entry
            .body
            .get("addressed_to")
            .and_then(Py::as_list)
            .is_some_and(|all| all.iter().any(|p| p.as_str() == Some(participant)))
    });
    if written {
        return Ok(true);
    }
    let mut later = false;
    rec.tx.query(
        ADDRESSED_LATER,
        &[mentis_record::Param::Text(turn)],
        &mut |row| {
            later |= row.value(0)?.text() == Some(participant);
            Ok(mentis_record::Flow::Continue)
        },
    )?;
    Ok(later)
}

fn refused(stop: Stop) -> WriteError {
    match stop {
        Stop::Write(error) => error,
        Stop::Forward(detail) => WriteError::Refused {
            detail: format!("the native reply's checks could not read {detail}"),
        },
    }
}
