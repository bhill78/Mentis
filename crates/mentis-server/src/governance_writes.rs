//! The owner's governance writes on the M2 writer (`web._routes`): the suitability decisions
//! (`/api/suitability` and `/api/suitability/<id>/establish|decline|supersede`: a new statement,
//! establishing exactly what was proposed, declining a proposal and ending a standing statement)
//! and `/api/governance/arrive`, somebody having opened Governance.
//!
//! The standing and the proposals each decision is made against are read in the same transaction
//! that records it, so a statement already answered is refused rather than answered twice. What
//! this can't answer as Python would writes nothing and is not owned.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use mentis_ops::governance::suitability::{self, Said};
use mentis_record::pyjson::{Py, dict};
use mentis_record::write::{Txn, WriteError, Writer};
use mentis_record::{Flow, Param};

use crate::artifacts::{R, Rec, Stop, fwd, text_col};
use crate::leases::is_py_space;
use crate::suitability_writes::validate;
use crate::turns::act_at;

/// `_owner`: the first Participant whose `about` says so.
const OWNER: &str = "SELECT id FROM entry WHERE def_name = 'participant' AND +family = 'entry' \
     AND link_relation IS NULL AND json_extract(body, '$.about') = ?1 ORDER BY +seq LIMIT 1";

pub const STATEMENTS: &[&str] = &[OWNER];

/// Which decision the path names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Which {
    New,
    Establish(String),
    Decline(String),
    Supersede(String),
    /// `/api/governance/arrive`.
    Arrive,
}

/// What the request asked.
#[derive(Clone, Debug)]
pub struct Asked {
    which: Which,
    /// `body or {}`: an object.
    body: Py,
}

/// `None` where Python would read the path or the body its own way.
pub fn asked(path: &str, body: &Py) -> Option<Asked> {
    let which = if path == "/api/governance/arrive" {
        // Python reads the body's own `get`; anything but an object with plain names is its own.
        let Py::Dict(_) = body else {
            return None;
        };
        for name in ["participant", "conversation"] {
            match body.get(name) {
                None | Some(Py::None | Py::Str(_)) => {}
                Some(_) => return None,
            }
        }
        Which::Arrive
    } else if path == "/api/suitability" {
        Which::New
    } else {
        let (target, action) = path.strip_prefix("/api/suitability/")?.split_once('/')?;
        // Python percent-decodes the id; an id that needs it is Python's.
        if target.is_empty()
            || !target
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
        {
            return None;
        }
        let target = target.to_owned();
        match action {
            "establish" => Which::Establish(target),
            "decline" => Which::Decline(target),
            "supersede" => Which::Supersede(target),
            _ => return None,
        }
    };
    let body = match body {
        Py::Dict(_) => body.clone(),
        body if !body.truthy() => Py::Dict(Vec::new()),
        _ => return None,
    };
    Some(Asked { which, body })
}

/// How the route answered.
#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    /// 200 with this body.
    Answered(Py),
    /// 400 with this body, nothing written.
    Refused(Py),
    /// Not this door's: nothing was written.
    Forward(&'static str),
}

fn refused(words: &str, kind: &str) -> Decision {
    Decision::Refused(dict([("error", Py::str(words)), ("kind", Py::str(kind))]))
}

fn bad_request(words: &str) -> Decision {
    refused(words, "_BadRequest")
}

fn history(rec: &mut Rec<'_, '_>) -> R<Vec<Said>> {
    let mut acts = Vec::new();
    for name in suitability::ACTS {
        acts.extend(rec.of_kind(name)?);
    }
    acts.sort_by_key(|act| act.seq);
    Ok(acts
        .into_iter()
        .map(|act| Said {
            id: act.id,
            act: act.act,
            about: act.about,
            detail: act.detail,
        })
        .collect())
}

fn owner(rec: &mut Rec<'_, '_>) -> R<Option<String>> {
    let mut owner = None;
    rec.tx
        .query(OWNER, &[Param::Text("the owner")], &mut |row| {
            owner = text_col(row, 0)?;
            Ok(Flow::Stop)
        })?;
    Ok(owner)
}

fn held<'a>(rows: &'a [(String, Py)], id: &str) -> Option<&'a Py> {
    rows.iter().find(|(held, _)| held == id).map(|(_, row)| row)
}

/// `governance.arrive`: append-only, per participant.
fn arrive(
    rec: &mut Rec<'_, '_>,
    body: &Py,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let Some(who) = body
        .get("participant")
        .and_then(Py::as_str)
        .filter(|who| !who.is_empty())
    else {
        // Said in the answer, with nothing written.
        return Ok(Err(Decision::Answered(dict([(
            "error",
            Py::str("who arrived? name a participant"),
        )]))));
    };
    let conversation = body.get("conversation").and_then(Py::as_str);
    let id = act_at(
        rec,
        now,
        new_id,
        who,
        "governance-arrived",
        conversation,
        None,
        None,
        Py::str("opened governance"),
        None,
        Vec::new(),
        dict([]),
    )?;
    Ok(Ok(Decision::Answered(dict([
        ("arrival", Py::Str(id)),
        ("participant", Py::str(who)),
        ("conversation", Py::opt_str(conversation)),
    ]))))
}

/// `Ok(Err(_))` is a refusal: nothing was written.
fn job(
    tx: &mut Txn<'_>,
    root: &std::path::Path,
    asked: &Asked,
    now: f64,
    new_id: &mut dyn FnMut(&str) -> String,
) -> R<Result<Decision, Decision>> {
    let rec = &mut Rec::new(tx, root);
    if asked.which == Which::Arrive {
        return arrive(rec, &asked.body, now, new_id);
    }
    let Some(owner) = owner(rec)? else {
        return Ok(Err(bad_request("this Brain names no owner")));
    };
    let acts = history(rec)?;
    let unreadable = |_| Stop::Forward("a suitability history Python has to read");
    let active = suitability::standing(&acts).map_err(unreadable)?;
    let pending = suitability::proposals(&acts).map_err(unreadable)?;
    let body = &asked.body;
    let mut act = |rec: &mut Rec<'_, '_>, what: &str, because: Py, about: Vec<Py>, detail: Py| {
        act_at(
            rec, now, new_id, &owner, what, None, None, None, because, None, about, detail,
        )
    };
    let (statement, proposal) = match &asked.which {
        // Answered above: an arrival needs no owner.
        Which::Arrive => return fwd("an arrival here"),
        Which::New => {
            let mut proposed = body.clone();
            proposed.set("proposed_by", Py::str(&owner));
            match validate(rec, &proposed)? {
                Ok(statement) => (statement, None),
                Err(words) => return Ok(Err(refused(&words, "ValueError"))),
            }
        }
        Which::Establish(target) => {
            let Some(pending) = held(&pending, target) else {
                return Ok(Err(bad_request("name a pending suitability proposal")));
            };
            // Establish precisely what was proposed; edits are a new statement.
            match validate(rec, pending)? {
                Ok(statement) => (statement, Some(target.clone())),
                Err(words) => return Ok(Err(refused(&words, "ValueError"))),
            }
        }
        Which::Decline(target) | Which::Supersede(target) => {
            let declining = matches!(asked.which, Which::Decline(_));
            let pool = if declining { &pending } else { &active };
            if held(pool, target).is_none() {
                return Ok(Err(bad_request(if declining {
                    "name a pending proposal"
                } else {
                    "name a standing suitability statement"
                })));
            }
            // `b.get("why") or b.get("because")`
            let why = match body.get("why") {
                Some(why) if why.truthy() => Some(why),
                _ => body.get("because"),
            };
            let Some(why) = why
                .and_then(Py::as_str)
                .filter(|why| !why.trim_matches(is_py_space).is_empty())
            else {
                return Ok(Err(bad_request(
                    "say why the statement is declined or superseded",
                )));
            };
            let id = act(
                rec,
                if declining {
                    suitability::DECLINED
                } else {
                    suitability::SUPERSEDED
                },
                Py::str(why),
                vec![Py::str(target)],
                dict([("statement", Py::str(target)), ("why", Py::str(why))]),
            )?;
            return Ok(Ok(Decision::Answered(dict([
                ("ok", Py::Bool(true)),
                ("act", Py::Str(id)),
            ]))));
        }
    };
    let supersedes = statement
        .get("supersedes")
        .and_then(Py::as_str)
        .map(str::to_owned);
    if let Some(supersedes) = &supersedes
        && held(&active, supersedes).is_none()
    {
        return Ok(Err(bad_request(
            "supersedes must name a standing suitability statement",
        )));
    }
    let about = proposal
        .iter()
        .chain(supersedes.iter())
        .map(Py::str)
        .collect();
    let basis = statement.get("basis").cloned().unwrap_or(Py::None);
    let mut detail = statement;
    if let Some(proposal) = &proposal {
        detail.set("proposal", Py::str(proposal));
    }
    let id = act(rec, suitability::ESTABLISHED, basis, about, detail)?;
    Ok(Ok(Decision::Answered(dict([
        ("ok", Py::Bool(true)),
        ("act", Py::Str(id)),
        ("stands", Py::Bool(true)),
    ]))))
}

/// One writer job; what a refusal or a forward decided is carried out beside its rollback.
pub fn run(
    writer: &Writer,
    asked: Asked,
    root: PathBuf,
    now: f64,
    mut new_id: Box<dyn FnMut(&str) -> String + Send>,
) -> Result<Decision, WriteError> {
    let rolled_back: Arc<Mutex<Option<Decision>>> = Arc::default();
    let said = rolled_back.clone();
    let ran = writer.run(move |tx| {
        let undone = match job(tx, &root, &asked, now, &mut *new_id) {
            Ok(Ok(done)) => return Ok(done),
            Ok(Err(refused)) => refused,
            Err(Stop::Forward(why)) => Decision::Forward(why),
            Err(Stop::Write(error)) => return Err(error),
        };
        *said.lock().unwrap_or_else(PoisonError::into_inner) = Some(undone);
        Err(WriteError::Refused {
            detail: "governance: nothing to write".into(),
        })
    });
    match rolled_back
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    {
        Some(decision) => Ok(decision),
        None => ran,
    }
}
