//! `withdraw_decision` (`worker._withdraw_decision`): whoever asked the owner a decision takes it
//! back while it is open -- no longer needed, settled by governance or an earlier direction, or
//! replaced by clearer questions. Written as the record already closes a question nobody will
//! answer: an `expectation-met` caused by the question, marked `lapsed` with who withdrew it, why
//! and what replaces it. Every earlier record stays as it was. Only its asker; never a question
//! already closed; an adoption request is withdrawn as a ladder act, not here. Only where this
//! run may act (`_where`: the Conversation it was dispatched into, or one this execution opened).

use mentis_record::pyjson::{self, Py};

use crate::artifacts::{Grant, R, Rec};
use crate::leases::{Answer, is_py_space, plain_refusal};
use crate::turns::{EXPECTATION, World, act, who};

/// `worker.WITHDRAW_DECISION_SHAPE`.
const SHAPE: &str = "questions is a list of 1 to 20 decision ids (opr-...), because says why, \
     and superseded_by (optional) is a list of at most 20 ids";

const KEPT: &str = "every question, its form and this withdrawal stay in the record";

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

/// The arguments as Python checks them, or `None` where it raises `NotPermitted(SHAPE)`.
fn shape(args: &Py) -> Option<(Vec<String>, String, Vec<Py>)> {
    let Some(Py::List(questions)) = args.get("questions") else { return None };
    if !(1..=20).contains(&questions.len()) {
        return None;
    }
    let mut asked: Vec<String> = Vec::new();
    for q in questions {
        let q = q.as_str().filter(|q| !py_strip(q).is_empty())?;
        asked.push(q.to_owned());
    }
    let because = py_strip(args.get("because")?.as_str()?);
    if because.is_empty() || because.chars().count() > 2000 {
        return None;
    }
    // `args.get("superseded_by") or []`
    let replaced = match args.get("superseded_by") {
        None => Vec::new(),
        Some(v) if !v.truthy() => match v {
            Py::List(_) | Py::None => Vec::new(),
            // a falsy non-list (`""`, `0`, `{}`) is `[]` to Python too
            _ => Vec::new(),
        },
        Some(Py::List(items)) => items.clone(),
        Some(_) => return None,
    };
    if replaced.len() > 20
        || !replaced.iter().all(|r| r.as_str().is_some_and(|r| !py_strip(r).is_empty()))
    {
        return None;
    }
    // `list(dict.fromkeys(questions))`
    let mut seen: Vec<String> = Vec::new();
    for q in asked {
        if !seen.contains(&q) {
            seen.push(q);
        }
    }
    Some((seen, because.to_owned(), replaced))
}

pub(crate) fn withdraw_decision(
    rec: &mut Rec<'_, '_>,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> R<Answer> {
    let w = who(grant)?;
    let session = grant.scope == crate::session_grant::SESSION_SCOPE;
    let Some((questions, because, replaced)) = shape(args) else {
        return Ok(plain_refusal(SHAPE.into()));
    };
    let mut asked = Vec::new();
    for q in &questions {
        let row = rec.act(Some(q))?;
        let decision = match &row {
            Some(row) if row.is(EXPECTATION) => {
                let expects = row.detail_get("expects")?;
                let adoption = row.detail_get("adoption_request")?.is_some_and(Py::truthy);
                expects.and_then(Py::as_str) == Some("decision") && !adoption
            }
            Some(row) => {
                // `(row or {}).get("detail") or {}` then `.get(...)`: a detail that isn't an
                // object raises in Python before `act` is compared.
                row.detail_get("expects")?;
                false
            }
            None => false,
        };
        let Some(row) = row.filter(|_| decision) else {
            return Ok(plain_refusal(format!("{q} is not a decision asked of the owner")));
        };
        if row.actor.as_deref() != Some(w.actor.as_str()) {
            return Ok(plain_refusal(format!(
                "{q} was asked by somebody else; only whoever asked a decision withdraws it"
            )));
        }
        // rev2 F1: only where this run may act (`_where`): one participant runs in many pieces
        // of work, and a run in another Conversation may not close the owner's question here.
        if let Err(refused) = crate::conversation_interactions::check_where(
            rec,
            grant,
            row.conversation.as_deref(),
            session,
            &w,
            "withdraw_decision",
        )? {
            return Ok(refused);
        }
        if rec.children(q)?.iter().any(|c| c.is("expectation-met")) {
            return Ok(plain_refusal(format!("{q} is already closed")));
        }
        asked.push(row);
    }
    let mut written = Vec::new();
    for row in &asked {
        let id = row.id.as_str();
        let detail = pyjson::dict([(
            "lapsed",
            pyjson::dict([
                ("reason", Py::str("withdrawn-by-asker")),
                ("by", Py::str(&w.actor)),
                ("superseded_by", Py::List(replaced.clone())),
            ]),
        )]);
        let made = act(
            rec,
            world,
            &w.actor,
            "expectation-met",
            row.conversation.as_deref(),
            row.turn.as_deref(),
            Some((&grant.execution, &grant.runtime)),
            Py::str(&because),
            Some(id),
            Vec::new(),
            detail,
        )?;
        written.push(Py::str(made));
    }
    rec.forget();
    Ok(Answer {
        status: 200,
        body: pyjson::dict([
            ("withdrawn", Py::List(questions.iter().map(Py::str).collect())),
            ("superseded_by", Py::List(replaced)),
            ("acts", Py::List(written)),
            ("kept", Py::str(KEPT)),
        ]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Py {
        pyjson::loads(text).unwrap_or_else(|| panic!("json: {text}"))
    }

    #[test]
    fn the_shape_python_accepts() {
        let ok = shape(&args(r#"{"questions":["opr-a","opr-a","opr-b"],"because":"  folded  "}"#)).unwrap();
        assert_eq!(ok.0, vec!["opr-a".to_owned(), "opr-b".to_owned()]);
        assert_eq!(ok.1, "folded");
        assert!(ok.2.is_empty());
        assert!(shape(&args(r#"{"questions":["opr-a"],"because":"x","superseded_by":["ent-1"]}"#)).is_some());
        assert!(shape(&args(r#"{"questions":["opr-a"],"because":"x","superseded_by":""}"#)).is_some());
        for bad in [
            r#"{"questions":[],"because":"x"}"#,
            r#"{"questions":[" "],"because":"x"}"#,
            r#"{"questions":"opr-a","because":"x"}"#,
            r#"{"questions":["opr-a"],"because":"   "}"#,
            r#"{"questions":["opr-a"]}"#,
            r#"{"questions":["opr-a"],"because":"x","superseded_by":[" "]}"#,
            r#"{"questions":["opr-a"],"because":"x","superseded_by":"ent-1"}"#,
        ] {
            assert!(shape(&args(bad)).is_none(), "{bad}");
        }
    }
}
