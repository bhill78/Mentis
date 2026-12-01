//! A post that chooses (`chose`): the answer to a decision asked of its author, or its
//! withdrawal (`posting.chosen`, `withdrawal_refusal`, `form_answer_refusal`), checked before
//! anything is written. The acts it records and the work a closed form resumes are written by
//! `crate::agent_post`; what a choice about findings or about empty runs then does is
//! `crate::agent_post_decided`. An answer to a run's permission question is an ordinary answer to
//! its form: the waiting run reads it from the record.

use mentis_record::pyjson::{Py, dict};

use crate::artifacts::{Act, R, Rec, fwd};
use crate::resumption;
use crate::turns::EXPECTATION;

const ATTACHED: &str = "decision-form-attached";

/// What the reply does to the question it names.
pub(crate) struct Choice {
    /// `chose` as the record keeps it.
    pub(crate) chose: Py,
    pub(crate) expectation: String,
    /// The question's own Conversation and the post it was asked on.
    pub(crate) conversation: Option<String>,
    pub(crate) asked_on: Option<String>,
    /// `Some(reason)`: the owner withdraws it, saying why.
    pub(crate) withdraws: Option<String>,
    /// A question of a decision form, which this reply answers.
    pub(crate) answers: bool,
    /// A question of a decision form, whose closing may resume work.
    pub(crate) form: bool,
    /// A choice about the findings a reconsideration offered.
    pub(crate) reconsiders: bool,
}

fn worded(items: Vec<(&'static str, Py)>) -> Py {
    Py::Dict(
        items
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

/// `cv.asked_on(exp)`.
fn asked_on(rec: &mut Rec<'_, '_>, exp: &Act, form: Option<&str>) -> R<Option<String>> {
    let Some(form) = form else {
        return Ok(exp.turn.clone());
    };
    let Some(act) = rec.act(Some(form))? else {
        return Ok(None);
    };
    if let Some(turn) = act.turn.clone().filter(|t| !t.is_empty()) {
        return Ok(Some(turn));
    }
    Ok(rec
        .children(form)?
        .into_iter()
        .filter(|a| a.is(ATTACHED))
        .find_map(|a| a.turn.filter(|t| !t.is_empty())))
}

/// What the post says of its choice, for the checks.
pub(crate) struct Said<'a> {
    pub(crate) chose: &'a Py,
    pub(crate) replies_to: Option<&'a str>,
    pub(crate) author: &'a str,
    /// The reply's text parts, joined and trimmed.
    pub(crate) words: &'a str,
    /// A withdrawal records only: nothing in the post asks for work.
    pub(crate) asks_work: bool,
}

/// `chosen`, then what its author may do with it. `Err` is Python's refusal body.
pub(crate) fn choice(rec: &mut Rec<'_, '_>, said: &Said<'_>) -> R<Result<Choice, Py>> {
    let chose = said.chose;
    if !chose.is_dict() {
        return Ok(Err(worded(vec![(
            "error",
            Py::str("a choice names the expectation and the option"),
        )])));
    }
    let named = chose.get("expectation").cloned().unwrap_or(Py::None);
    let refused = |words: &str, more: Vec<(&'static str, Py)>| {
        let mut items = vec![
            ("error", Py::str(words)),
            ("expectation", named.clone()),
        ];
        items.extend(more);
        Ok(Err(worded(items)))
    };
    let exp = match named.as_str() {
        Some(id) => rec.act(Some(id))?.filter(|a| a.is(EXPECTATION)),
        None => None,
    };
    let Some(exp) = exp else {
        return refused("there is no such decision to choose an answer to", Vec::new());
    };
    let reconsideration = exp.detail_get("reconsideration")?.is_some_and(Py::truthy);
    let form = exp.detail_text("form")?;
    let asked_in = asked_on(rec, &exp, form.as_deref())?;
    let answered_here = said.replies_to == asked_in.as_deref();
    let there = || vec![("asked_in", Py::opt_str(asked_in.as_deref()))];
    let given = |key: &str| chose.get(key).is_some_and(|v| *v != Py::None);
    let made = |chose: Py, withdraws: Option<String>| {
        Choice {
            chose,
            expectation: exp.id.clone(),
            conversation: exp.conversation.clone(),
            asked_on: asked_in.clone(),
            answers: withdraws.is_none() && form.is_some(),
            form: form.is_some(),
            reconsiders: reconsideration && withdraws.is_none(),
            withdraws,
        }
    };
    let choice = if given("withdraw") {
        if chose.get("withdraw") != Some(&Py::Bool(true)) {
            return refused("withdraw is true, or absent", Vec::new());
        }
        if ["option", "label", "selections"].iter().any(|k| given(k)) {
            return refused("a withdrawal chooses no option", Vec::new());
        }
        if !matches!(
            exp.detail_get("expects")?.and_then(Py::as_str),
            Some("decision" | "input")
        ) {
            return refused(
                "only a decision can be withdrawn, or input you were asked for",
                Vec::new(),
            );
        }
        if !answered_here {
            return refused(
                "a withdrawal answers the Turn that asked for the decision",
                there(),
            );
        }
        made(
            dict([
                ("expectation", named.clone()),
                ("withdraw", Py::Bool(true)),
            ]),
            Some(said.words.to_owned()),
        )
    } else if form.is_some() && !given("option") && !given("label") {
        if given("selections") {
            return refused("that decision offered no findings to choose for", Vec::new());
        }
        if !answered_here {
            return refused("an answer answers the post that asked for it", there());
        }
        made(
            dict([("expectation", named.clone()), ("words", Py::Bool(true))]),
            None,
        )
    } else {
        let options = match exp.detail_get("options")? {
            Some(Py::List(options)) if !options.is_empty() => options.clone(),
            Some(v) if v.truthy() => return fwd("options Python reads its own way"),
            _ => {
                return refused(
                    "that decision offered no options, so there is nothing to choose; answer it \
                     in your own words",
                    Vec::new(),
                );
            }
        };
        if !answered_here {
            return refused("a choice answers the Turn that asked for it", there());
        }
        let index = match chose.get("option") {
            Some(Py::Int(digits)) => digits.parse::<usize>().ok().filter(|i| *i < options.len()),
            _ => None,
        };
        let Some(index) = index else {
            return Ok(Err(worded(vec![
                ("error", Py::str("that is not one of the options offered")),
                ("offered", Py::int(options.len())),
            ])));
        };
        let Some(label) = options[index].get("label").cloned() else {
            return fwd("an option without a label");
        };
        if given("label") && chose.get("label") != Some(&label) {
            return Ok(Err(worded(vec![
                (
                    "error",
                    Py::str("the option at that position is not the one named"),
                ),
                ("offered", label),
            ])));
        }
        let mut said = dict([
            ("expectation", named.clone()),
            ("option", Py::int(index)),
            ("label", label),
        ]);
        // What the owner chose for each finding: only a reconsideration offers findings, and
        // whose they are is checked against it.
        if given("selections") {
            if !reconsideration {
                return refused("that decision offered no findings to choose for", Vec::new());
            }
            said.set(
                "selections",
                chose.get("selections").cloned().unwrap_or(Py::None),
            );
        }
        made(said, None)
    };
    if choice.withdraws.is_some() {
        if said.asks_work {
            return refused(
                "a withdrawal records only; it starts and continues no work",
                Vec::new(),
            );
        }
        let state = resumption::question_state(rec, &choice.expectation)?;
        if state.of.as_deref() != Some(said.author) {
            return refused(
                "only the person this decision was asked of can withdraw it",
                vec![("asked_of", Py::opt_str(state.of.as_deref()))],
            );
        }
        if state.closed {
            return refused(
                "this decision is already closed, so there is nothing to withdraw",
                state
                    .withdrawn
                    .into_iter()
                    .map(|act| ("withdrawn", act))
                    .collect(),
            );
        }
        if said.words.is_empty() {
            return refused("withdrawing needs a reason: say why in your reply", Vec::new());
        }
    }
    if choice.answers {
        let state = resumption::question_state(rec, &choice.expectation)?;
        if state.of.as_deref() != Some(said.author) {
            return refused(
                "only the person this decision was asked of can answer it",
                vec![("asked_of", Py::opt_str(state.of.as_deref()))],
            );
        }
        // A late answer to a run's permission question reaches no run: nothing is recorded as
        // allowed for work that can no longer use it.
        if let Some((act, because)) = state.lapsed {
            let because = match &because {
                Py::Str(words) if !words.is_empty() => words.as_str(),
                v if !v.truthy() => "its run no longer waits for an answer",
                _ => return fwd("a lapse whose reason isn't text"),
            };
            let because = because
                .strip_prefix("no longer asked: ")
                .unwrap_or(because);
            return Ok(Err(worded(vec![
                (
                    "error",
                    Py::str(format!("this question is no longer asked: {because}")),
                ),
                ("expectation", named.clone()),
                ("lapsed", act),
            ])));
        }
        if state.closed {
            let mut more: Vec<(&'static str, Py)> = Vec::new();
            more.extend(state.answered.map(|reply| ("answered", reply)));
            more.extend(state.withdrawn.map(|act| ("withdrawn", act)));
            return refused(
                "this question is already closed, so it cannot be answered again",
                more,
            );
        }
        if choice.chose.get("words").is_some() && said.words.is_empty() {
            return refused(
                "an answer in your own words needs the words: say it in your reply, or choose \
                 one of the options",
                Vec::new(),
            );
        }
    }
    Ok(Ok(choice))
}
