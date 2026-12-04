//! The durable half of an owner's native work stop.
//!
//! The park commits before any in-process cancellation, exactly as the public Python route does.
//! That transaction resolves the owner and complete request lineage from the record. Only after it
//! commits does [`Control`] cancel native runs carrying those exact requests. A following writer
//! transaction records `execution-stop-asked` for every cancelled run whose durable start exists.
//! A failure to append that secondary evidence never disguises the already-authoritative park.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use mentis_record::pyjson::Py;
use mentis_record::write::{ActRecord, Txn, WriteError, Writer};
use mentis_record::{Flow, Param};

use crate::artifacts::{Rec, Stop};
use crate::turns::owner;

use super::control::{CancelledRun, Control};

const EXPECTATION: &str = "expectation-recorded";
const WORK_PARKED: &str = "work-parked";

pub type StopIdFactory = Box<dyn FnMut(&str) -> String + Send>;

pub struct NativeOwnerStop {
    pub writer: Writer,
    pub control: Control,
    pub root: PathBuf,
    pub request: String,
    pub at: f64,
    pub because: String,
    pub new_id: StopIdFactory,
}

pub struct NativeRunStop {
    pub writer: Writer,
    pub control: Control,
    pub root: PathBuf,
    pub run: String,
    pub at: f64,
    pub because: String,
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunStopped {
    pub run: String,
    pub asked: bool,
    pub asked_act: Option<String>,
    pub request: Option<String>,
    pub evidence_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoppedRun {
    pub run: String,
    pub request: String,
    pub asked: bool,
    pub asked_act: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerStopped {
    pub request: String,
    pub parked: String,
    pub requests_held: usize,
    /// Every request the stop holds (the stopped request and all work under it): each is a
    /// dependency that changed, so what awaited any of them is asked whether it resumes.
    pub held: Vec<String>,
    pub runs: Vec<StoppedRun>,
    /// Secondary `execution-stop-asked` evidence failed; the park and cancellation still happened.
    pub evidence_error: Option<String>,
}

struct Parked {
    owner: String,
    requests: Vec<String>,
}

struct PreparedStop {
    cancelled: CancelledRun,
    id: String,
}

impl NativeOwnerStop {
    pub fn commit(mut self) -> Result<OwnerStopped, String> {
        if self.request.is_empty() || !self.at.is_finite() {
            return Err("an owner stop needs its request and a finite clock".into());
        }
        let because = if self.because.trim().is_empty() {
            "stopped by the owner".to_owned()
        } else {
            self.because.trim().to_owned()
        };
        let parked = (self.new_id)("opr");
        if parked.is_empty() {
            return Err("the owner stop id factory returned an empty park id".into());
        }
        let root = self.root.clone();
        let request = self.request.clone();
        let park_id = parked.clone();
        let park_because = because.clone();
        let at = self.at;
        let committed = self
            .writer
            .run(move |tx| park(tx, &root, &request, &park_id, at, &park_because))
            .map_err(|error| format!("the owner stop was not committed: {error}"))?;

        let cancelled = self
            .control
            .cancel_requests(committed.requests.iter().map(String::as_str));
        let mut prepared = Vec::with_capacity(cancelled.len());
        let mut empty_evidence_id = false;
        for cancelled in cancelled {
            let id = (self.new_id)("opr");
            if id.is_empty() {
                empty_evidence_id = true;
            }
            prepared.push(PreparedStop { cancelled, id });
        }

        if empty_evidence_id {
            return Ok(OwnerStopped {
                request: self.request,
                parked,
                requests_held: committed.requests.len(),
                held: committed.requests.clone(),
                runs: stopped_runs_many(&prepared, &[]),
                evidence_error: Some(
                    "the owner stop id factory returned an empty stop-evidence id".into(),
                ),
            });
        }

        let mut recorded = Vec::new();
        let mut evidence_error = None;
        if !prepared.is_empty() {
            let root_request = self.request.clone();
            let exact_park = parked.clone();
            let owner = committed.owner.clone();
            let held = committed.requests.clone();
            let records: Vec<(CancelledRun, String)> = prepared
                .iter()
                .map(|item| (item.cancelled.clone(), item.id.clone()))
                .collect();
            match self.writer.run(move |tx| {
                stop_evidence(
                    tx,
                    &root_request,
                    &exact_park,
                    &owner,
                    &held,
                    &records,
                    at,
                    &because,
                )
            }) {
                Ok(ids) => recorded = ids,
                Err(error) => {
                    evidence_error = Some(format!(
                        "the work is parked and its native runs were cancelled, but stop evidence was not committed: {error}"
                    ));
                }
            }
        }
        Ok(OwnerStopped {
            request: self.request,
            parked,
            requests_held: committed.requests.len(),
            held: committed.requests.clone(),
            runs: stopped_runs_many(&prepared, &recorded),
            evidence_error,
        })
    }
}

impl NativeRunStop {
    /// Signal the process-owned run first, as Python's run-stop route does, then flush the owner's
    /// durable ask before answering. A vanished run is reported honestly and writes no ask.
    pub fn commit(self) -> Result<RunStopped, String> {
        if self.run.is_empty() || self.id.is_empty() || !self.at.is_finite() {
            return Err("an owner run stop needs its run, evidence id and a finite clock".into());
        }
        let recorded_run = self.run.clone();
        let recorded_root = self.root.clone();
        let recorded = self.writer.run(move |tx| {
            let mut rec = Rec::new(tx, &recorded_root);
            rec.act(Some(&recorded_run)).map_err(read_error)
                .map(|act| act.is_some_and(|act| act.is("execution-started")))
        }).map_err(|error| format!("the owner run stop could not read the run: {error}"))?;
        if !recorded {
            return Err(format!("'{}' is not a recorded run", self.run));
        }
        let Some(cancelled) = self.control.cancel_run(&self.run) else {
            return Ok(RunStopped {
                run: self.run,
                asked: false,
                asked_act: None,
                request: None,
                evidence_error: None,
            });
        };
        let run = self.run.clone();
        let request = cancelled.expectation.clone();
        let root = self.root;
        let id = self.id;
        let at = self.at;
        let because = if self.because.trim().is_empty() {
            "stopped from Fluid".to_owned()
        } else {
            self.because.trim().to_owned()
        };
        let committed = self.writer.run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            let start = rec
                .act(Some(&run))
                .map_err(read_error)?
                .filter(|act| act.is("execution-started"))
                .ok_or_else(|| refused("the named native run is not durably started"))?;
            if start.caused_by.as_deref() != Some(request.as_str()) {
                return Err(refused(
                    "the controlled run and durable start carry different requests",
                ));
            }
            let owner = owner(&mut rec)
                .map_err(read_error)?
                .filter(|owner| !owner.is_empty())
                .ok_or_else(|| refused("this Brain has no owner to stop the run"))?;
            let runtime = start
                .detail_get("selected_runtime")
                .map_err(read_error)?
                .and_then(Py::as_str)
                .map(str::to_owned);
            fresh_id(&mut rec.tx, &id)?;
            rec.tx.append_act(&ActRecord {
                id: id.clone(),
                at,
                actor: owner,
                act: "execution-stop-asked".into(),
                conversation: start.conversation,
                turn: start.turn,
                execution: start.execution,
                runtime,
                caused_by: Some(run),
                because: Some(because),
                ..ActRecord::default()
            })
        });
        match committed {
            Ok(appended) => Ok(RunStopped {
                run: self.run,
                asked: true,
                asked_act: Some(appended.id),
                request: Some(cancelled.expectation),
                evidence_error: None,
            }),
            Err(error) => Ok(RunStopped {
                run: self.run,
                asked: true,
                asked_act: None,
                request: Some(cancelled.expectation),
                evidence_error: Some(format!(
                    "the native run was cancelled but stop evidence did not commit: {error}"
                )),
            }),
        }
    }
}

fn park(
    tx: &mut Txn<'_>,
    root: &Path,
    request: &str,
    id: &str,
    at: f64,
    because: &str,
) -> Result<Parked, WriteError> {
    let mut rec = Rec::new(tx, root);
    let expectation = rec
        .act(Some(request))
        .map_err(read_error)?
        .filter(|act| act.is(EXPECTATION))
        .ok_or_else(|| refused(format!("{request:?} is not a recorded request")))?;
    let owner = owner(&mut rec)
        .map_err(read_error)?
        .filter(|owner| !owner.is_empty())
        .ok_or_else(|| refused("only the owner may stop work, and this Brain has no owner yet"))?;
    fresh_id(&mut rec.tx, id)?;
    let requests = descendants(&mut rec, request)?;
    rec.tx.append_act(&ActRecord {
        id: id.into(),
        at,
        actor: owner.clone(),
        act: WORK_PARKED.into(),
        conversation: expectation.conversation,
        turn: expectation.turn,
        caused_by: Some(request.into()),
        because: Some(because.into()),
        about: Some(Py::List(vec![Py::str(request)])),
        detail: Some(mentis_record::pyjson::dict([("stop", Py::Bool(true))])),
        ..ActRecord::default()
    })?;
    Ok(Parked { owner, requests })
}

fn descendants(rec: &mut Rec<'_, '_>, request: &str) -> Result<Vec<String>, WriteError> {
    let mut requests = vec![request.to_owned()];
    let mut seen = HashSet::from([request.to_owned()]);
    let mut at = 0;
    while at < requests.len() {
        let parent = requests[at].clone();
        for child in rec.children(&parent).map_err(read_error)? {
            if child.is(EXPECTATION) && seen.insert(child.id.clone()) {
                requests.push(child.id);
            }
        }
        at += 1;
    }
    Ok(requests)
}

#[allow(clippy::too_many_arguments)]
fn stop_evidence(
    tx: &mut Txn<'_>,
    request: &str,
    park: &str,
    owner: &str,
    held: &[String],
    stops: &[(CancelledRun, String)],
    at: f64,
    because: &str,
) -> Result<Vec<(String, String)>, WriteError> {
    let mut exact_park = false;
    tx.query(
        "SELECT 1 FROM operational WHERE id = ?1 AND act = 'work-parked' \
         AND actor = ?2 AND caused_by = ?3 LIMIT 1",
        &[Param::Text(park), Param::Text(owner), Param::Text(request)],
        &mut |_| {
            exact_park = true;
            Ok(Flow::Stop)
        },
    )?;
    if !exact_park {
        return Err(refused("the exact owner park is not in the record"));
    }
    let held: HashSet<&str> = held.iter().map(String::as_str).collect();
    let mut recorded = Vec::new();
    for (cancelled, id) in stops {
        if !held.contains(cancelled.expectation.as_str()) {
            return Err(refused(
                "a cancelled run is outside the parked request line",
            ));
        }
        let Some(start) = start(tx, &cancelled.run, &cancelled.expectation)? else {
            // Control is registered before the start transaction. A park can therefore cancel a
            // pre-start registration; there is no durable run for `execution-stop-asked` to name.
            continue;
        };
        fresh_id(tx, id)?;
        tx.append_act(&ActRecord {
            id: id.clone(),
            at,
            actor: owner.into(),
            act: "execution-stop-asked".into(),
            conversation: start.conversation,
            turn: start.turn,
            execution: start.execution,
            runtime: start.runtime,
            caused_by: Some(cancelled.run.clone()),
            because: Some(because.into()),
            ..ActRecord::default()
        })?;
        recorded.push((cancelled.run.clone(), id.clone()));
    }
    Ok(recorded)
}

struct Start {
    conversation: Option<String>,
    turn: Option<String>,
    execution: Option<String>,
    runtime: Option<String>,
}

fn start(tx: &mut Txn<'_>, run: &str, request: &str) -> Result<Option<Start>, WriteError> {
    let mut start = None;
    tx.query(
        "SELECT conversation, turn, execution, runtime FROM operational \
         WHERE id = ?1 AND act = 'execution-started' AND caused_by = ?2 LIMIT 1",
        &[Param::Text(run), Param::Text(request)],
        &mut |row| {
            start = Some(Start {
                conversation: row.value(0)?.text().map(str::to_owned),
                turn: row.value(1)?.text().map(str::to_owned),
                execution: row.value(2)?.text().map(str::to_owned),
                runtime: row.value(3)?.text().map(str::to_owned),
            });
            Ok(Flow::Stop)
        },
    )?;
    Ok(start)
}

fn fresh_id(tx: &mut Txn<'_>, id: &str) -> Result<(), WriteError> {
    if id.is_empty() {
        return Err(refused("an owner-stop record id is empty"));
    }
    let mut found = false;
    tx.query(
        "SELECT 1 FROM entry WHERE id = ?1 UNION ALL \
         SELECT 1 FROM operational WHERE id = ?1 LIMIT 1",
        &[Param::Text(id)],
        &mut |_| {
            found = true;
            Ok(Flow::Stop)
        },
    )?;
    if found {
        Err(refused(format!("owner-stop record id {id} is not fresh")))
    } else {
        Ok(())
    }
}

fn stopped_runs_many(prepared: &[PreparedStop], recorded: &[(String, String)]) -> Vec<StoppedRun> {
    prepared
        .iter()
        .map(|item| {
            let asked_act = recorded
                .iter()
                .find(|(run, _)| run == &item.cancelled.run)
                .map(|(_, id)| id.clone());
            StoppedRun {
                run: item.cancelled.run.clone(),
                request: item.cancelled.expectation.clone(),
                asked: true,
                asked_act,
            }
        })
        .collect()
}

fn read_error(stop: Stop) -> WriteError {
    match stop {
        Stop::Write(error) => error,
        Stop::Forward(detail) => {
            refused(format!("native owner stop could not read policy: {detail}"))
        }
    }
}

fn refused(detail: impl Into<String>) -> WriteError {
    WriteError::Refused {
        detail: detail.into(),
    }
}
