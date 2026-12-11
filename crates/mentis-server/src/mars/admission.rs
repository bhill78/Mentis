//! Record-derived admission for a native dispatch hand-off.
//!
//! A production caller names only the durable request.  Everything that can affect what runs or
//! where it runs is read here at one writer position, then the same projection is checked again in
//! the `execution-started` transaction.  This is deliberately before node/runtime selection.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::pyjson::{self, Py};
use mentis_record::write::{Txn, WriteError, Writer};
use mentis_record::{Flow, Param};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::artifacts::{Act, Rec, Stop, standings};
use crate::session_work::{assigned_carrier, governed_named};
use crate::turns::{authority_for_start, owner};

use super::{mode, model, quota};

const ASSIGNED: &str = "expectation-assigned";
const REASSIGNED: &str = "work-reassigned";
const RETRIED: &str = "work-retried";
const RUNTIME_BOUND: &str = "runtime-bound";
/// `dispatch.CLI_RUNTIME_SOURCE`: a CLI Participant's own runtime, bound because it is who that
/// Participant is (D2).
pub(crate) const CLI_RUNTIME_SOURCE: &str = "participant-runtime";
const ROUTED: &str = "agent-request-routed";
pub const ENTRIES_OF_KIND: &str =
    "SELECT id FROM entry WHERE +family = 'entry' AND def_name = ?1 ORDER BY seq";
pub const RUNTIME_DEFAULTS_READ: &str = "SELECT id, body, recorded_at FROM entry \
     WHERE def_name = 'runtime-default' ORDER BY seq";

#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeDefault {
    pub declaration: String,
    pub runtime: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreviousReply {
    pub run: String,
    pub participant: String,
    /// Who replied, by name, when it was not the participant being dispatched.
    pub by: Option<String>,
    pub text: String,
    /// The reply Turn the text was read from, so a cut reply names what to `resolve`; `None`
    /// when it came from the run's own `final_text`.
    pub turn: Option<String>,
}

/// A fresh run of work restarted after context invalidation (`work-restarted`) or continued by
/// supervision / bounded continuation.
#[derive(Clone, Debug, PartialEq)]
pub struct Restarted {
    /// What the run is told first.
    pub notice: String,
    /// The owner's follow-ups shown to the stopped session while it worked, as lines.
    pub shown: Vec<String>,
    /// Why the start says it was dispatched.
    pub because: String,
}

/// Where the Work a request continues is (distaccept E-15), read from the requests it continues
/// (`caused_by`, nearest first): placement only, never what the work may do.
#[derive(Clone, Debug, PartialEq)]
pub enum WorkPlace {
    /// The repository the nearest request it continues declared, as recorded there: placed on any
    /// node that holds it, as a repository the request declared itself is.
    Declared { repository: Py, from: String },
    /// Where this participant's latest run of the nearest request it continues ran (the start's
    /// `workspace`, on its `node`): the continuation runs in that workspace on that node.
    Ran {
        workspace: String,
        node: String,
        run: String,
    },
}

/// Whether a request's `repository` names a directory to place the work by (a path, or a mapping
/// with a `path`), rather than only describing the work (`{review_of: ...}`).
pub fn names_a_place(repository: &Py) -> bool {
    match repository {
        Py::Str(_) => true,
        Py::Dict(_) => repository.get("path").and_then(Py::as_str).is_some(),
        _ => false,
    }
}

/// The most requests walked back for [`WorkPlace`].
const LINEAGE_MOST: usize = 16;

/// [`WorkPlace`] of `request`, walking back through the requests it continues; `None` where none
/// declares a repository and none was run by `participant` with a recorded workspace.
fn inherited_place(
    rec: &mut Rec<'_, '_>,
    request: &Act,
    participant: &str,
) -> Result<Option<WorkPlace>, WriteError> {
    let mut next = request.caused_by.clone();
    let mut seen = vec![request.id.clone()];
    while let Some(id) = next.take() {
        if seen.len() > LINEAGE_MOST || seen.contains(&id) {
            break;
        }
        seen.push(id.clone());
        let Some(earlier) = rec.expectation(Some(&id)).map_err(policy_read)? else {
            break;
        };
        // Only a repository that names a directory places the work; metadata such as a review's
        // `{review_of: ...}` names no place, so the walk goes on to where the Work ran (rev3).
        if let Some(repository) = earlier
            .detail_get("repository")
            .map_err(policy_read)?
            .filter(|value| names_a_place(value))
        {
            return Ok(Some(WorkPlace::Declared {
                repository: repository.clone(),
                from: earlier.id.clone(),
            }));
        }
        let ran = rec
            .children(&earlier.id)
            .map_err(policy_read)?
            .into_iter()
            .filter(|act| act.is("execution-started") && act.actor.as_deref() == Some(participant))
            .max_by_key(|act| act.seq);
        if let Some(run) = ran
            && let Some(workspace) = run
                .detail_get("workspace")
                .map_err(policy_read)?
                .and_then(Py::as_str)
                .filter(|workspace| !workspace.is_empty())
        {
            let node = run
                .detail_get("node")
                .map_err(policy_read)?
                .and_then(Py::as_str)
                .filter(|node| !node.is_empty())
                .unwrap_or(super::LOCAL)
                .to_owned();
            // A workspace of this machine that is gone (a removed worktree) keeps nothing here.
            if node == super::LOCAL && !std::path::Path::new(workspace).is_dir() {
                return Ok(None);
            }
            return Ok(Some(WorkPlace::Ran {
                workspace: workspace.to_owned(),
                node,
                run: run.id.clone(),
            }));
        }
        next = earlier.caused_by.clone();
    }
    Ok(None)
}

/// What admission counted and checked while it made the run's notes, kept for the delivery plan
/// only: nothing of the prompt is built from it, and no text of the notes is kept.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Noted {
    /// How many post openings the posts block shortened (`POST_OPENING`), counted where each is
    /// cut; `None` where the block was not read.
    pub posts_openings: Option<usize>,
    /// Whether the reply target's opening was shortened (`OPENING`): 0 or 1; `None` where it was
    /// not read.
    pub reply_target_opening: Option<usize>,
    /// The references "the work above yours" names, from the lineage items it was rendered from
    /// (`lineage::plan_refs`): id, kind, route, required, accessibility checked.
    pub above_refs: Vec<Py>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Authored {
    pub expectation: String,
    pub conversation: String,
    pub turn: String,
    pub participant: String,
    /// The newest unconsumed `work-resumed`, when this hand-off is a continuation.
    pub resumed_from: Option<String>,
    pub resume_detail: Option<Py>,
    /// What the resumed run is told it was resumed with (`resume_dispatch`'s words), where this
    /// reads every record they name.
    pub resume_words: Option<crate::resumption::Told>,
    /// What the run is told of the post its request replies to (`threads.reply_target_block`),
    /// or empty: it replies to nothing, or a record it names is not read here.
    pub replying: String,
    /// The objects the request's asking Turns reference, as a note of the prompt
    /// (`objectref.context_lines`), or empty: none, or they were not read ahead.
    pub objects: String,
    /// The posts delegated work answers to, as a note of the prompt (`posts_lines`), or empty.
    pub posts: String,
    /// "# The work above yours" (`lineage::above_block`, delivery correction C1/C2/C4), a note
    /// of the prompt's situation labelled `situation:above`, or empty: nothing is above it (it
    /// was neither handed out nor continues a request).
    pub above: String,
    /// Why the run must not start: an item it was handed as `required` is not accessible to it
    /// (`lineage::required_refusal`, delivery correction A-4), checked at every start and
    /// continuation.
    pub required_missing: Option<String>,
    /// Why the run must not start as this Participant: a CLI Participant bound or defaulted to a
    /// runtime that is not its own, or with none of its own (D2, `session_identity.dispatch_refusal`).
    pub cli_refused: Option<String>,
    /// Where the run executes and how it reaches Mentis (delivery correction A1/R2), as its
    /// "# What this run may do" says: set by the hand-off once the node is selected, empty until
    /// then (the authority section then says the place is not known).
    pub runs_on: String,
    /// The artifacts it may read, as a note of the prompt (`_offer`), or empty.
    pub offered: String,
    /// The references `offered` names, as the door's own admission listed them (observability:
    /// the delivery plan names them; nothing of the prompt is built from this).
    pub offered_refs: Vec<String>,
    /// What making the notes above counted and checked, for the delivery plan only.
    pub noted: Noted,
    pub restarted: Option<Restarted>,
    pub previous_reply: Option<PreviousReply>,
    pub by_owner: bool,
    pub work: String,
    pub persona: Option<String>,
    pub review: bool,
    /// What selection is told of review work (`review_signal`'s words), or empty.
    pub review_said: String,
    pub avoid_runtime: Option<String>,
    pub review_default_yields: bool,
    pub runtime_default: Option<RuntimeDefault>,
    pub runtime: Option<String>,
    /// The execution node the request named (`constraints.node`): that node or a refusal.
    pub node: Option<String>,
    pub runtime_source: Option<String>,
    pub runtime_binding: Option<String>,
    pub runtime_declaration: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub requires: Vec<String>,
    pub governed: Vec<String>,
    pub governing: Vec<Governed>,
    pub routing: Option<Py>,
    pub constraints: Option<Py>,
    pub repository: Option<Py>,
    /// Where the Work this request continues is, when the request names neither a repository nor
    /// a node (distaccept E-15): placement keeps the continuation there. Never authority.
    pub inherited: Option<WorkPlace>,
    pub execution_mode: Option<mode::Selection>,
    pub managed: Option<Py>,
    /// What the owner opened for this one managed exchange, each as the run is told it
    /// (`message_context.authorized`).
    pub managed_opens: Vec<String>,
    pub need: model::Need,
    pub exploratory: bool,
    pub standing: Vec<Value>,
    pub quota_holds: Vec<quota::Hold>,
    pub auth_holds: Vec<super::auth::Hold>,
    /// The owner's capacity policy in force (`capacity-policy-set`), if one is recorded.
    pub capacity_policy: Option<super::capacity_policy::Policy>,
    /// Comparable recorded work, where selection itself decides (`dispatch`'s `evidence_now`).
    pub evidence: Option<mentis_ops::evidence::Evidence>,
    pub authority: Py,
    /// The follow-up permission in force for this work, as the run is told it.
    pub follow_up_note: Option<String>,
    /// Why a run must not start: a changed Workflow would let the work do more than it could.
    pub workflow_widened: Option<String>,
    /// What a run of a request whose Workflow changed is told about it.
    pub workflow_line: Option<String>,
    /// Exact non-secret record projection installed on the proposed start and re-read at send 1.
    pub projection: Py,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Governed {
    pub id: String,
    pub kind: String,
    pub body: Py,
    pub governs: bool,
    pub persona: bool,
}

pub fn read(
    writer: &Writer,
    root: impl AsRef<Path>,
    expectation: impl Into<String>,
) -> Result<Authored, String> {
    read_with_objects(writer, root, expectation, None)
}

/// [`read`], with what the engine said of the object references the request's asking Turns carry
/// (`objectref::prepare`, read before this job): the run is told them and offered what they hold.
pub fn read_with_objects(
    writer: &Writer,
    root: impl AsRef<Path>,
    expectation: impl Into<String>,
    objects: Option<crate::objectref::Prepared>,
) -> Result<Authored, String> {
    let root = root.as_ref().to_path_buf();
    let expectation = expectation.into();
    if expectation.is_empty() {
        return Err("a native dispatch hand-off needs its durable request".into());
    }
    writer
        .run(move |tx| read_in(tx, &root, &expectation, Notes::Compose(objects.as_ref())))
        .map_err(|error| format!("native dispatch admission could not be read: {error}"))
}

/// WHAT THE RUN MAY READ, OFFERED BY REFERENCE: exactly what the door admits, by the same
/// function, for the request and the governing material it was `delivered`; then THE OBJECTS
/// THE REQUEST REFERENCES, one each, as the author selected them: a held one is among what is
/// offered, a Markdown one is told by its source, and one that does not resolve is said to.
/// Where what was offered is not known, a held one could not be said truly, so the note is left
/// out rather than told wrong. (offered note, objects note, the ids offered — for the run's
/// delivery plan; empty where they were not listed).
pub(crate) fn told_notes(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    prepared: Option<&crate::objectref::Prepared>,
    delivered: Vec<String>,
) -> Result<(String, String, Vec<String>), WriteError> {
    let (offered, offered_refs) = match crate::artifacts::offered(rec, expectation, delivered) {
        Ok((note, refs)) => (note, Some(refs)),
        Err(crate::artifacts::Stop::Forward(why)) => {
            eprintln!("the artifacts {expectation} may read are not listed: {why}");
            (String::new(), None)
        }
        Err(crate::artifacts::Stop::Write(error)) => return Err(error),
    };
    let objects = match (prepared, offered_refs.as_deref()) {
        (Some(prepared), offered) if !prepared.refs.is_empty() => {
            let holds = prepared
                .refs
                .iter()
                .any(|c| c.get("artifact").is_some_and(Py::truthy));
            match (offered, holds) {
                (None, true) => {
                    eprintln!(
                        "the objects {expectation} references are not told: what it may read was not listed"
                    );
                    String::new()
                }
                (offered, _) => {
                    match crate::objectref::context_lines(&prepared.refs, offered.unwrap_or(&[])) {
                        Ok(note) => note,
                        Err(crate::artifacts::Stop::Forward(why)) => {
                            eprintln!("the objects {expectation} references are not told: {why}");
                            String::new()
                        }
                        Err(crate::artifacts::Stop::Write(error)) => return Err(error),
                    }
                }
            }
        }
        _ => String::new(),
    };
    Ok((offered, objects, offered_refs.unwrap_or_default()))
}

/// Whether the admission is read to compose a run (with the notes only the prompt reads), or to
/// verify its projection at the start.
#[derive(Clone, Copy)]
enum Notes<'a> {
    Verify,
    Compose(Option<&'a crate::objectref::Prepared>),
}

pub(crate) fn verify(
    tx: &mut Txn<'_>,
    root: &Path,
    expectation: &str,
    expected: &Py,
) -> Result<(), WriteError> {
    let current = read_in(tx, root, expectation, Notes::Verify)?.projection;
    if &current != expected {
        return Err(refused(
            "the request's authored dispatch facts changed before the native start",
        ));
    }
    Ok(())
}

fn read_in(
    tx: &mut Txn<'_>,
    root: &Path,
    expectation: &str,
    notes: Notes<'_>,
) -> Result<Authored, WriteError> {
    let mut rec = Rec::new(tx, root);
    if let Notes::Compose(Some(objects)) = notes {
        rec.objects = Some(objects.readings.clone());
    }
    let exp = rec
        .expectation(Some(expectation))
        .map_err(policy_read)?
        .ok_or_else(|| refused("the native hand-off does not name a request"))?;
    let conversation = required(exp.conversation.clone(), "request Conversation")?;
    let turn = required(exp.turn.clone(), "request Turn")?;
    let (participant, _) = assigned_carrier(&mut rec, &exp).map_err(policy_read)?;
    let participant = required(participant, "request's current carrier")?;
    let owner = owner(&mut rec).map_err(policy_read)?;
    let by_owner = owner.as_deref() == exp.actor.as_deref();
    let work = rec
        .presented_flow_text(&turn)
        .map_err(policy_read)?
        .filter(|work| !work.trim().is_empty())
        .ok_or_else(|| refused("the request's authored Turn is deleted or empty"))?;
    let children = rec.children(expectation).map_err(policy_read)?;
    // What used up the last hand-off: a start, or a failure recorded before one. After either, the
    // next dispatch of this request is not that resumption (a retry is a fresh run).
    let mut spent = 0;
    for act in &children {
        let used = act.is("execution-started")
            || (act.is("delivery-failed")
                && act
                    .detail_get("before_execution_started")
                    .map_err(policy_read)?
                    == Some(&Py::Bool(true)));
        if used {
            spent = spent.max(act.seq);
        }
    }
    // A CONTINUATION IS A RESUMPTION `claim_resumption` RECORDED. `resume_intake` writes the same
    // act name for a request intake could not assign (detail `resumes`, the unresolved act): that
    // request has never run, its dispatch carries no `resumed_from`, and Python's dispatcher ran
    // it as a first run. Read as a continuation it could never start: the hand-off would not
    // match the record.
    let mut resumed_from = None;
    for act in children
        .iter()
        .filter(|act| act.is("work-resumed") && act.seq > spent)
    {
        if act.detail_get("resumes").map_err(policy_read)?.is_none() {
            resumed_from = Some(act.id.clone());
        }
    }
    let mut resume_detail = resumed_from.as_ref().and_then(|id| {
        children
            .iter()
            .find(|act| &act.id == id)
            .map(|act| act.detail.clone())
    });
    let mut resumption = resumed_from.clone();
    let restarted = if resumed_from.is_none() {
        restarted(&mut rec, &children, &mut resume_detail, &mut resumption)?
    } else {
        None
    };
    let resume_words = match resumption.as_deref() {
        Some(act) => match crate::resumption::resume_words(&mut rec, expectation, act) {
            Ok(told) => Some(told),
            Err(crate::artifacts::Stop::Forward(why)) => {
                eprintln!(
                    "the resumption {act} is told as its record: its words were not read ({why})"
                );
                None
            }
            Err(crate::artifacts::Stop::Write(error)) => return Err(error),
        },
        None => None,
    };
    let previous_reply = if resumed_from.is_some() || restarted.is_some() {
        previous_reply(&mut rec, &children, &participant)?
    } else {
        None
    };
    let mut noted = Noted::default();
    let replying = match crate::resumption::reply_target_counted(&mut rec, expectation) {
        Ok((told, cut)) => {
            noted.reply_target_opening = Some(cut);
            told
        }
        Err(crate::artifacts::Stop::Forward(why)) => {
            eprintln!("the post {expectation} replies to is not told: it was not read ({why})");
            String::new()
        }
        Err(crate::artifacts::Stop::Write(error)) => return Err(error),
    };
    let posts = match crate::resumption::referenced_posts_counted(&mut rec, expectation) {
        Ok((told, cut)) => {
            noted.posts_openings = Some(cut);
            told
        }
        Err(crate::artifacts::Stop::Forward(why)) => {
            eprintln!("the posts {expectation} answers to are not told: not read ({why})");
            String::new()
        }
        Err(crate::artifacts::Stop::Write(error)) => return Err(error),
    };
    let above = match crate::lineage::above_told(&mut rec, expectation) {
        Ok((told, items)) => {
            noted.above_refs = crate::lineage::plan_refs(&items);
            told
        }
        Err(crate::artifacts::Stop::Forward(why)) => {
            eprintln!("the work above {expectation} is not told: not read ({why})");
            String::new()
        }
        Err(crate::artifacts::Stop::Write(error)) => return Err(error),
    };
    // A required item that cannot be checked is not established: the start is refused.
    let required_missing = match crate::lineage::required_refusal(&mut rec, expectation) {
        Ok(missing) => missing,
        Err(crate::artifacts::Stop::Forward(why)) => Some(format!(
            "the information this work was handed as required could not be checked: {why}"
        )),
        Err(crate::artifacts::Stop::Write(error)) => return Err(error),
    };
    let governed = governed_named(&mut rec, &exp)
        .map_err(policy_read)?
        .into_iter()
        .map(|value| {
            value
                .as_str()
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| refused("governed material references must be non-empty text"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let scope = picked_scope(&children).unwrap_or(&exp);
    let constraints = object(
        scope.detail_get("constraints").map_err(policy_read)?,
        "constraints",
    )?;
    let routing = object(scope.detail_get("routing").map_err(policy_read)?, "routing")?;
    let repository = scope
        .detail_get("repository")
        .map_err(policy_read)?
        .cloned()
        .filter(Py::truthy);
    let persona = run_persona(&mut rec, &exp, &children, &participant)?;
    let model = optional_field(constraints.as_ref(), "model")?;
    let effort = optional_field(constraints.as_ref(), "effort")?;
    let node = optional_field(constraints.as_ref(), "node")?;
    // Placement only: a request that names its own repository or node is placed by what it names.
    let inherited = if !repository.as_ref().is_some_and(names_a_place) && node.is_none() {
        inherited_place(&mut rec, &exp, &participant)?
    } else {
        None
    };
    let need = model_need(routing.as_ref())?;
    let exploratory = exploratory(routing.as_ref(), &need);
    let mut requires = string_list(exp.detail_get("requires").map_err(policy_read)?, "requires")?;
    requires.extend(string_list(
        constraints.as_ref().and_then(|value| value.get("requires")),
        "constraints.requires",
    )?);
    for child in &children {
        if child.is(REASSIGNED) {
            requires.extend(string_list(
                child.detail_get("to_requires").map_err(policy_read)?,
                "to_requires",
            )?);
        }
    }
    // A finding the owner chose to pursue is first run as any request addressed to nobody is
    // (`posting.pursue_chosen`): by a runtime that can call Mentis.
    if children
        .iter()
        .any(|act| act.is(ASSIGNED) && act.detail_get("chosen_in").ok().flatten().is_some())
        && !children.iter().any(|act| act.is("execution-started"))
    {
        requires.insert(0, "call_mentis_tools".into());
    }
    requires.retain(|item| !item.is_empty());
    let mut unique = Vec::new();
    for item in requires {
        if !unique.contains(&item) {
            unique.push(item);
        }
    }
    let (mut runtime, mut runtime_source, runtime_binding, runtime_declaration) =
        runtime_binding(&children, constraints.as_ref(), expectation)?;
    let ReviewSignal {
        review,
        said: review_said,
        avoid_runtime,
        avoid_participant: _,
        default_yields: review_default_yields,
    } = review_signal(&mut rec, persona.as_deref(), repository.as_ref())?;
    let mut runtime_default = if runtime.is_none() {
        runtime_default(&mut rec, &participant)?
    } else {
        None
    };
    if runtime_default
        .as_ref()
        .is_some_and(|declared| declared.runtime.is_none())
    {
        runtime_source = Some("declared-auto".into());
    }
    // A CLI PARTICIPANT RUNS ON ITS OWN RUNTIME, OR NOT AT ALL (D2, 2026-12-11;
    // `dispatch._dispatch`, `session_identity.dispatch_refusal`): bound to nothing else, it is bound
    // to the runtime its sessions are (`participant-runtime`, never a preference capacity moves);
    // bound or defaulted to another, or with no runtime of its own (@ManualSession), its start is
    // refused before anything is selected.
    let mut cli_refused = None;
    if let Some(own) =
        crate::session_grant::cli_runtime(&mut rec, &participant).map_err(policy_read)?
    {
        let other = runtime.clone().or_else(|| {
            runtime_default
                .as_ref()
                .and_then(|declared| declared.runtime.clone())
        });
        match own {
            Some(own) if other.as_ref().is_none_or(|other| *other == own) => {
                if runtime.is_none() {
                    runtime = Some(own);
                    runtime_source = Some(CLI_RUNTIME_SOURCE.into());
                    runtime_default = None;
                }
            }
            own => {
                let name = crate::contribute::alias(&mut rec, &participant).map_err(policy_read)?;
                let name = if name.is_empty() { participant.clone() } else { name };
                let (why, _, _) = crate::session_grant::not_dispatchable(
                    &name,
                    other.as_deref(),
                    own.as_deref(),
                );
                cli_refused = Some(why);
            }
        }
    }
    let authority = authority_for_start(&mut rec, expectation).map_err(policy_read)?;
    let follow_up_note = follow_up_note(&mut rec, expectation)?;
    // A WORKFLOW CHANGE NEVER WIDENS WHAT WORK MAY DO: a comparison that cannot be made refuses.
    let workflow_widened = match super::workflow::authority_widened(&mut rec, expectation) {
        Ok(widened) => widened,
        Err(Stop::Write(error)) => return Err(error),
        Err(Stop::Forward(why)) => Some(format!(
            "what this work may do could not be compared with what it could do when its Workflow changed: {why}"
        )),
    };
    let workflow_line =
        super::workflow::authority_line(&mut rec, expectation).map_err(policy_read)?;
    let managed = managed_context(&mut rec, &turn)?;
    let managed_opens = match managed.as_ref() {
        Some(context) => authorized(&mut rec, context, owner.as_deref())?,
        None => Vec::new(),
    };
    let execution_mode = execution_mode(&mut rec, expectation, owner.as_deref())?;
    let governing = governing_components(&mut rec, &conversation, persona.as_deref(), &governed)?;
    let standing = model::standing(&mut rec.tx)?;
    let quota_holds = quota::read(&mut rec.tx, now())?;
    let auth_holds = super::auth::read(&mut rec.tx, now())?;
    // COMPARABLE RECORDED WORK, read here beside the holds and standing (bounded:
    // `evidence::comparable`), only where selection decides among runtimes itself: nothing named.
    // What cannot be read is no evidence, and selection chooses as it always did.
    let evidence = if runtime.is_none() && model.is_none() {
        let mut scope = crate::artifacts::InTxn {
            tx: &mut rec.tx,
            n: 0,
        };
        match mentis_ops::evidence::work_profile(&mut scope, expectation) {
            Ok(Some(profile)) => {
                mentis_ops::evidence::comparable(&mut scope, &profile, Some(expectation))
                    .ok()
                    .map(|tallies| mentis_ops::evidence::Evidence { profile, tallies })
            }
            _ => None,
        }
    } else {
        None
    };
    let mut capacity_policy = super::capacity_policy::read(&mut rec.tx, owner.as_deref())?;
    // MEASURED WEIGHTS where the owner's policy is in force and states none for a model (evidsel
    // (C)): what recent reported runs drew (`evidence::draws`, bounded), the work being placed first.
    // The owner's stated weights always win; nothing measured, the default 1.0 stands.
    if let Some(policy) = capacity_policy.as_mut().filter(|policy| !policy.is_empty()) {
        let mut scope = crate::artifacts::InTxn {
            tx: &mut rec.tx,
            n: 0,
        };
        if let Ok(draws) =
            mentis_ops::evidence::draws(&mut scope, evidence.as_ref().map(|e| &e.profile))
        {
            policy.measured = super::capacity_policy::measure(&draws);
        }
    }
    let mut projection = projection(
        expectation,
        &conversation,
        &turn,
        &participant,
        resumed_from.as_deref(),
        resume_detail.as_ref(),
        previous_reply.as_ref(),
        &work,
        persona.as_deref(),
        review,
        avoid_runtime.as_deref(),
        review_default_yields,
        runtime_default.as_ref(),
        runtime.as_deref(),
        runtime_source.as_deref(),
        runtime_binding.as_deref(),
        runtime_declaration.as_deref(),
        model.as_deref(),
        effort.as_deref(),
        &unique,
        &governed,
        &governing,
        routing.as_ref(),
        constraints.as_ref(),
        repository.as_ref(),
        execution_mode.as_ref(),
        managed.as_ref(),
        &quota_holds,
        &auth_holds,
        &authority,
    );
    projection.set("workflow_line", Py::opt_str(workflow_line.as_deref()));
    if let Some(restarted) = restarted.as_ref() {
        projection.set("restarted", Py::str(&restarted.because));
    }
    // WHAT THIS RUN WAS GIVEN, OFFERED BY REFERENCE: exactly what the door admits, by the same
    // function, for the request and the governing material it is told.
    let told: Vec<String> = governing
        .iter()
        .filter(|component| component.governs)
        .map(|component| component.id.clone())
        .collect();
    // Only the prompt reads them: a start's verification compares the projection alone. A
    // composed run is offered by what its composition delivered (`governance::compose`), which
    // replaces these; they stand for a prompt composed without one.
    let (offered, objects, offered_refs) = match notes {
        Notes::Verify => (String::new(), String::new(), Vec::new()),
        Notes::Compose(prepared) => told_notes(&mut rec, expectation, prepared, told)?,
    };
    Ok(Authored {
        expectation: expectation.to_owned(),
        conversation,
        turn,
        participant,
        resumed_from,
        resume_detail,
        resume_words,
        replying,
        objects,
        posts,
        above,
        runs_on: String::new(),
        required_missing,
        cli_refused,
        offered,
        offered_refs,
        noted,
        restarted,
        previous_reply,
        by_owner,
        work,
        persona,
        review,
        review_said,
        avoid_runtime,
        review_default_yields,
        runtime_default,
        runtime,
        node,
        runtime_source,
        runtime_binding,
        runtime_declaration,
        model,
        effort,
        requires: unique,
        governed,
        governing,
        routing,
        constraints,
        repository,
        inherited,
        execution_mode,
        managed,
        managed_opens,
        need,
        exploratory,
        standing,
        quota_holds,
        auth_holds,
        capacity_policy,
        evidence,
        authority,
        follow_up_note,
        workflow_widened,
        workflow_line,
        projection,
    })
}

/// What the run is told of the owner's follow-up permission, when it is more than asking.
fn follow_up_note(rec: &mut Rec<'_, '_>, expectation: &str) -> Result<Option<String>, WriteError> {
    use crate::turns::FollowUp;
    let depth = match crate::turns::follow_up_for(rec, expectation).map_err(policy_read)? {
        FollowUp::Ask => return Ok(None),
        FollowUp::Unrestricted => None,
        FollowUp::Depth(depth) => Some(depth),
    };
    let (_, generation) = crate::session_work::discovery(rec, expectation).map_err(policy_read)?;
    Ok(Some(super::prompt::follow_up_note(depth, generation)))
}

fn picked_scope(children: &[Act]) -> Option<&Act> {
    children.iter().rev().find(|act| {
        act.is(ASSIGNED)
            && act
                .detail_get("picked_up_under")
                .ok()
                .flatten()
                .is_some_and(Py::truthy)
    })
}

/// THE PERSONA A RUN OF THIS REQUEST WEARS, from the record, in the order the Python dispatcher's
/// callers read it for it: the newest assignment that names one; the delegation that handed the
/// work out (a delegated child's Persona is on its `work-delegated` act and nowhere else); the
/// request's own; and the one this carrier's latest run of it was started with (a Persona chosen
/// when posting is recorded on the start alone).
fn run_persona(
    rec: &mut Rec<'_, '_>,
    exp: &Act,
    children: &[Act],
    carrier: &str,
) -> Result<Option<String>, WriteError> {
    if let Some(assigned) = newest_persona(children.iter().filter(|act| act.is(ASSIGNED))) {
        return Ok(Some(assigned));
    }
    // `delegated_persona`: under the request that caused it, and under any that picked it up.
    let mut under: Vec<String> = exp.caused_by.clone().into_iter().collect();
    for act in children.iter().filter(|act| act.is(ASSIGNED)) {
        if let Some(picked) = act
            .detail_get("picked_up_under")
            .map_err(policy_read)?
            .and_then(text)
        {
            under.push(picked.to_owned());
        }
    }
    let mut delegations: Vec<Act> = Vec::new();
    let mut read: Vec<&String> = Vec::new();
    for parent in under.iter().filter(|parent| !parent.is_empty()) {
        if read.contains(&parent) {
            continue;
        }
        read.push(parent);
        for act in rec.children(parent).map_err(policy_read)? {
            if act.is("work-delegated") && act.about_has(&exp.id).map_err(policy_read)? {
                delegations.push(act);
            }
        }
    }
    if let Some(delegated) = newest_persona(delegations.iter()) {
        return Ok(Some(delegated));
    }
    if let Some(own) = exp
        .detail_get("persona")
        .map_err(policy_read)?
        .and_then(text)
    {
        return Ok(Some(own.to_owned()));
    }
    Ok(newest_persona(children.iter().filter(|act| {
        act.is("execution-started") && act.actor.as_deref() == Some(carrier)
    })))
}

/// The Persona named by the newest of these acts that names one.
fn newest_persona<'a>(acts: impl Iterator<Item = &'a Act>) -> Option<String> {
    let mut newest: Option<(f64, i64, String)> = None;
    for act in acts {
        let Some(persona) = act.detail_get("persona").ok().flatten().and_then(text) else {
            continue;
        };
        if newest
            .as_ref()
            .is_none_or(|(at, seq, _)| act.at.total_cmp(at).then(act.seq.cmp(seq)).is_gt())
        {
            newest = Some((act.at, act.seq, persona.to_owned()));
        }
    }
    newest.map(|(_, _, persona)| persona)
}

/// What a run's record says of review separation.
#[derive(Default)]
pub(crate) struct ReviewSignal {
    review: bool,
    said: String,
    pub(crate) avoid_runtime: Option<String>,
    pub(crate) avoid_participant: Option<String>,
    default_yields: bool,
}

/// Python's `review_signal_of`: review is declared by the established Persona name or by a
/// `repository.review_of`. The runtime to avoid is the latest non-review run that authored the
/// reviewed request, preferring its delegated descendants when it coordinated other work.
pub(crate) fn review_signal(
    rec: &mut Rec<'_, '_>,
    persona: Option<&str>,
    repository: Option<&Py>,
) -> Result<ReviewSignal, WriteError> {
    let name = persona_name(rec, persona)?;
    let worn = name.to_lowercase().contains("review");
    let author = repository
        .filter(|value| matches!(value, Py::Dict(_)))
        .and_then(|value| value.get("review_of"))
        .and_then(Py::as_str)
        .filter(|value| !value.is_empty());
    if !worn && author.is_none() {
        return Ok(ReviewSignal::default());
    }
    let label = if worn {
        name.as_str()
    } else {
        "declared review_of"
    };
    let unknown = ReviewSignal {
        review: true,
        said: format!(
            "review work ({label}); the reviewed work's runtime is not known from its lineage, \
             so no runtime was avoided"
        ),
        avoid_runtime: None,
        avoid_participant: None,
        default_yields: persona.is_none() || worn,
    };
    let Some(author) = author else {
        return Ok(unknown);
    };
    let mut seen = vec![author.to_owned()];
    let mut frontier = vec![author.to_owned()];
    let mut descendants = Vec::new();
    while !frontier.is_empty() {
        let mut next = Vec::new();
        for request in frontier {
            for child in rec.children(&request).map_err(policy_read)? {
                if child.act == "expectation-recorded" && !seen.contains(&child.id) {
                    seen.push(child.id.clone());
                    descendants.push(child.id.clone());
                    next.push(child.id);
                }
            }
        }
        frontier = next;
    }
    let mut delegated = Vec::new();
    for request in descendants {
        delegated.extend(authoring_runs(rec, &request)?);
    }
    let runs = if delegated.is_empty() {
        authoring_runs(rec, author)?
    } else {
        delegated
    };
    // Python's `max(..., key=at)` keeps the first run when clocks tie.
    let mut latest: Option<Act> = None;
    for run in runs {
        if latest.as_ref().is_none_or(|held| run.at > held.at) {
            latest = Some(run);
        }
    }
    let Some(last) = latest else {
        return Ok(unknown);
    };
    let ran = last.runtime.clone().unwrap_or_default();
    let by = match last.caused_by.as_deref() {
        Some(under) if !under.is_empty() && under != author => {
            format!(" (its latest authoring run, under {under})")
        }
        _ => String::new(),
    };
    Ok(ReviewSignal {
        review: true,
        said: format!("review work ({label}) of {author}, which ran on {ran}{by}"),
        avoid_runtime: last.runtime,
        avoid_participant: last.actor,
        default_yields: persona.is_none() || worn,
    })
}

fn authoring_runs(rec: &mut Rec<'_, '_>, request: &str) -> Result<Vec<Act>, WriteError> {
    if rec
        .expectation(Some(request))
        .map_err(policy_read)?
        .and_then(|exp| exp.detail_get("repository").ok().flatten().cloned())
        .filter(Py::is_dict)
        .and_then(|repository| repository.get("review_of").cloned())
        .is_some_and(|reviewed| reviewed.truthy())
    {
        return Ok(Vec::new());
    }
    let mut runs = Vec::new();
    for act in rec.children(request).map_err(policy_read)? {
        if !act.is("execution-started") || act.runtime.as_deref().is_none_or(str::is_empty) {
            continue;
        }
        let persona = act
            .detail_get("persona")
            .map_err(policy_read)?
            .and_then(Py::as_str);
        if persona_name(rec, persona)?
            .to_lowercase()
            .contains("review")
        {
            continue;
        }
        runs.push(act);
    }
    Ok(runs)
}

pub(crate) fn persona_name(
    rec: &mut Rec<'_, '_>,
    persona: Option<&str>,
) -> Result<String, WriteError> {
    let Some(persona) = persona else {
        return Ok(String::new());
    };
    Ok(rec
        .entry(persona)
        .map_err(policy_read)?
        .and_then(|entry| {
            entry
                .body
                .get("name")
                .and_then(Py::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default())
}

pub(crate) fn runtime_default(
    rec: &mut Rec<'_, '_>,
    participant: &str,
) -> Result<Option<RuntimeDefault>, WriteError> {
    let mut declarations = Vec::new();
    let mut malformed = false;
    rec.tx.query(RUNTIME_DEFAULTS_READ, &[], &mut |row| {
        let id = row.value(0)?.text().map(str::to_owned);
        let body = row.value(1)?.text().and_then(pyjson::loads);
        let at = match row.value(2)? {
            mentis_record::Value::Real(value) => Some(value),
            mentis_record::Value::Integer(value) => Some(value as f64),
            _ => None,
        };
        match (id, body, at) {
            (Some(id), Some(body @ Py::Dict(_)), Some(at)) => {
                if body.get("participant").and_then(Py::as_str) == Some(participant) {
                    declarations.push((id, body, at));
                }
            }
            _ => malformed = true,
        }
        Ok(Flow::Continue)
    })?;
    if malformed {
        return Err(refused("a runtime-default declaration is unreadable"));
    }
    let ids: Vec<String> = declarations.iter().map(|(id, _, _)| id.clone()).collect();
    let standing = standings(rec, &ids).map_err(policy_read)?;
    let mut latest: Option<(String, Py, f64)> = None;
    for (id, body, at) in declarations {
        if !standing.get(&id).is_some_and(|state| state.0) {
            continue;
        }
        if latest.as_ref().is_none_or(|(_, _, held)| at > *held) {
            latest = Some((id, body, at));
        }
    }
    let Some((declaration, body, _)) = latest else {
        return Ok(None);
    };
    let runtime = match body.get("runtime") {
        None | Some(Py::None) => None,
        Some(Py::Str(value)) if !value.is_empty() => Some(value.clone()),
        _ => return Err(refused("a runtime-default runtime is not text or null")),
    };
    Ok(Some(RuntimeDefault {
        declaration,
        runtime,
    }))
}

/// `dispatch.recorded_runtime`: the runtime a request is already bound to, which work continuing
/// it keeps (the runtime and nothing else).
pub(crate) fn recorded_runtime(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
) -> Result<Option<String>, WriteError> {
    let Some(own) = rec.act(Some(expectation)).map_err(policy_read)? else {
        return Ok(None);
    };
    let children = rec.children(expectation).map_err(policy_read)?;
    let scope = picked_scope(&children).unwrap_or(&own);
    let constraints = object(
        scope.detail_get("constraints").map_err(policy_read)?,
        "constraints",
    )?;
    let constraints = match constraints {
        Some(constraints) => Some(constraints),
        None => object(
            own.detail_get("constraints").map_err(policy_read)?,
            "constraints",
        )?,
    };
    Ok(runtime_binding(&children, constraints.as_ref(), expectation)?.0)
}

#[allow(clippy::type_complexity)]
fn runtime_binding(
    children: &[Act],
    constraints: Option<&Py>,
    expectation: &str,
) -> Result<
    (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ),
    WriteError,
> {
    let retried = children
        .iter()
        .filter(|act| act.is(RETRIED))
        .map(|act| act.at)
        .max_by(f64::total_cmp);
    if let Some(moved) = children
        .iter()
        .filter(|act| {
            act.is(REASSIGNED)
                && retried.is_none_or(|at| act.at > at)
                && act
                    .detail_get("to_runtime")
                    .ok()
                    .flatten()
                    .and_then(text)
                    .is_some()
        })
        .max_by(|left, right| left.at.total_cmp(&right.at).then(left.seq.cmp(&right.seq)))
    {
        return Ok((
            optional_field(Some(&moved.detail), "to_runtime")?,
            Some("reassigned".into()),
            Some(moved.id.clone()),
            None,
        ));
    }
    if let Some(runtime) = optional_field(constraints, "runtime")? {
        let source = optional_field(constraints, "source")?.unwrap_or_else(|| "named".into());
        return Ok((
            Some(runtime),
            Some(source),
            Some(expectation.to_owned()),
            optional_field(constraints, "declaration")?,
        ));
    }
    if let Some(bound) = children
        .iter()
        .filter(|act| {
            act.is(RUNTIME_BOUND)
                && act.about_has(expectation).unwrap_or(false)
                && act
                    .detail_get("runtime")
                    .ok()
                    .flatten()
                    .and_then(text)
                    .is_some()
        })
        .max_by(|left, right| left.at.total_cmp(&right.at).then(left.seq.cmp(&right.seq)))
    {
        return Ok((
            optional_field(Some(&bound.detail), "runtime")?,
            optional_field(Some(&bound.detail), "source")?,
            Some(bound.id.clone()),
            optional_field(Some(&bound.detail), "declaration")?,
        ));
    }
    Ok((None, Some("auto".into()), None, None))
}

pub(crate) fn governing_components(
    rec: &mut Rec<'_, '_>,
    conversation: &str,
    persona: Option<&str>,
    named: &[String],
) -> Result<Vec<Governed>, WriteError> {
    let mut candidates: Vec<(String, bool, bool)> = Vec::new();
    let mut push = |id: String, named: bool, persona: bool| {
        if let Some(held) = candidates.iter_mut().find(|(held, _, _)| held == &id) {
            held.1 |= named;
            held.2 |= persona;
        } else {
            candidates.push((id, named, persona));
        }
    };
    if let Some(persona) = persona {
        push(persona.to_owned(), true, true);
        for id in placed_at(rec, persona)? {
            push(id, true, false);
        }
    }
    for id in named {
        push(id.clone(), true, false);
    }
    for id in placed_at(rec, conversation)? {
        push(id, false, false);
    }
    for brain in entries_of_kind(rec, "whole-brain")? {
        for id in placed_at(rec, &brain)? {
            push(id, false, false);
        }
    }
    let ids: Vec<String> = candidates.iter().map(|(id, _, _)| id.clone()).collect();
    let standing = standings(rec, &ids).map_err(policy_read)?;
    let mut out = Vec::new();
    for (id, named, persona) in candidates {
        if !standing.get(&id).is_some_and(|state| state.0) {
            continue;
        }
        let Some(entry) = rec.entry(&id).map_err(policy_read)? else {
            continue;
        };
        let kind = entry.def_name.clone().unwrap_or_else(|| "material".into());
        let definition = crate::turns::definition(rec, &kind).map_err(policy_read)?;
        let governs = definition
            .as_ref()
            .and_then(|(_, body)| body.get("knowing"))
            .and_then(Py::as_str)
            == Some("how");
        if !named && !governs {
            continue;
        }
        out.push(Governed {
            id,
            kind,
            body: entry.body,
            governs,
            persona,
        });
    }
    Ok(out)
}

pub(crate) fn placed_at(
    rec: &mut Rec<'_, '_>,
    destination: &str,
) -> Result<Vec<String>, WriteError> {
    let links = rec
        .links_to(destination, "scoped-to")
        .map_err(policy_read)?;
    let link_ids: Vec<String> = links.iter().map(|(id, _)| id.clone()).collect();
    let state = standings(rec, &link_ids).map_err(policy_read)?;
    Ok(links
        .into_iter()
        .filter(|(link, _)| !state.get(link).is_some_and(|held| held.1))
        .filter_map(|(_, from)| from)
        .collect())
}

fn entries_of_kind(rec: &mut Rec<'_, '_>, kind: &str) -> Result<Vec<String>, WriteError> {
    let mut ids = Vec::new();
    rec.tx
        .query(ENTRIES_OF_KIND, &[Param::Text(kind)], &mut |row| {
            if let Some(id) = row.value(0)?.text() {
                ids.push(id.to_owned());
            }
            Ok(Flow::Continue)
        })?;
    Ok(ids)
}

/// The restart this hand-off is, when the newest `work-restarted` has had no run or refusal since
/// (`dependency::restart`, a context invalidated): the same context the stopped run was given, in a fresh
/// session. A stopped resumption is told its resume facts again. A continuation by the liveness
/// pass (`work-supervised` `action: relaunch`, newer than any restart and with no run or refusal
/// since) is told as one too. So is a bounded `work-continued` that has not started: both are
/// fresh sessions continuing recorded work, and must check the record before repeating a step.
fn restarted(
    rec: &mut Rec<'_, '_>,
    children: &[Act],
    resume_detail: &mut Option<Py>,
    resumption: &mut Option<String>,
) -> Result<Option<Restarted>, WriteError> {
    let relaunch = children
        .iter()
        .filter(|act| {
            act.is(crate::supervision::SUPERVISED)
                && act.detail_get("action").ok().flatten().and_then(Py::as_str) == Some("relaunch")
        })
        .max_by_key(|act| act.seq);
    let continued = children
        .iter()
        .filter(|act| act.is(crate::dependency::CONTINUED))
        .max_by_key(|act| act.seq);
    let continuation = match (relaunch, continued) {
        (Some(left), Some(right)) => Some(if left.seq > right.seq { left } else { right }),
        (Some(act), None) | (None, Some(act)) => Some(act),
        (None, None) => None,
    };
    let act = children
        .iter()
        .filter(|act| act.is("work-restarted"))
        .max_by_key(|act| act.seq);
    if let Some(relaunch) = continuation.filter(|r| act.is_none_or(|a| r.seq > a.seq)) {
        if children.iter().any(|later| {
            later.seq > relaunch.seq
                && (later.is("execution-started") || later.is("delivery-failed"))
        }) {
            return Ok(None);
        }
        if relaunch.is(crate::dependency::CONTINUED) {
            let contract = relaunch
                .detail_get("contract")
                .ok()
                .flatten()
                .and_then(Py::as_str)
                .map(|id| format!(", contract {id}"))
                .unwrap_or_default();
            return Ok(Some(Restarted {
                notice: format!(
                    "This work was continued under its bounded contract ({}{contract}). An earlier run ended and this continuation starts in a fresh session: check in the record what earlier runs of this work already did (their acts, replies and changes) before you repeat any step, and do not repeat a step whose effect is already there. End your run with a written report.",
                    relaunch.id
                ),
                shown: Vec::new(),
                because: relaunch
                    .because
                    .clone()
                    .unwrap_or_else(|| format!("bounded continuation ({})", relaunch.id)),
            }));
        }
        let basis_id = relaunch
            .detail_get("basis")
            .ok()
            .flatten()
            .and_then(Py::as_str)
            .map(str::to_owned);
        let basis = basis_id
            .as_deref()
            .map(|basis| format!(", basis {basis}"))
            .unwrap_or_default();
        let why = relaunch
            .because
            .as_deref()
            .and_then(|b| b.strip_prefix("liveness pass: "))
            .unwrap_or("an earlier run of it did not finish");
        // What the basis says happened, read from the basis act's own kind (`supervision::Stall`):
        // only an abandoned start or a failed end was an interrupted run; a lost bounded
        // continuation or resumption never started a run.
        let basis_act = match basis_id.as_deref() {
            Some(id) => rec.act(Some(id)).map_err(policy_read)?,
            None => None,
        };
        let earlier = match basis_act {
            Some(a) if a.is("execution-started") || a.is("delivery-failed") => {
                "An earlier run of it was interrupted before it finished."
            }
            Some(a) if a.is(crate::dependency::CONTINUED) => {
                "Its bounded continuation was recorded but no run of it started."
            }
            Some(a) if a.is("work-resumed") => "It was resumed but no run of it started.",
            _ => "An earlier run of it did not finish.",
        };
        return Ok(Some(Restarted {
            notice: format!(
                "This work was continued by Mentis's liveness pass ({}{basis}): {why}. {earlier} You start in a fresh session: check in the record what earlier runs of this work already did (their acts, replies and changes) before you repeat any step, and do not repeat a step whose effect is already there. End your run with a written report.",
                relaunch.id
            ),
            shown: Vec::new(),
            // As the pass's own dispatch says it (`supervise_with`): its words, then the basis.
            because: match (relaunch.because.as_deref(), basis_id.as_deref()) {
                (Some(said), Some(basis)) => format!("{said} ({basis})"),
                (Some(said), None) => said.to_owned(),
                (None, _) => format!("liveness pass: continued ({})", relaunch.id),
            },
        }));
    }
    let Some(act) = act else {
        return Ok(None);
    };
    if children.iter().any(|later| {
        later.seq > act.seq && (later.is("execution-started") || later.is("delivery-failed"))
    }) {
        return Ok(None);
    }
    let text = |act: &Act, key: &str| {
        act.detail_get(key)
            .ok()
            .flatten()
            .and_then(Py::as_str)
            .map(str::to_owned)
    };
    let halted = match text(act, "run") {
        Some(run) => children.iter().find(|start| start.id == run),
        None => None,
    };
    let mut shown = Vec::new();
    if let Some(halted) = halted {
        if let Some(resumed) = halted
            .detail_get("dispatch_admission")
            .map_err(policy_read)?
            .and_then(|admission| admission.get("resumed_from"))
            .and_then(Py::as_str)
        {
            *resume_detail = children
                .iter()
                .find(|act| act.id == resumed)
                .map(|act| act.detail.clone());
            *resumption = resume_detail.as_ref().map(|_| resumed.to_owned());
        }
        for told in children.iter().filter(|told| {
            told.is("follow-up-shown") && told.execution == halted.execution && told.at >= halted.at
        }) {
            let follow_ups = told
                .detail_get("follow_ups")
                .map_err(policy_read)?
                .and_then(Py::as_list)
                .unwrap_or_default()
                .to_vec();
            for id in follow_ups.iter().filter_map(Py::as_str) {
                let request = rec
                    .act(Some(id))
                    .map_err(policy_read)?
                    .and_then(|follow_up| text(&follow_up, "request"));
                let words = match request.as_deref() {
                    Some(request) => match rec
                        .act(Some(request))
                        .map_err(policy_read)?
                        .and_then(|asked| asked.turn)
                    {
                        Some(turn) => rec
                            .presented_flow_text(&turn)
                            .map_err(policy_read)?
                            .unwrap_or_default(),
                        None => String::new(),
                    },
                    None => String::new(),
                };
                shown.push(format!(
                    "- the owner's follow-up ({}): {words}",
                    request.as_deref().unwrap_or(id)
                ));
            }
        }
    }
    // A restart for an invalidated execution context (`dependency::restart`) composes a fresh
    // session. Historical consent-narrowing `work-restarted` acts are no longer re-composed.
    if text(act, "reason").as_deref() == Some("context-invalidated") {
        let cause = text(act, "invalidated_by")
            .map(|by| format!(" by {by}"))
            .unwrap_or_default();
        return Ok(Some(Restarted {
            notice: format!(
                "This work was restarted ({}) because the context an earlier session of it worked in was invalidated{cause}. You start in a fresh session: work from the record as it is now, check what earlier sessions did before reusing it, and reuse it only once it is shown to be still valid. End your run with a written report.",
                act.id
            ),
            shown,
            because: format!("restarted fresh: context invalidated ({})", act.id),
        }));
    }
    Ok(None)
}

/// The latest earlier run of this work that returned, and what it replied as Mentis shows it
/// now (`continuity.restoration_block`): `participant`'s own when it ran it, else the latest of
/// anybody's, said to be theirs.
fn previous_reply(
    rec: &mut Rec<'_, '_>,
    children: &[Act],
    participant: &str,
) -> Result<Option<PreviousReply>, WriteError> {
    let mut starts = children
        .iter()
        .filter(|act| act.is("execution-started"))
        .cloned()
        .collect::<Vec<_>>();
    starts.sort_by(|left, right| right.at.total_cmp(&left.at));
    if starts
        .iter()
        .any(|act| act.actor.as_deref() == Some(participant))
    {
        starts.retain(|act| act.actor.as_deref() == Some(participant));
    }
    for start in starts {
        let ends = rec.children(&start.id).map_err(policy_read)?;
        let Some(end) = ends
            .iter()
            .find(|act| {
                mentis_ops::working_views::RUN_ENDS
                    .iter()
                    .any(|e| act.is(e))
            })
            .filter(|act| act.is("result-returned"))
        else {
            continue;
        };
        let words = match end.turn.as_deref() {
            Some(turn) => turn_words(rec, turn)?,
            None => None,
        };
        let turn = words.as_ref().and(end.turn.clone());
        let text = match words {
            Some(words) => words,
            None => end
                .detail_get("final_text")
                .map_err(policy_read)?
                .and_then(Py::as_str)
                .unwrap_or_default()
                .to_owned(),
        };
        if text.is_empty() {
            return Ok(None);
        }
        let actor = start.actor.clone().unwrap_or_default();
        let by = if actor == participant {
            None
        } else if actor.is_empty() {
            Some("another participant".to_owned())
        } else {
            Some(crate::contribute::alias(rec, &actor).map_err(policy_read)?)
        };
        return Ok(Some(PreviousReply {
            run: start.id,
            participant: actor,
            by,
            text,
            turn,
        }));
    }
    Ok(None)
}

/// A reply Turn's words as Mentis shows them now (`continuity._turn_words`).
fn turn_words(rec: &mut Rec<'_, '_>, turn: &str) -> Result<Option<String>, WriteError> {
    let Some(now) = rec.presented(turn).map_err(policy_read)? else {
        return Ok(None);
    };
    if now.deleted {
        return Ok(Some(String::new()));
    }
    let said = now
        .body
        .get("parts")
        .and_then(Py::as_list)
        .unwrap_or_default()
        .iter()
        .filter(|part| part.is_dict())
        .map(|part| part.get("text").and_then(Py::as_str).unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(Some(said.trim().to_owned()))
}

#[allow(clippy::too_many_arguments)]
fn projection(
    expectation: &str,
    conversation: &str,
    turn: &str,
    participant: &str,
    resumed_from: Option<&str>,
    resume_detail: Option<&Py>,
    previous_reply: Option<&PreviousReply>,
    work: &str,
    persona: Option<&str>,
    review: bool,
    avoid_runtime: Option<&str>,
    review_default_yields: bool,
    runtime_default: Option<&RuntimeDefault>,
    runtime: Option<&str>,
    runtime_source: Option<&str>,
    runtime_binding: Option<&str>,
    runtime_declaration: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
    requires: &[String],
    governed: &[String],
    governing: &[Governed],
    routing: Option<&Py>,
    constraints: Option<&Py>,
    repository: Option<&Py>,
    execution_mode: Option<&mode::Selection>,
    managed: Option<&Py>,
    quota_holds: &[quota::Hold],
    auth_holds: &[super::auth::Hold],
    authority: &Py,
) -> Py {
    pyjson::dict([
        ("expectation", Py::str(expectation)),
        ("conversation", Py::str(conversation)),
        ("turn", Py::str(turn)),
        ("participant", Py::str(participant)),
        ("resumed_from", Py::opt_str(resumed_from)),
        ("resume_detail", resume_detail.cloned().unwrap_or(Py::None)),
        (
            "previous_reply",
            previous_reply.map_or(Py::None, |reply| {
                pyjson::dict([
                    ("run", Py::str(&reply.run)),
                    ("participant", Py::str(&reply.participant)),
                    (
                        "text_sha256",
                        Py::str(hex(Sha256::digest(reply.text.as_bytes()).as_slice())),
                    ),
                ])
            }),
        ),
        (
            "work_sha256",
            Py::str(hex(Sha256::digest(work.as_bytes()).as_slice())),
        ),
        ("persona", Py::opt_str(persona)),
        ("review", Py::Bool(review)),
        ("avoid_runtime", Py::opt_str(avoid_runtime)),
        ("review_default_yields", Py::Bool(review_default_yields)),
        (
            "runtime_default",
            runtime_default.map_or(Py::None, |declared| {
                pyjson::dict([
                    ("declaration", Py::str(&declared.declaration)),
                    ("runtime", Py::opt_str(declared.runtime.as_deref())),
                ])
            }),
        ),
        ("runtime", Py::opt_str(runtime)),
        ("runtime_source", Py::opt_str(runtime_source)),
        ("runtime_binding", Py::opt_str(runtime_binding)),
        ("runtime_declaration", Py::opt_str(runtime_declaration)),
        ("model", Py::opt_str(model)),
        ("effort", Py::opt_str(effort)),
        ("requires", Py::List(requires.iter().map(Py::str).collect())),
        ("governed", Py::List(governed.iter().map(Py::str).collect())),
        (
            "governing_components",
            Py::List(
                governing
                    .iter()
                    .map(|component| {
                        pyjson::dict([
                            ("id", Py::str(&component.id)),
                            ("kind", Py::str(&component.kind)),
                            ("governs", Py::Bool(component.governs)),
                            ("persona", Py::Bool(component.persona)),
                            (
                                "body_sha256",
                                Py::str(hex(
                                    Sha256::digest(component.body.dumps().as_bytes()).as_slice()
                                )),
                            ),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("routing", routing.cloned().unwrap_or(Py::None)),
        ("constraints", constraints.cloned().unwrap_or(Py::None)),
        ("repository", repository.cloned().unwrap_or(Py::None)),
        (
            "execution_mode",
            execution_mode.map_or(Py::None, |selection| {
                pyjson::dict([
                    ("mode", Py::str(&selection.mode)),
                    ("ack", Py::opt_str(selection.ack.as_deref())),
                    ("selected_by", Py::opt_str(selection.selected_by.as_deref())),
                    ("request", Py::str(&selection.request)),
                    ("by_owner", Py::Bool(selection.by_owner)),
                ])
            }),
        ),
        ("managed_context", managed.cloned().unwrap_or(Py::None)),
        (
            "quota_holds",
            Py::List(
                quota_holds
                    .iter()
                    .map(|hold| {
                        pyjson::dict([
                            ("runtime", Py::str(&hold.runtime)),
                            ("model", Py::opt_str(hold.model.as_deref())),
                            ("until", Py::Float(hold.until)),
                            ("since", Py::Float(hold.since)),
                            ("basis", Py::str(&hold.basis)),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "auth_holds",
            Py::List(
                auth_holds
                    .iter()
                    .map(|hold| {
                        pyjson::dict([
                            ("node", Py::str(&hold.node)),
                            ("runtime", Py::str(&hold.runtime)),
                            ("until", Py::Float(hold.until)),
                            ("since", Py::Float(hold.since)),
                            ("basis", Py::str(&hold.basis)),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("authority", authority.clone()),
    ])
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64())
}

/// Python's `execution.mode.of_request`: a request's own selection, or the selection of the
/// owner-authored request it continues. Agent-authored work neither inherits nor widens.
fn execution_mode(
    rec: &mut Rec<'_, '_>,
    expectation: &str,
    owner: Option<&str>,
) -> Result<Option<mode::Selection>, WriteError> {
    let mut current = Some(expectation.to_owned());
    let mut seen = Vec::new();
    while let Some(id) = current {
        if seen.contains(&id) {
            return Ok(None);
        }
        seen.push(id.clone());
        let Some(request) = rec.expectation(Some(&id)).map_err(policy_read)? else {
            return Ok(None);
        };
        let by_owner = owner.is_some() && request.actor.as_deref() == owner;
        let selected = request
            .detail_get("execution_mode")
            .map_err(policy_read)?
            .filter(|value| matches!(value, Py::Dict(_)));
        if let Some(selected) = selected
            && let Some(chosen) = selected.get("mode").and_then(Py::as_str)
            && [mode::SANDBOXED, mode::UNRESTRICTED_HOST, mode::CONTAINER].contains(&chosen)
        {
            if !by_owner && chosen != mode::SANDBOXED {
                return Ok(None);
            }
            return mode::requested(mode::Selection {
                mode: chosen.to_owned(),
                ack: selected.get("ack").and_then(Py::as_str).map(str::to_owned),
                selected_by: selected
                    .get("selected_by")
                    .and_then(Py::as_str)
                    .map(str::to_owned),
                request: request.id,
                by_owner,
            })
            .map(Some)
            .map_err(refused);
        }
        if !by_owner {
            return Ok(None);
        }
        current = request.caused_by;
    }
    Ok(None)
}

fn managed_context(rec: &mut Rec<'_, '_>, turn: &str) -> Result<Option<Py>, WriteError> {
    let routes: Vec<Act> = rec
        .on_turn(turn)
        .map_err(policy_read)?
        .into_iter()
        .filter(|act| act.is(ROUTED))
        .collect();
    match routes.as_slice() {
        [] => Ok(None),
        [route] => match route.detail_get("managed_context").map_err(policy_read)? {
            Some(context @ Py::Dict(_)) => Ok(Some(context.clone())),
            _ => Err(refused(
                "the routed native request has no managed context snapshot",
            )),
        },
        _ => Err(refused(
            "the native request Turn has more than one routed managed snapshot",
        )),
    }
}

/// `magnet.scope.authorization` as the prompt says it: the owner's own act on the asking Turn,
/// never for a synthesis exchange, among the newest four for this Magnet. The door decides what
/// may be read; this only tells the run.
fn authorized(
    rec: &mut Rec<'_, '_>,
    context: &Py,
    owner: Option<&str>,
) -> Result<Vec<String>, WriteError> {
    let text = |key: &str| {
        context
            .get(key)
            .and_then(Py::as_str)
            .filter(|value| !value.is_empty())
    };
    let synthesis = context
        .get("selector")
        .and_then(|selector| selector.get("perspective"))
        .is_some_and(Py::truthy);
    let (Some(magnet), Some(turn), Some(owner), false) =
        (text("magnet"), text("turn"), owner, synthesis)
    else {
        return Ok(Vec::new());
    };
    let mut newest = 0;
    for act in rec.on_turn(turn).map_err(policy_read)?.into_iter().rev() {
        if !act.is("magnet-exchange-authorized")
            || act.detail_get("magnet").ok().flatten().and_then(Py::as_str) != Some(magnet)
        {
            continue;
        }
        newest += 1;
        if newest > 4 {
            break;
        }
        if act.execution.as_deref().is_some_and(|e| !e.is_empty())
            || act.actor.as_deref() != Some(owner)
            || act.detail_get("turn").ok().flatten().and_then(Py::as_str) != Some(turn)
        {
            continue;
        }
        if let Some(opens) = act.detail_get("opens").ok().flatten().and_then(opened) {
            return Ok(opens);
        }
    }
    Ok(Vec::new())
}

/// `scope._opens`: what an authorization opens, validated, in the words the run is told.
fn opened(value: &Py) -> Option<Vec<String>> {
    let list = value
        .as_list()
        .filter(|list| (1..=4).contains(&list.len()))?;
    let mut said = Vec::new();
    for one in list {
        let Py::Dict(fields) = one else {
            return None;
        };
        let only = |allowed: &[&str]| {
            fields
                .iter()
                .all(|(key, _)| allowed.contains(&key.as_str()))
        };
        let words = match one.get("kind").and_then(Py::as_str)? {
            "collection" => {
                let collection = one.get("collection").and_then(Py::as_str)?.trim();
                if collection.is_empty() || !only(&["kind", "collection"]) {
                    return None;
                }
                format!("collection {collection}")
            }
            "runtime-web-search" if only(&["kind"]) => "your runtime's own web search".to_owned(),
            _ => return None,
        };
        if said.contains(&words) {
            return None;
        }
        said.push(words);
    }
    Some(said)
}

pub(crate) fn model_need(routing: Option<&Py>) -> Result<model::Need, WriteError> {
    let routing = routing.filter(|value| matches!(value, Py::Dict(_)));
    let forced: Vec<String> = ["review", "authority_sensitive"]
        .into_iter()
        .filter(|name| {
            routing
                .and_then(|value| value.get(name))
                .is_some_and(Py::truthy)
        })
        .map(str::to_owned)
        .collect();
    if !forced.is_empty() {
        return Ok(model::Need {
            level: "deep".into(),
            open: true,
            soft: false,
            sources: forced,
        });
    }
    if let Some(requirements) = routing
        .and_then(|value| value.get("requirements"))
        .filter(|value| matches!(value, Py::Dict(_)))
    {
        return structured_need(routing, requirements);
    }
    let tier = routing
        .and_then(|value| value.get("required_tier"))
        .and_then(Py::as_str)
        .unwrap_or("coding");
    let (level, open) = tier_need(tier)
        .ok_or_else(|| refused(format!("the request's required tier {tier:?} is not known")))?;
    let mut sources = string_list(
        routing.and_then(|value| value.get("tier_sources")),
        "routing.tier_sources",
    )?;
    if sources.is_empty() {
        sources.push("default".into());
    }
    Ok(model::Need {
        level: level.into(),
        open,
        soft: sources.iter().any(|source| source == "default"),
        sources,
    })
}

fn structured_need(routing: Option<&Py>, requirements: &Py) -> Result<model::Need, WriteError> {
    let reasoning = requirements
        .get("reasoning")
        .filter(|value| matches!(value, Py::Dict(_)));
    let solution = requirements
        .get("solution")
        .filter(|value| matches!(value, Py::Dict(_)));
    let stated = reasoning
        .and_then(|value| value.get("value"))
        .and_then(Py::as_str)
        .filter(|level| ["light", "substantial", "deep"].contains(level));
    let mut level = stated.unwrap_or("substantial").to_owned();
    let mut open = solution
        .and_then(|value| value.get("value"))
        .and_then(Py::as_str)
        == Some("open");
    let reasoning_source = reasoning
        .and_then(|value| value.get("source"))
        .and_then(Py::as_str);
    let solution_source = solution
        .and_then(|value| value.get("source"))
        .and_then(Py::as_str);
    let mut sources = Vec::new();
    if stated.is_some() {
        sources.push(format!("reasoning:{}", reasoning_source.unwrap_or("none")));
    }
    if open {
        sources.push(format!("solution:{}", solution_source.unwrap_or("none")));
    }
    let mut floors = Vec::new();
    for (source, field) in [
        ("workflow_default", "workflow_default_tier"),
        ("advisory", "advisory_tier"),
    ] {
        if let Some(tier) = routing
            .and_then(|value| value.get(field))
            .and_then(Py::as_str)
            && let Some((floor, floor_open)) = tier_need(tier)
        {
            floors.push((source, floor, floor_open));
        }
    }
    let legacy_only = stated.is_some()
        && reasoning_source == Some("compat")
        && matches!(solution_source, None | Some("compat" | "default"));
    let mut is_stated = stated.is_some();
    if legacy_only && !floors.is_empty() {
        is_stated = false;
        open = false;
        sources.clear();
    }
    if !is_stated && !floors.is_empty() {
        let strongest = floors
            .iter()
            .map(|(_, floor, _)| level_rank(floor))
            .max()
            .unwrap_or(1);
        level = level_name(strongest).into();
        for (source, floor, floor_open) in floors {
            if level_rank(floor) == strongest || (floor_open && !open) {
                sources.push(source.into());
            }
            open |= floor_open;
        }
        sources.sort();
        sources.dedup();
        return Ok(model::Need {
            level,
            open,
            soft: false,
            sources,
        });
    }
    for (source, floor, floor_open) in floors {
        let raises_level = level_rank(floor) > level_rank(&level);
        let raises_open = floor_open && !open;
        if raises_level {
            level = floor.into();
        }
        if raises_open {
            open = true;
        }
        if raises_level || raises_open {
            sources.push(source.into());
        }
    }
    let soft = !is_stated && !open;
    if soft {
        sources = vec!["default".into()];
    }
    sources.dedup();
    Ok(model::Need {
        level,
        open,
        soft,
        sources,
    })
}

fn exploratory(routing: Option<&Py>, need: &model::Need) -> bool {
    let requirements = routing.and_then(|value| value.get("requirements"));
    let exploratory = requirements.and_then(|value| value.get("exploratory"));
    exploratory
        .and_then(|value| value.get("value"))
        .is_some_and(Py::truthy)
        && exploratory
            .and_then(|value| value.get("done_when"))
            .is_some_and(Py::truthy)
        && !routing.is_some_and(|value| {
            value.get("review").is_some_and(Py::truthy)
                || value.get("authority_sensitive").is_some_and(Py::truthy)
        })
        && !(need.level == "deep" && need.open)
}

fn tier_need(tier: &str) -> Option<(&'static str, bool)> {
    match tier {
        "economy" => Some(("light", false)),
        "coding" => Some(("substantial", false)),
        "frontier" => Some(("deep", true)),
        _ => None,
    }
}

fn level_rank(level: &str) -> usize {
    ["light", "substantial", "deep"]
        .iter()
        .position(|held| *held == level)
        .unwrap_or(1)
}

fn level_name(rank: usize) -> &'static str {
    ["light", "substantial", "deep"][rank.min(2)]
}

fn object(value: Option<&Py>, name: &str) -> Result<Option<Py>, WriteError> {
    match value {
        None | Some(Py::None) => Ok(None),
        Some(value @ Py::Dict(_)) => Ok(Some(value.clone())),
        Some(_) => Err(refused(format!("the request's {name} is not an object"))),
    }
}

fn optional_field(value: Option<&Py>, name: &str) -> Result<Option<String>, WriteError> {
    match value.and_then(|value| value.get(name)) {
        None | Some(Py::None) => Ok(None),
        Some(Py::Str(value)) if value.is_empty() => Ok(None),
        Some(Py::Str(value)) => Ok(Some(value.clone())),
        Some(_) => Err(refused(format!("the request's {name} is not text"))),
    }
}

fn string_list(value: Option<&Py>, name: &str) -> Result<Vec<String>, WriteError> {
    match value {
        None | Some(Py::None) => Ok(Vec::new()),
        Some(Py::List(items)) => items
            .iter()
            .map(|item| match item {
                Py::Str(value) if !value.is_empty() => Ok(value.clone()),
                _ => Err(refused(format!(
                    "the request's {name} contains a non-text value"
                ))),
            })
            .collect(),
        Some(_) => Err(refused(format!("the request's {name} is not a list"))),
    }
}

fn text(value: &Py) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn required(value: Option<String>, name: &str) -> Result<String, WriteError> {
    value
        .filter(|value| !value.is_empty())
        .ok_or_else(|| refused(format!("the native hand-off needs its {name}")))
}

fn policy_read(stop: Stop) -> WriteError {
    match stop {
        Stop::Write(error) => error,
        Stop::Forward(detail) => refused(format!(
            "native dispatch admission could not confirm policy: {detail}"
        )),
    }
}

fn refused(detail: impl Into<String>) -> WriteError {
    WriteError::Refused {
        detail: detail.into(),
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 15) as usize] as char);
    }
    out
}
