//! `GET` and `POST /api/runs/<run>/consent`: the owner's Permission Mode for one run and its task.
//!
//! Python's route (`web/__init__.py`, "a run's consent") ported as it answers: the consent in force
//! for the run (`consent.of_run`), what enforces it (`permissions.enforcement`), how a change reaches
//! the run (`permissions.change_effect`), every permission question answered (`consent.answered`)
//! and the run's execution mode (`mode.report`). A POST records the owner's change as `consent-set`
//! acts (the task's consent, public research, or tools for this run only), exactly as
//! `consent.set_task` / `set_research` / `set_run_tools` do, and calls `consent_changed()` inside
//! each writer job, so a question the run waits on is decided again under the new mode; a run whose
//! compiled rules are now too wide is stopped and restarted by `mars/stale.rs` after the commit.
//!
//! Authority is the route's: the owner's (the front gates every state-changing owner route before it
//! gets here), never a worker grant.

use std::path::Path;
use std::time::{Duration, Instant};

use mentis_ops::overlay::RunObservation;
use mentis_record::pyjson::{self, Py, dict};
use mentis_record::write::{ActRecord, WriteError, Writer};
use serde_json::Value;

use crate::artifacts::{InTxn, Rec, Stop};
use crate::mars::stale::RESTART_ASKED;

/// `permissions.RECHECK_S`: how long a change waits for the questions the run was asking.
const RECHECK: Duration = Duration::from_secs(3);

/// A refusal: the status and `{"error": ...}` words.
pub type Refused = (u16, String);

fn refused(words: impl Into<String>) -> Refused {
    (400, words.into())
}

/// The body of a refusal, as Python's `_BadRequest` words it.
pub fn refusal_body(status: u16, words: &str) -> String {
    let mut body = serde_json::Map::new();
    body.insert("error".into(), Value::String(words.to_owned()));
    if status == 400 {
        body.insert("kind".into(), Value::String("_BadRequest".into()));
    }
    Value::Object(body).to_string()
}

fn rd(stop: Stop) -> WriteError {
    match stop {
        Stop::Write(error) => error,
        Stop::Forward(why) => WriteError::Refused {
            detail: format!("the record could not be read natively: {why}"),
        },
    }
}

fn read_error(error: impl std::fmt::Display) -> Refused {
    (500, format!("the record could not be read: {error}"))
}

/// What this process holds of the run (`agents_runs().get(run)`).
#[derive(Clone, Debug)]
pub struct Held {
    pub held: bool,
    pub ended: bool,
    pub consent_applied: Py,
}

impl Held {
    pub fn of(row: Option<&RunObservation>) -> Held {
        let Some(row) = row else {
            return Held {
                held: false,
                ended: false,
                consent_applied: Py::None,
            };
        };
        Held {
            held: true,
            ended: row.ended_at.is_some(),
            consent_applied: row
                .consent_applied
                .as_ref()
                .and_then(|stored| pyjson::loads(stored.text()))
                .unwrap_or(Py::None),
        }
    }
}

/// `GET`: what is in force and every permission request answered.
pub fn get(writer: &Writer, root: &Path, run: &str, held: &Held) -> Result<String, Refused> {
    start_of(writer, root, run)?;
    answer(writer, root, run, held, &[])
}

/// `POST`: the owner's change, then the same answer.
pub fn post(
    writer: &Writer,
    root: &Path,
    run: &str,
    held: &Held,
    body: &Value,
    ids: &mut dyn FnMut() -> String,
    at: f64,
) -> Result<String, Refused> {
    let body = pyjson::loads(&body.to_string()).unwrap_or_else(|| dict::<0>([]));
    let start = start_of(writer, root, run)?;
    let owner = owner_of(writer, root)?;
    let Some(owner) = owner.filter(|owner| !owner.is_empty()) else {
        return Err(refused("this Brain has no owner to consent"));
    };
    let has = |key: &str| body.get(key).is_some();
    let changed = [
        "allow_tool",
        "revoke_tool",
        "research",
        "mode",
        "workspaces",
        "add_workspace",
        "categories",
    ]
    .iter()
    .any(|key| has(key));
    let truthy = |key: &str| body.get(key).is_some_and(Py::truthy);
    let now = consent_of(writer, root, run)?;
    let why = match body.get("why") {
        Some(Py::Str(text)) if !text.trim().is_empty() => text.trim().to_owned(),
        Some(Py::Str(_)) | None | Some(Py::None) => "changed from Fluid".to_owned(),
        Some(other) if !other.truthy() => "changed from Fluid".to_owned(),
        Some(other) => {
            let text = str_of(other);
            if text.trim().is_empty() {
                "changed from Fluid".to_owned()
            } else {
                text.trim().to_owned()
            }
        }
    };
    // What the run was asking when the change came: decided again by its own wait.
    let waiting = if changed {
        open_forms(writer, root, run)?
    } else {
        Vec::new()
    };
    let start_ref = start.clone();
    let record = |detail: Py, caused_by: String, id: String| -> Result<(), Refused> {
        let owner = owner.clone();
        let why = why.clone();
        let start = start_ref.clone();
        writer
            .run(move |tx| {
                crate::mars::permissions::consent_changed();
                tx.append_act(&ActRecord {
                    id,
                    at,
                    actor: owner,
                    act: "consent-set".into(),
                    conversation: start.conversation.clone(),
                    turn: start.turn.clone(),
                    execution: start.execution.clone(),
                    runtime: start.runtime.clone(),
                    because: Some(why),
                    caused_by: Some(caused_by),
                    detail: Some(detail),
                    ..ActRecord::default()
                })?;
                Ok(())
            })
            .map_err(|error| (500, format!("the change was not recorded: {error}")))
    };
    let request = start.caused_by.clone().filter(|request| !request.is_empty());
    let no_task = || refused(format!("{} carries no request, so it has no task consent", pyrepr(run)));
    if truthy("allow_tool") || truthy("revoke_tool") {
        let one = |key: &str| -> Py {
            match body.get(key) {
                Some(value) if value.truthy() => Py::List(vec![value.clone()]),
                _ => Py::List(Vec::new()),
            }
        };
        record(
            dict([
                ("scope", Py::str("run")),
                ("allow_tools", one("allow_tool")),
                ("revoke_tools", one("revoke_tool")),
            ]),
            run.to_owned(),
            ids(),
        )?;
    }
    if let Some(Py::Bool(on)) = body.get("research") {
        let Some(request) = request.clone() else {
            return Err(no_task());
        };
        record(
            dict([
                ("scope", Py::str("task")),
                ("run", Py::str(run)),
                ("research", Py::Bool(*on)),
            ]),
            request,
            ids(),
        )?;
    }
    if ["mode", "workspaces", "add_workspace", "categories"]
        .iter()
        .any(|key| has(key))
    {
        let mut task_ws: Py = Py::List(
            now.get("workspaces")
                .and_then(Py::as_list)
                .map(<[Py]>::to_vec)
                .unwrap_or_default(),
        );
        if let Some(said) = body.get("workspaces") {
            task_ws = said.clone();
        }
        if truthy("add_workspace") {
            // `[*task_ws, added]`: a text is spread into its characters, as Python does.
            let mut items = match &task_ws {
                Py::List(items) => items.clone(),
                Py::Str(text) => text.chars().map(|c| Py::str(c.to_string())).collect(),
                Py::Dict(fields) => fields.iter().map(|(key, _)| Py::str(key.as_str())).collect(),
                _ => return Err((500, "workspaces is not a list".to_owned())),
            };
            items.extend(body.get("add_workspace").cloned());
            task_ws = Py::List(items);
        }
        let workspaces = task_ws;
        let raw = dict([
            (
                "mode",
                body.get("mode")
                    .cloned()
                    .or_else(|| now.get("mode").cloned())
                    .unwrap_or(Py::None),
            ),
            ("workspaces", workspaces),
            (
                "categories",
                body.get("categories")
                    .cloned()
                    .or_else(|| now.get("categories").cloned())
                    .unwrap_or(Py::None),
            ),
        ]);
        let value = match mentis_ops::consent::owner_value(&raw) {
            Ok(Ok(value)) => value,
            Ok(Err(words)) => return Err(refused(words)),
            Err(error) => return Err((500, format!("the consent could not be checked: {error}"))),
        };
        let value = value.unwrap_or_else(|| {
            dict([
                ("mode", Py::str("ask")),
                ("workspaces", Py::List(Vec::new())),
                (
                    "categories",
                    now.get("categories").cloned().unwrap_or(Py::None),
                ),
            ])
        });
        let Some(request) = request else {
            return Err(no_task());
        };
        record(
            dict([
                ("scope", Py::str("task")),
                ("run", Py::str(run)),
                ("consent", value),
            ]),
            request,
            ids(),
        )?;
    }
    // A QUESTION THE RUN WAS WAITING ON is decided again under the change, by its own wait; the
    // answer says what became of it, read from the record.
    let waited = if changed {
        wait_decided(writer, root, run, &waiting)?
    } else {
        Vec::new()
    };
    answer(writer, root, run, held, &waited)
}

#[derive(Clone)]
struct Start {
    conversation: Option<String>,
    turn: Option<String>,
    execution: Option<String>,
    runtime: Option<String>,
    caused_by: Option<String>,
}

fn start_of(writer: &Writer, root: &Path, run: &str) -> Result<Start, Refused> {
    let (run_id, root) = (run.to_owned(), root.to_owned());
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            Ok(rec
                .act(Some(&run_id))
                .map_err(rd)?
                .filter(|act| act.is("execution-started"))
                .map(|act| Start {
                    conversation: act.conversation,
                    turn: act.turn,
                    execution: act.execution,
                    runtime: act.runtime,
                    caused_by: act.caused_by,
                }))
        })
        .map_err(read_error)?
        .ok_or_else(|| refused(format!("{} is not a recorded run", pyrepr(run))))
}

fn owner_of(writer: &Writer, root: &Path) -> Result<Option<String>, Refused> {
    let root = root.to_owned();
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            crate::turns::owner(&mut rec).map_err(rd)
        })
        .map_err(read_error)
}

/// `consent.of_run(cv, run)`, as the Rust reader presents it.
fn consent_of(writer: &Writer, root: &Path, run: &str) -> Result<Py, Refused> {
    let (run_id, root) = (run.to_owned(), root.to_owned());
    writer
        .run(move |tx| {
            const START: &str = concat!(
                "SELECT ",
                mentis_ops::act_columns!(),
                " FROM operational WHERE id = ?1 AND act = 'execution-started' LIMIT 1"
            );
            let mut start = None;
            tx.query(
                START,
                &[mentis_record::Param::Text(&run_id)],
                &mut |row| {
                    start = Some(mentis_ops::acts::Act::read(row, 0)?);
                    Ok(mentis_record::Flow::Stop)
                },
            )?;
            let Some(start) = start else {
                return Ok(Py::None);
            };
            let mut scope = InTxn { tx, n: 0 };
            let asked = mentis_ops::asked::asked_with(&mut scope, &start).map_err(|error| {
                mentis_record::write::WriteError::Refused {
                    detail: format!("the run's consent could not be read: {error}"),
                }
            })?;
            Ok(asked.get("consent").cloned().unwrap_or(Py::None))
        })
        .map_err(read_error)
}

/// The permission forms of the run no answer has yet been recorded for.
fn open_forms(writer: &Writer, root: &Path, run: &str) -> Result<Vec<String>, Refused> {
    let (run_id, root) = (run.to_owned(), root.to_owned());
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root);
            let acts = rec
                .children(&run_id)
                .map_err(rd)?;
            let answered: Vec<String> = acts
                .iter()
                .filter(|act| act.is("operation-answered"))
                .filter_map(|act| act.detail_text("form").ok().flatten())
                .collect();
            let mut forms = Vec::new();
            for form in rec
                .of_kind("decision-form")
                .map_err(rd)?
            {
                let ours = form
                    .detail_text("run")
                    .ok()
                    .flatten()
                    .is_some_and(|said| said == run_id);
                let permission = form
                    .detail_get("permission")
                    .ok()
                    .flatten()
                    .is_some_and(Py::truthy);
                if ours && permission && !answered.contains(&form.id) {
                    forms.push(form.id);
                }
            }
            Ok(forms)
        })
        .map_err(read_error)
}

/// `permissions.rechecked`: wait, at most `RECHECK`, until each form has been decided again.
fn wait_decided(
    writer: &Writer,
    root: &Path,
    run: &str,
    forms: &[String],
) -> Result<Vec<String>, Refused> {
    if forms.is_empty() {
        return Ok(Vec::new());
    }
    let end = Instant::now() + RECHECK;
    loop {
        let position = writer.commit_position();
        let open = open_forms(writer, root, run)?;
        if !forms.iter().any(|form| open.contains(form)) {
            break;
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() || writer.wait_for_commit_after(position, left).is_none() {
            break;
        }
    }
    Ok(forms.to_vec())
}

struct Read {
    consent: Py,
    operations: Vec<Py>,
    start_detail: Py,
    ended: bool,
    halting: bool,
    ack_at: Option<f64>,
}

fn read(writer: &Writer, root: &Path, run: &str) -> Result<Read, Refused> {
    let (run_id, root_path) = (run.to_owned(), root.to_owned());
    let consent = consent_of(writer, root, run)?;
    writer
        .run(move |tx| {
            let mut rec = Rec::new(tx, &root_path);
            let start = rec
                .act(Some(&run_id))
                .map_err(rd)?;
            let acts = rec
                .children(&run_id)
                .map_err(rd)?;
            let mut operations = Vec::new();
            for act in acts.iter().filter(|act| act.is("operation-answered")) {
                let mut row = dict([
                    ("id", Py::str(act.id.as_str())),
                    ("at", Py::Float(act.at)),
                ]);
                if let Py::Dict(fields) = &act.detail {
                    for (key, value) in fields {
                        row.set(key, value.clone());
                    }
                }
                operations.push(row);
            }
            let ended = acts.iter().any(|act| {
                mentis_ops::working_views::RUN_ENDS
                    .iter()
                    .any(|end| act.is(end))
            });
            let halting = !ended && acts.iter().any(|act| act.is(RESTART_ASKED));
            let start_detail = match &start {
                Some(act) => act.detail.clone(),
                None => Py::None,
            };
            let ack = start_detail
                .get("execution_mode")
                .and_then(|mode| mode.get("ack_act"))
                .and_then(Py::as_str)
                .map(str::to_owned);
            let ack_at = match ack {
                Some(ack) => rec
                    .act(Some(&ack))
                    .map_err(rd)?
                    .map(|act| act.at),
                None => None,
            };
            Ok(Read {
                consent,
                operations,
                start_detail,
                ended,
                halting,
                ack_at,
            })
        })
        .map_err(read_error)
}

fn answer(
    writer: &Writer,
    root: &Path,
    run: &str,
    held: &Held,
    waited: &[String],
) -> Result<String, Refused> {
    let got = read(writer, root, run)?;
    let mut consent = got.consent.clone();
    let applied = if held.consent_applied.truthy() {
        held.consent_applied.clone()
    } else {
        consent.get("applied").cloned().unwrap_or(Py::None)
    };
    consent.set("applied", applied.clone());
    consent.set("enforcement", enforcement(&applied));
    let answered_now: Vec<Py> = got
        .operations
        .iter()
        .filter(|op| {
            op.get("form")
                .and_then(Py::as_str)
                .is_some_and(|form| waited.iter().any(|w| w == form))
                && op.get("by").and_then(Py::as_str) != Some("owner")
        })
        .map(|op| {
            dict([
                ("form", op.get("form").cloned().unwrap_or(Py::None)),
                ("answer", op.get("answer").cloned().unwrap_or(Py::None)),
                ("by", op.get("by").cloned().unwrap_or(Py::None)),
                (
                    "summary",
                    op.get("operation")
                        .and_then(|operation| operation.get("summary"))
                        .cloned()
                        .unwrap_or(Py::None),
                ),
            ])
        })
        .collect();
    let live = held.held && !held.ended;
    let effect = change_effect(
        &applied,
        live,
        got.ended || held.ended,
        got.halting,
        &answered_now,
    );
    let body = dict([
        ("run", Py::str(run)),
        ("consent", consent),
        ("effect", effect),
        ("operations", Py::List(got.operations.clone())),
        ("execution", mode_report(&got, &applied)),
    ]);
    Ok(body.dumps())
}

/// `execution.mode.report(cv, run, applied)`.
fn mode_report(got: &Read, applied: &Py) -> Py {
    let recorded = got
        .start_detail
        .get("execution_mode")
        .filter(|mode| mode.is_dict())
        .cloned()
        .unwrap_or_else(|| dict::<0>([]));
    let mars = applied
        .get("execution_mode")
        .filter(|mode| mode.is_dict())
        .cloned()
        .unwrap_or_else(|| dict::<0>([]));
    let or = |first: Option<&Py>, second: Option<&Py>| -> Option<Py> {
        match first {
            Some(value) if value.truthy() => Some(value.clone()),
            _ => second.cloned(),
        }
    };
    let mode = or(recorded.get("effective"), mars.get("name")).unwrap_or(Py::None);
    let source = match recorded.get("source") {
        Some(source) if source.truthy() => source.clone(),
        _ => {
            if mode.truthy() {
                Py::str("runtime-default")
            } else {
                Py::None
            }
        }
    };
    let isolation = match or(mars.get("isolation"), recorded.get("isolation")) {
        Some(isolation) if isolation.truthy() => isolation,
        _ => Py::str(match mode.as_str() {
            Some("sandboxed") => "sandbox",
            Some("unrestricted-host") => "host",
            _ => "none-reported",
        }),
    };
    let acknowledged = match recorded.get("ack_act") {
        Some(ack) if ack.truthy() => dict([
            ("act", ack.clone()),
            ("at", got.ack_at.map_or(Py::None, Py::Float)),
        ]),
        _ => Py::None,
    };
    dict([
        ("mode", mode.clone()),
        ("source", source),
        (
            "mechanism",
            or(mars.get("mechanism"), recorded.get("mechanism")).unwrap_or(Py::None),
        ),
        ("isolation", isolation),
        (
            "permission_enforcement",
            or(
                mars.get("permission_enforcement"),
                recorded.get("permission_enforcement"),
            )
            .unwrap_or(Py::None),
        ),
        ("acknowledged", acknowledged),
        (
            "applied_by_mars",
            Py::Bool(mars.truthy() && mars.get("name") == Some(&mode)),
        ),
    ])
}

/// `permissions.enforcement(applied)`: what enforces a run's consent, in words, from MARS's report.
fn enforcement(applied: &Py) -> Py {
    let field = |name: &str| -> Option<&Py> { applied.get(name) };
    let by = field("enforced_by").and_then(Py::as_str);
    let rules = field("runtime_rules").filter(|rules| rules.is_dict());
    let mode = field("execution_mode").filter(|mode| mode.is_dict());
    if let Some(mode) = mode
        && mode.get("isolation").and_then(Py::as_str) == Some("host")
        && by == Some("none")
    {
        let mechanism = mode
            .get("mechanism")
            .filter(|m| m.truthy())
            .map_or_else(|| "its own unrestricted mode".to_owned(), str_of);
        return dict([
            ("by", Py::str("none")),
            ("enforced", Py::Bool(false)),
            (
                "execution_mode",
                mode.get("name").cloned().unwrap_or(Py::None),
            ),
            ("isolation", Py::str("host")),
            (
                "words",
                Py::str(format!(
                    "The runtime runs on the host without a sandbox and does not ask ({mechanism}): this Permission Mode is recorded, but the runtime does not enforce it. This is not container isolation; Mentis's own operations are still checked against the run's grant."
                )),
            ),
        ]);
    }
    let mut words = match by {
        Some("client") => "Every operation the runtime would ask about reaches Mentis, which decides it.",
        Some("sandbox+client") => "The runtime's own sandbox confines its writes to the run's workspaces and keeps it off the network; inside the sandbox it runs any command without asking, whatever kinds of operation the consent names (Mentis is not asked, and what it reads there is not decided by Mentis).",
        Some("sandbox") => "The runtime asks nothing: it is confined by its sandbox and the rules it was started with; Mentis decides nothing while it runs. Shell commands are allowed or refused as a whole before the turn; what its sandbox lets a command read inside the workspace is not decided by Mentis.",
        Some("none") => "The runtime neither asks nor is confined: this consent is recorded, but nothing enforces it.",
        _ => "Not reported: how this run's consent is enforced is not known.",
    }
    .to_owned();
    let enforced = matches!(by, Some("client" | "sandbox+client" | "sandbox"));
    let mut out = dict([
        (
            "by",
            field("enforced_by").cloned().unwrap_or(Py::None),
        ),
        ("enforced", Py::Bool(enforced)),
        ("words", Py::str("")),
    ]);
    let mut escalations = None;
    if by == Some("sandbox+client") {
        let to = field("escalations_to").filter(|to| to.truthy());
        escalations = Some(to.cloned().unwrap_or_else(|| Py::str("runtime-reviewer")));
        words.push_str(if to.and_then(Py::as_str) == Some("client") {
            " What it asks to do outside the sandbox reaches Mentis, which decides it by this consent."
        } else {
            " What it asks to do outside the sandbox goes to the runtime's own reviewer first, which may approve it without Mentis or the owner; only what that reviewer passes on reaches Mentis."
        });
    }
    let mut rules_out = None;
    if let Some(rules) = rules
        && rules.get("applied").is_some_and(Py::truthy)
    {
        rules_out = Some(dict([
            ("allow", rules.get("allow").cloned().unwrap_or(Py::None)),
            ("ask", rules.get("deny").cloned().unwrap_or(Py::None)),
            (
                "refuse",
                rules
                    .get("refuse")
                    .cloned()
                    .unwrap_or_else(|| Py::int(0)),
            ),
        ]));
        words.push_str(" Operations its compiled rules allow are decided by the runtime from those rules, and are recorded as they are seen.");
        if rules.get("refuse").is_some_and(Py::truthy) {
            words.push(' ');
            words.push_str(
                &crate::mars::tooling::SECRET_READ_PATH
                    .replace("your own", "its own")
                    .replace("you", "the agent"),
            );
            words.push_str(" Other protected files and locations are asked of the owner.");
        }
    }
    out.set("words", Py::str(words));
    if let Some(to) = escalations {
        // Python sets `escalations_to` before it extends the words: same keys, `words` stays third.
        out = reorder(out, to);
    }
    if let Some(rules) = rules_out {
        out.set("runtime_rules", rules);
    }
    out
}

/// Keys in Python's insertion order: by, enforced, words, escalations_to.
fn reorder(mut out: Py, to: Py) -> Py {
    out.set("escalations_to", to);
    out
}

/// `permissions.change_effect`: how the Permission Mode now in force reaches this run.
fn change_effect(applied: &Py, held: bool, ended: bool, halting: bool, answered: &[Py]) -> Py {
    let build = |state: &str, at: Option<&str>, words: &str| -> Py {
        let mut words = words.to_owned();
        if !answered.is_empty() {
            let said: Vec<String> = answered
                .iter()
                .map(|a| {
                    let summary = match a.get("summary") {
                        Some(summary) if summary.truthy() => str_of(summary),
                        _ => "a request".to_owned(),
                    };
                    let verdict = if a.get("answer").and_then(Py::as_str) == Some("allowed") {
                        "allowed"
                    } else {
                        "refused"
                    };
                    format!("{summary}: {verdict}")
                })
                .collect();
            words.push_str(&format!(
                " The request waiting for you was answered under it ({}).",
                said.join("; ")
            ));
        }
        dict([
            ("state", Py::str(state)),
            ("at", at.map_or(Py::None, Py::str)),
            ("words", Py::str(words)),
            ("answered_now", Py::List(answered.to_vec())),
        ])
    };
    if ended {
        return build(
            "pending",
            Some("next-run"),
            "This run has ended: the mode applies to this work's next run.",
        );
    }
    if halting {
        return build(
            "pending",
            Some("restart"),
            "This run is being stopped and started again fresh under it: its runtime was given rules wider than the new mode. Until it stops, every request it makes is refused.",
        );
    }
    if !held {
        return build(
            "unknown",
            None,
            "This server does not hold the run, so whether its runtime applies the change cannot be said here. Any request that reaches Mentis is decided by it.",
        );
    }
    if !applied.is_dict() {
        return build(
            "pending",
            Some("session-open"),
            "Its session is still opening. It is given the mode in force when it opens.",
        );
    }
    match applied.get("enforced_by").and_then(Py::as_str) {
        Some("client") => build(
            "applied",
            Some("next-request"),
            "In force now: the run's next permission request is decided by it.",
        ),
        Some("sandbox+client") => {
            if applied.get("escalations_to").and_then(Py::as_str) == Some("client") {
                build(
                    "applied",
                    Some("next-request"),
                    "In force for what reaches Mentis: the run's next request to leave its sandbox is decided by it. Inside its sandbox the runtime runs commands without asking, as before.",
                )
            } else {
                build(
                    "pending",
                    Some("next-run"),
                    "Its runtime's own reviewer answers this run's requests, so the change takes effect from this work's next run. Anything that does reach Mentis now is decided by it.",
                )
            }
        }
        Some("sandbox") => build(
            "pending",
            Some("next-run"),
            "Its runtime was given its rules when this run started and cannot be given new ones while it works. The change takes effect from this work's next run.",
        ),
        Some("none") => build(
            "unsupported",
            None,
            "Not enforced: this runtime neither asks nor is confined, so the mode is recorded but nothing applies it to this run.",
        ),
        _ => build(
            "unknown",
            None,
            "MARS did not say how this run's mode is enforced, so whether the change applies cannot be said.",
        ),
    }
}

fn str_of(value: &Py) -> String {
    match value {
        Py::Str(text) => text.clone(),
        other => other.dumps(),
    }
}

fn pyrepr(text: &str) -> String {
    pyjson::repr(text).unwrap_or_else(|| format!("'{text}'"))
}
