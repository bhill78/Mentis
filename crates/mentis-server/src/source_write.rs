//! `write_source` as the agent door answers it (M3, `MENTIS_RUST_WRITES=write_source`):
//! `SourceRegistry.worker_write` and the door around it (`worker._operation`, `opkeys`,
//! `refusal.body`), over the public-web Source steps of [`crate::source_service`].
//!
//! **Three steps, because a fetch must never sit inside the writer.**
//! 1. [`admit`], a writer job that writes nothing: the authority in force, a session's annotation,
//!    the operation key (a resend is answered here, fetching nothing), who is asking, the carried
//!    request and the arguments.
//! 2. [`prepare`], outside the writer: the collection, the optional host's check or survey, the
//!    private plan, and a confirmed sweep's bytes retained (possession before the record of it).
//! 3. [`commit`], one writer job under the operation key: everything step 1 asked is asked again,
//!    then what step 2 confirmed is checked against the record and written. The key's act keeps
//!    the answer, so a resend gets it back and nothing is fetched or written twice.
//!
//! One key's call runs once at a time ([`InFlight`]): a second send that arrives while the first
//! is fetching is told Mentis is busy, so it neither fetches again nor replaces the first's plan.
//!
//! **A refusal records nothing, the key included** (Python's keyed transaction rolls back), and an
//! absent optional host is a refusal that says the capability is unavailable. Nothing here is sent
//! to Python for want of the host.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use mentis_record::RecordReader;
use mentis_record::pyjson::{self, Py};
use mentis_record::write::opkeys::{self, Call, Keyed};
use mentis_record::write::{ActRecord, Txn, WriteError};
use serde_json::{Map, Value as Json};

use crate::artifacts::{Grant, R, Rec, Stop, text_arg};
use crate::leases::{self, Answer, Forward, is_py_space, structured};
use crate::source_acquisition::Plans;
use crate::source_records::Stamp;
use crate::source_service::{self, Web, WebDraft, WebRevision, WebSweep, Writing};
use crate::turns;

pub const OP: &str = "write_source";
/// The `MENTIS_RUST_WRITES` name that opts a front in.
pub const FAMILY: &str = "write_source";

const SESSION_SCOPE: &str = crate::session_grant::SESSION_SCOPE;
const NETWORK: [&str; 3] = ["rss-atom", "web", "web-search"];
const ACTIONS: [(&str, &[&str], &[&str]); 5] = [
    (
        "preview",
        &["connector", "name", "include", "exclude", "options"],
        &["connector", "name"],
    ),
    (
        "acquire",
        &["connector", "draft", "plan"],
        &["connector", "draft", "plan"],
    ),
    ("plan", &["collection", "within", "scope"], &["collection"]),
    (
        "sweep",
        &["collection", "plan", "within", "scope", "because"],
        &["collection", "plan"],
    ),
    (
        "revise_scope",
        &["collection", "include", "exclude", "options", "because"],
        &["collection", "include", "exclude"],
    ),
];

/// What the jobs need from outside the record.
pub struct World<'a> {
    pub now: f64,
    pub new_id: &'a mut dyn FnMut(&str) -> String,
}

/// How [`admit`] ended.
#[derive(Debug)]
pub enum Admitted {
    /// Answered with no work: a refusal, or the first answer to a resend.
    Answered(Answer),
    Proceed,
}

/// What [`prepare`] confirmed, for [`commit`] to record.
#[derive(Debug)]
pub enum Prepared {
    /// A preview or a plan: its answer. The plan it names is held privately.
    Preview(Json),
    Draft(WebDraft),
    Sweep(WebSweep, Option<String>),
    Revision(WebRevision),
}

/// The keys whose calls are being answered now.
#[derive(Debug, Default)]
pub struct InFlight(Mutex<HashSet<(String, String)>>);

/// One call's place; dropped when it has been answered.
#[derive(Debug)]
pub struct Flight {
    of: Arc<InFlight>,
    key: Option<(String, String)>,
}

impl InFlight {
    /// A place for `grant`'s call, or `None` while the same key's call is being answered. A call
    /// with no key is always its own.
    pub fn enter(of: &Arc<InFlight>, grant: &Grant, args: &Py) -> Option<Flight> {
        let key = opkeys::key_of(args)
            .ok()
            .flatten()
            .map(|key| (owner(grant), key));
        if let Some(key) = &key
            && !of
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key.clone())
        {
            return None;
        }
        Some(Flight {
            of: of.clone(),
            key,
        })
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        if let Some(key) = &self.key {
            self.of
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(key);
        }
    }
}

/// `grant.get("participant") or grant["instance"]`: whose key it is.
fn owner(grant: &Grant) -> String {
    grant
        .participant
        .clone()
        .filter(|p| !p.is_empty())
        .or_else(|| grant.execution.clone())
        .unwrap_or_default()
}

/// A `Refused` of `worker_write`, as the door answers it.
fn invalid(why: impl Into<String>) -> Answer {
    structured(
        OP,
        "validation",
        why.into(),
        vec!["correct the source request or return the refusal".into()],
        None,
    )
}

fn web_refusal(why: Web, connector: &str) -> Answer {
    match why {
        Web::Refused(why) => invalid(why),
        unavailable => structured(
            OP,
            "validation",
            unavailable.words(connector),
            vec![
                "install the optional Mentis capability host and send the request again".into(),
                "report that this capability is unavailable here".into(),
            ],
            None,
        ),
    }
}

fn named(text: &str) -> String {
    pyjson::repr(text).unwrap_or_else(|| format!("'{text}'"))
}

fn blank(text: &str) -> bool {
    text.trim_matches(is_py_space).is_empty()
}

fn texts(value: &Py) -> Option<Vec<String>> {
    value
        .as_list()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

/// `worker_write`'s checks of the arguments alone. `args` is the call without `op_key`.
fn checked_arguments(args: &Py) -> Result<&'static str, Answer> {
    let Py::Dict(items) = args else {
        return Err(invalid(
            "choose preview, acquire, plan, sweep or revise_scope",
        ));
    };
    let items = items
        .iter()
        .filter(|(key, _)| !matches!(key.as_str(), "under" | "authorized_by" | "op_key"))
        .collect::<Vec<_>>();
    let Some((action, takes, needs)) = args
        .get("action")
        .and_then(Py::as_str)
        .and_then(|said| ACTIONS.iter().find(|(action, _, _)| *action == said))
    else {
        return Err(invalid(
            "choose preview, acquire, plan, sweep or revise_scope",
        ));
    };
    let mut unknown = items
        .iter()
        .map(|(key, _)| key.as_str())
        .filter(|key| *key != "action" && !takes.contains(key))
        .collect::<Vec<_>>();
    unknown.sort_unstable();
    if let Some(first) = unknown.first() {
        return Err(invalid(format!(
            "{} is not an argument of {action}",
            named(first)
        )));
    }
    for key in [
        "connector",
        "name",
        "collection",
        "draft",
        "plan",
        "within",
        "because",
    ] {
        if args
            .get(key)
            .is_some_and(|value| value.as_str().is_none_or(blank))
        {
            return Err(invalid(format!("{key} must be non-empty text")));
        }
    }
    for key in ["include", "exclude"] {
        if args.get(key).is_some_and(|value| texts(value).is_none()) {
            return Err(invalid(format!("{key} must be a list of text patterns")));
        }
    }
    if let Some(scope) = args.get("scope") {
        let shaped = matches!(scope, Py::Dict(items)
            if items.iter().all(|(key, _)| matches!(key.as_str(), "include" | "exclude" | "options")));
        if !shaped {
            return Err(invalid("scope takes only include, exclude and options"));
        }
        for key in ["include", "exclude"] {
            if scope.get(key).is_some_and(|value| texts(value).is_none()) {
                return Err(invalid(format!(
                    "scope.{key} must be a list of text patterns"
                )));
            }
        }
    }
    if let Some(key) = needs.iter().find(|key| args.get(key).is_none()) {
        return Err(invalid(format!("{action} needs {key}")));
    }
    Ok(action)
}

/// The options checks `worker_write` makes once the connector is known, as far as they need no
/// connector code: the rest is the host's, in the step itself.
fn checked_option_shapes(args: &Py) -> Result<(), Answer> {
    match args.get("options") {
        None | Some(Py::Dict(_)) => {}
        Some(Py::None) => return Err(invalid("options must be an object")),
        Some(_) => {
            return Err(invalid(
                "options are an object of the connector's own scope fields",
            ));
        }
    }
    match args.get("scope").and_then(|scope| scope.get("options")) {
        None | Some(Py::Dict(_)) => Ok(()),
        Some(_) => Err(invalid("scope.options must be an object")),
    }
}

/// The door's admission, of the authority the record holds now (`_authority_now`, `permitted`).
fn admitted(rec: &mut Rec<'_, '_>, grant: &Grant) -> R<Result<(), Answer>> {
    let mut scope = grant.scope.clone();
    let mut operations = grant.operations.clone();
    if let Some(expectation) = grant.expectation.as_deref().filter(|e| !e.is_empty())
        && matches!(scope.as_str(), "organising" | "worker")
    {
        let now = turns::authority_in_force(rec, expectation)?;
        if operations.as_deref().unwrap_or_default() != now.as_slice() {
            scope = if now.is_empty() {
                "worker"
            } else {
                "organising"
            }
            .to_owned();
            operations = Some(now);
        }
    }
    let allowed = mentis_ops::rules::permitted::permitted(Some(&scope), operations.as_deref());
    if allowed.contains(&OP) {
        return Ok(Ok(()));
    }
    let body = mentis_ops::rules::permitted::not_permitted_body(OP, Some(&scope), &allowed);
    let Some(body) = pyjson::loads(&body) else {
        return crate::artifacts::fwd("a refusal body that can't be read back");
    };
    Ok(Err(Answer { status: 403, body }))
}

/// `_operation` up to the op: who is asking, what they carry, and the arguments.
fn operation_checks(rec: &mut Rec<'_, '_>, grant: &Grant, args: &Py) -> R<Result<(), Answer>> {
    let Some(actor) = grant.participant.clone().filter(|p| !p.is_empty()) else {
        return Ok(Err(structured(
            OP,
            "scope",
            "this grant names no Participant, so nothing can be recorded as having been done by \
             anybody; the execution was not dispatched to act in the record"
                .into(),
            vec![
                "use the read operations this grant holds".into(),
                "report what you could not record in your answer".into(),
            ],
            Some("whoever dispatched this run, by dispatching it to act".into()),
        )));
    };
    let session = grant.scope == SESSION_SCOPE;
    if !text_arg(args, "under")?.is_empty() {
        if !session {
            return Ok(match crate::artifacts::under_refused(args, OP)? {
                Some(refused) => Err(refused),
                None => Ok(()),
            });
        }
        if let Err(refused) = crate::session_work::carried(rec, args, OP, &actor)? {
            return Ok(Err(refused));
        }
    } else if session {
        return Ok(Err(structured(
            OP,
            "coordination",
            format!(
                "{OP} coordinates work, and a hand-started session coordinates only under a \
                 request it recorded; this call names none in `under`"
            ),
            vec![
                format!(
                    "record_request(conversation, text, authorized_by) for the work you were \
                     asked to do, then call {OP}(..., under=<its expectation>)"
                ),
                "contribute(kind=\"proposed-work\", text) to propose the work to the owner \
                 instead"
                    .into(),
            ],
            Some(
                "the owner, by asking for the work (a recorded request carries `coordinate` \
                 for this session)"
                    .into(),
            ),
        )));
    }
    Ok(checked_arguments(args).map(|_| ()))
}

/// What a keyed call came to, as the door answers it.
fn answered(got: Keyed) -> Answer {
    match got {
        Keyed::Ran(body) | Keyed::Replayed(body) => Answer { status: 200, body },
        Keyed::OpRefused(body) => Answer { status: 403, body },
        Keyed::Refused(refusal) => structured(
            refusal.op.as_deref().unwrap_or(OP),
            "validation",
            refusal.why,
            refusal.recovery,
            None,
        ),
    }
}

/// One of the two writer jobs: the authority in force, a session's annotation, then `run` under
/// the operation key. A reason Python alone words is the job's error, so nothing is written.
fn keyed_job(
    tx: &mut Txn<'_>,
    root: &Path,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
    run: impl FnOnce(
        &mut Rec<'_, '_>,
        &Py,
        Stamp<'_>,
        &mut World<'_>,
    ) -> Result<Result<Py, Py>, WriteError>,
) -> Result<Answer, WriteError> {
    let decided = (|| -> R<Answer> {
        let mut rec = Rec::new(tx, root);
        if let Err(refused) = admitted(&mut rec, grant)? {
            return Ok(refused);
        }
        let annotation = if grant.scope == SESSION_SCOPE {
            match turns::session_annotation(grant, args, OP)? {
                Ok(annotation) => annotation,
                Err(refused) => return Ok(refused),
            }
        } else {
            None
        };
        let whose = owner(grant);
        let key_extra = annotation
            .as_ref()
            .filter(|a| a.applies(&whose, grant.execution.as_deref()))
            .map(|a| Py::Dict(a.extra.clone()));
        let call = Call {
            owner: &whose,
            op: OP,
            args,
            execution: grant.execution.as_deref(),
            runtime: grant.runtime.as_deref(),
            at: world.now,
            extra: key_extra.as_ref(),
        };
        // The key's act id is asked after the operation, which itself asks for ids.
        let ids = std::cell::RefCell::new(world);
        let got = opkeys::keyed(
            &mut rec.tx,
            &call,
            &mut || (ids.borrow_mut().new_id)("opr"),
            |tx, plain| {
                let mut rec = Rec::new(tx, root);
                rec.annotation = annotation.clone();
                let stamp = |record: &mut ActRecord| match &annotation {
                    Some(annotation) => annotation.stamp(record),
                    None => Ok(()),
                };
                run(&mut rec, plain, &stamp, &mut ids.borrow_mut())
            },
        )?;
        Ok(answered(got))
    })();
    leases::rolled_back(match decided {
        Ok(answer) => Ok(Ok(answer)),
        Err(Stop::Forward(why)) => Ok(Err(Forward(why))),
        Err(Stop::Write(error)) => Err(error),
    })
}

/// A forward found inside a keyed job's `run`, as the job's error.
fn stopped(stop: Stop) -> WriteError {
    match stop {
        Stop::Write(error) => error,
        Stop::Forward(why) => match leases::rolled_back(Ok(Err(Forward(why)))) {
            Err(error) => error,
            Ok(_) => WriteError::Unsure { detail: why.into() },
        },
    }
}

/// Step 1: everything that can be answered before any work. Writes nothing.
pub fn admit(
    tx: &mut Txn<'_>,
    root: &Path,
    grant: &Grant,
    args: &Py,
    world: &mut World<'_>,
) -> Result<Admitted, WriteError> {
    let mut proceed = false;
    let answer = keyed_job(tx, root, grant, args, world, |rec, plain, _, _| {
        Ok(Err(
            match operation_checks(rec, grant, plain).map_err(stopped)? {
                Ok(()) => {
                    proceed = true;
                    Py::None
                }
                Err(refused) => refused.body,
            },
        ))
    })?;
    Ok(if proceed {
        Admitted::Proceed
    } else {
        Admitted::Answered(answer)
    })
}

fn said<'a>(args: &'a Py, key: &str) -> &'a str {
    args.get(key).and_then(Py::as_str).unwrap_or_default()
}

/// The checked arguments are JSON the door parsed, so they read back as they were.
fn json(value: &Py) -> Json {
    serde_json::from_str(&value.dumps()).unwrap_or(Json::Null)
}

/// Step 2: the work that reads the record and asks the optional host, outside the writer.
/// `Err` is the call's refusal; nothing was recorded.
pub fn prepare(
    record: &dyn RecordReader,
    brain: &Path,
    plans: &Mutex<Plans>,
    now: f64,
    args: &Py,
) -> Result<Prepared, Answer> {
    let action = checked_arguments(args)?;
    let list = |key: &str| args.get(key).and_then(texts);
    let proposed: Option<Map<String, Json>> = args
        .get("scope")
        .and_then(|scope| json(scope).as_object().cloned());
    let (connector, of) = if matches!(action, "preview" | "acquire") {
        (said(args, "connector").to_owned(), None)
    } else {
        let collection = said(args, "collection");
        let mut read = record
            .read_scope(mentis_record::ReadClass::Connector)
            .map_err(|error| invalid(error.to_string()))?;
        let declared = crate::source_records::declaration(&mut *read, collection)
            .map_err(|error| invalid(error.to_string()))?
            .ok_or_else(|| {
                invalid(format!(
                    "{} is not a collection declared in this corpus",
                    named(collection)
                ))
            })?;
        let connector = declared
            .detail
            .get("connector")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned();
        (connector, Some(collection.to_owned()))
    };
    if !NETWORK.contains(&connector.as_str()) {
        return Err(invalid(
            "write_source takes only public network collections",
        ));
    }
    checked_option_shapes(args)?;
    let collection = of.unwrap_or_default();
    let refused = |why: Web| web_refusal(why, &connector);
    if matches!(action, "plan" | "sweep") && args.get("within").is_some() {
        let label = match connector.as_str() {
            "web" => "Web pages",
            "rss-atom" => "RSS / Atom feeds",
            _ => "Web search",
        };
        return Err(invalid(if action == "plan" {
            format!("a {label} collection is planned whole; `within` is a folder's")
        } else {
            format!("a {label} collection is swept whole")
        }));
    }
    match action {
        "preview" => source_service::preview_new_web(
            record,
            brain,
            plans,
            now,
            &connector,
            said(args, "name"),
            list("include").as_deref(),
            list("exclude").as_deref(),
            &args.get("options").map_or(Json::Null, json),
            None,
        )
        .map(Prepared::Preview)
        .map_err(refused),
        "plan" => source_service::plan_existing_web(
            record,
            brain,
            plans,
            now,
            &collection,
            proposed.as_ref(),
            None,
        )
        .map(Prepared::Preview)
        .map_err(refused),
        "acquire" => {
            let draft = source_service::confirm_web_draft(
                plans,
                now,
                record.corpus_id(),
                said(args, "draft"),
                said(args, "plan"),
                Some(&connector),
            )
            .map_err(refused)?;
            crate::source_acquisition::retain(brain, &draft.plan.survey).map_err(invalid)?;
            Ok(Prepared::Draft(draft))
        }
        "sweep" => {
            // `write_source` takes no acknowledgement: a web sweep's binding is the public
            // network's own, and `feeds`/`webpages.sweep` ask for none.
            let sweep = source_service::confirm_web_sweep(
                record,
                plans,
                now,
                &collection,
                said(args, "plan"),
                proposed.as_ref(),
                true,
            )
            .map_err(refused)?;
            crate::source_acquisition::retain(brain, &sweep.plan.survey).map_err(invalid)?;
            Ok(Prepared::Sweep(
                sweep,
                args.get("because").and_then(Py::as_str).map(str::to_owned),
            ))
        }
        _ => {
            let options = args.get("options").map(json);
            source_service::confirm_web_revision(
                record,
                &collection,
                &list("include").unwrap_or_default(),
                &list("exclude").unwrap_or_default(),
                options.as_ref(),
                args.get("because").and_then(Py::as_str),
            )
            .map(Prepared::Revision)
            .map_err(refused)
        }
    }
}

fn answer_of(value: &Json) -> Result<Py, WriteError> {
    pyjson::loads(&value.to_string()).ok_or_else(|| WriteError::Unsure {
        detail: "a Source answer is deeper than the record writer accepts".into(),
    })
}

/// Step 3: ask again, then record what was prepared, with the answer kept under the operation key.
/// A `WriteError::Refused` that [`refusal`] reads is the record refusing it: nothing was written.
pub fn commit(
    tx: &mut Txn<'_>,
    root: &Path,
    grant: &Grant,
    args: &Py,
    prepared: &Prepared,
    world: &mut World<'_>,
) -> Result<Answer, WriteError> {
    keyed_job(tx, root, grant, args, world, |rec, plain, stamp, world| {
        if let Err(refused) = operation_checks(rec, grant, plain).map_err(stopped)? {
            return Ok(Err(refused.body));
        }
        let wrote = turns::who(grant).map_err(stopped)?;
        let writing = Writing {
            brain: root,
            now: world.now,
            actor: &wrote.actor,
            written_by: wrote.wrote.as_deref(),
            stamp,
        };
        let value = match prepared {
            Prepared::Preview(answer) => answer.clone(),
            Prepared::Draft(draft) => {
                source_service::commit_web_draft(&mut rec.tx, draft, writing)?.result(draft)
            }
            Prepared::Sweep(sweep, because) => {
                source_service::web_sweep_result(&source_service::commit_web_sweep(
                    &mut rec.tx,
                    sweep,
                    writing,
                    source_service::SWEEP_BECAUSE,
                    because.as_deref(),
                )?)
            }
            Prepared::Revision(revision) => {
                source_service::commit_web_revision(&mut rec.tx, revision, writing)?
            }
        };
        Ok(Ok(answer_of(&value)?))
    })
}

/// What a [`commit`] that failed answers: the record's own refusal (nothing was written), or the
/// error as it was.
pub fn refusal(error: WriteError) -> Result<Answer, WriteError> {
    if leases::forwarded(&error).is_some() {
        return Err(error);
    }
    match error {
        WriteError::Refused { detail } => Ok(invalid(detail)),
        other => Err(other),
    }
}

/// Forget the private plan a commit recorded.
pub fn finish(plans: &Mutex<Plans>, prepared: &Prepared) {
    match prepared {
        Prepared::Draft(draft) => source_service::finish_web(plans, &draft.plan),
        Prepared::Sweep(sweep, _) => source_service::finish_web(plans, &sweep.plan),
        Prepared::Preview(_) | Prepared::Revision(_) => {}
    }
}
