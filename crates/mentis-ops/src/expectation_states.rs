//! `Conversations.expectation_state`, `conversation/__init__.py:3675`, at its full width and in a
//! batch, as `_expectation_states` asks it. `forms.rs` reads the part of this a decision form needs;
//! this reads all of it, for every kind of expectation.
//!
//! **Only what the record says.** Python's `live_execution` is the union of what the record holds
//! open and what this process holds live, and only Python holds the second half. So a row carries
//! [`ExpectationState::durable_open`] and no `live_execution`, and nothing can show the durable half
//! as if it were the whole: [`crate::overlay::Overlay::live_execution`] makes the union.

use std::collections::{HashMap, HashSet};

use mentis_record::{Flow, Param, ReadScope};
use serde::Serialize;

use crate::acts::{Act, real, text};
use crate::forms::{self, Answer, Lapsed, Withdrawn};
use crate::stored::{Object, Stored, python_says};
use crate::window::reads;
use crate::{Budget, OpError, ReadAnswer, ReadOp, ReadRequest};

/// What ends a run, `RUN_ENDS`.
const RUN_ENDS: [&str; 3] = ["result-returned", "delivery-failed", "result-recovered"];

/// `corpus.read(ids)`, as far as `_input_given` reads an entry.
const MEMBERS: &str = "SELECT id, def_name, attributed_to, recorded_at, body FROM entry \
     WHERE id IN (SELECT value FROM json_each(?1)) ORDER BY seq";

/// Expectations' states, as the record holds them.
#[derive(Clone, Copy, Debug, Default)]
pub struct ExpectationStates;

/// Which expectations, in the order to answer them.
#[derive(Clone, Debug, Default)]
pub struct ExpectationStatesArgs {
    pub ids: Vec<String>,
}

/// `assigned_carrier`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Assigned {
    pub carrier: Option<String>,
    pub by: Option<String>,
    pub at: Option<f64>,
    pub assignment: Option<String>,
    pub history: Vec<String>,
}

/// A `delivery-failed` under this expectation.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Failure {
    pub act: String,
    pub because: Option<String>,
    pub at: f64,
}

/// A `work-delegated` under this expectation.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Delegation {
    pub act: String,
    pub expectation: Stored,
    pub by: Option<String>,
    pub at: f64,
}

/// `_act_of`, as `latest_activity` gives it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ActRow {
    pub id: String,
    pub at: f64,
    pub actor: Option<String>,
    pub act: Option<String>,
    pub conversation: Option<String>,
    pub turn: Option<String>,
    pub execution: Option<String>,
    pub runtime: Option<String>,
    pub because: Option<String>,
    pub caused_by: Option<String>,
    pub about: Stored,
    pub detail: Stored,
}

/// A marked-ready that answers an input, with what it covered.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MarkedReady {
    pub marked_ready: String,
    pub answers: Vec<Stored>,
    pub at: f64,
}

/// `_input_given`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct InputGiven {
    pub set: Stored,
    pub ready: Vec<MarkedReady>,
}

/// One row: `expectation_state`'s members, with `live_execution` replaced by
/// [`ExpectationState::durable_open`]. `input` and the form's members are absent where Python's are.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ExpectationState {
    pub expectation: String,
    pub turn: Option<String>,
    pub conversation: Option<String>,
    pub expects: Stored,
    pub requires: Vec<Stored>,
    pub options: Stored,
    pub material: Vec<Stored>,
    pub because: Option<String>,
    pub recorded_by: Option<String>,
    pub requested_by: Option<String>,
    pub expected_of: Option<String>,
    pub assigned: Assigned,
    pub unassigned: bool,
    pub response_present: bool,
    pub satisfied_by: Vec<String>,
    pub withdrawn: Option<Withdrawn>,
    pub lapsed: Option<Lapsed>,
    pub replies_from_expected: Vec<Stored>,
    /// The executions this expectation's own start acts name and no end has closed, sorted. A part
    /// of Python's `live_execution`, never all of it.
    pub durable_open: Vec<String>,
    pub failures: Vec<Failure>,
    pub delegations: Vec<Delegation>,
    pub latest_activity: Option<ActRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<InputGiven>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub form: Option<Stored>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<Stored>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<Stored>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub presentation_fields: Option<crate::decision_presentation::Fields>,
    /// Present, and `None`, on a question nobody answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<Option<Answer>>,
}

impl ReadOp for ExpectationStates {
    type Args = ExpectationStatesArgs;
    type Row = ExpectationState;

    const NAME: &'static str = "expectation_states";
    /// The position, the expectations, what is under them, the replies, the forms and their
    /// attachments, an input's members and their entries.
    const BUDGET: Budget = Budget { statements: 9 };

    fn read(
        &self,
        scope: &mut dyn ReadScope,
        request: &ReadRequest<ExpectationStatesArgs>,
    ) -> Result<ReadAnswer<ExpectationState>, OpError> {
        Ok(ReadAnswer {
            rows: states(scope, &request.args.ids)?,
            as_of: scope.position(),
            more: None,
            not_searched: Vec::new(),
        })
    }
}

/// `_act_of` raises at the first act it can't decode, whichever act that is.
fn row_of(act: &Act) -> Result<ActRow, OpError> {
    Ok(ActRow {
        id: act.id.clone(),
        at: act.at,
        actor: act.actor.clone(),
        act: act.act.clone(),
        conversation: act.conversation.clone(),
        turn: act.turn.clone(),
        execution: act.execution.clone(),
        runtime: act.runtime.clone(),
        because: act.because.clone(),
        caused_by: act.caused_by.clone(),
        about: act.about()?.clone(),
        detail: act.detail()?.clone(),
    })
}

/// `assigned_carrier`, from the acts this expectation directly caused.
fn assigned(expectation: &Act, direct: &[&Act]) -> Result<Assigned, OpError> {
    let mut acts = Vec::new();
    for act in direct {
        if act.is("expectation-assigned") && !act.about_items()?.is_empty() {
            acts.push(*act);
        }
    }
    acts.sort_by(|a, b| a.at.total_cmp(&b.at));
    if let Some(latest) = acts.last() {
        return Ok(Assigned {
            carrier: forms::first_about(latest)?,
            by: latest.actor.clone(),
            at: Some(latest.at),
            assignment: Some(latest.id.clone()),
            history: acts.iter().map(|act| act.id.clone()).collect(),
        });
    }
    if !expectation.about_items()?.is_empty() {
        return Ok(Assigned {
            carrier: forms::first_about(expectation)?,
            by: expectation.actor.clone(),
            at: Some(expectation.at),
            assignment: None,
            history: Vec::new(),
        });
    }
    Ok(Assigned {
        carrier: None,
        by: None,
        at: None,
        assignment: None,
        history: Vec::new(),
    })
}

fn execution_of(act: &Act) -> Option<&str> {
    act.execution.as_deref().filter(|id| !id.is_empty())
}

/// `closed_starts`, then the `live` it leaves. `order` is write order.
fn durable_open(mine: &[&Act], order: &HashMap<&str, usize>) -> Vec<String> {
    let key = |act: &Act| order.get(act.id.as_str()).copied();
    let is_end = |act: &Act| {
        act.act
            .as_deref()
            .is_some_and(|name| RUN_ENDS.contains(&name))
    };
    let starts: HashMap<&str, &Act> = mine
        .iter()
        .filter(|act| act.is("execution-started") && execution_of(act).is_some())
        .map(|act| (act.id.as_str(), *act))
        .collect();
    let mut latest: HashMap<&str, Option<usize>> = HashMap::new();
    let mut named: HashSet<&str> = HashSet::new();
    for end in mine.iter().filter(|act| is_end(act)) {
        let Some(execution) = execution_of(end) else {
            continue;
        };
        let own = end
            .caused_by
            .as_deref()
            .and_then(|cause| starts.get(cause).copied());
        let mark = key(own.unwrap_or(end));
        let held = latest.entry(execution).or_insert(mark);
        if *held < mark {
            *held = mark;
        }
        if let Some(own) = own
            && execution_of(own) == Some(execution)
        {
            named.insert(own.id.as_str());
        }
    }
    let mut open: Vec<String> = starts
        .values()
        .filter_map(|start| {
            let execution = execution_of(start)?;
            let closed = latest
                .get(execution)
                .is_some_and(|mark| named.contains(start.id.as_str()) || key(start) < *mark);
            (!closed).then(|| execution.to_owned())
        })
        .collect();
    open.sort();
    open.dedup();
    open
}

/// An entry linked into a response set, as far as `_input_given` reads it.
#[derive(Clone)]
struct Member {
    id: String,
    kind: Option<String>,
    by: Option<String>,
    at: f64,
    body: Option<String>,
}

/// `responses._members` of each set, in link order, before `_input_given` sorts them.
fn members(
    scope: &mut dyn ReadScope,
    sets: &[&str],
) -> Result<HashMap<String, Vec<Member>>, OpError> {
    let links = reads::links_to(scope, "in-response-set", sets)?;
    let mut read: HashMap<String, Member> = HashMap::new();
    if !links.is_empty() {
        let list = mentis_rules::id_list(links.iter().map(|link| link.from.as_str()));
        scope.query(MEMBERS, &[Param::Text(&list)], &mut |row| {
            let member = Member {
                id: text(row, 0)?.unwrap_or_default(),
                kind: text(row, 1)?,
                by: text(row, 2)?,
                at: real(row, 3)?,
                body: text(row, 4)?,
            };
            read.insert(member.id.clone(), member);
            Ok(Flow::Continue)
        })?;
    }
    let mut out: HashMap<String, Vec<Member>> = HashMap::new();
    for link in &links {
        if let Some(member) = read.get(&link.from) {
            out.entry(link.to.clone()).or_default().push(member.clone());
        }
    }
    Ok(out)
}

/// `_input_given`.
fn input_given(
    detail: &Object,
    responder: Option<&String>,
    sets: &HashMap<String, Vec<Member>>,
) -> Result<InputGiven, OpError> {
    let set = detail.get_or_null("response_set");
    let mut ready = Vec::new();
    if let (Some(sid), Some(responder)) = (detail.text("response_set")?, responder)
        && !sid.is_empty()
    {
        let mut before = HashSet::new();
        for id in detail.get_or_null("ready_before").items_or_none()? {
            before.insert(id.string()?);
        }
        let mut rows: Vec<(usize, &Member)> = sets
            .get(&sid)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .enumerate()
            .filter(|(_, member)| member.kind.as_deref() == Some("marked-ready"))
            .collect();
        rows.sort_by(|a, b| a.1.at.total_cmp(&b.1.at).then(a.0.cmp(&b.0)));
        for (_, member) in rows {
            if before.contains(&Some(member.id.clone())) || member.by.as_ref() != Some(responder) {
                continue;
            }
            let body = member
                .body
                .as_deref()
                .ok_or_else(|| python_says("a marked-ready with no body"))?;
            ready.push(MarkedReady {
                marked_ready: member.id.clone(),
                answers: Object::exactly(body)?
                    .get_or_null("answers")
                    .items_or_none()?,
                at: member.at,
            });
        }
    }
    Ok(InputGiven { set, ready })
}

/// `_form_post` of each form named. A form the record doesn't hold has none.
#[allow(clippy::type_complexity)]
fn form_posts(
    scope: &mut dyn ReadScope,
    named: &[&str],
) -> Result<(HashMap<String, Option<String>>, HashSet<String>), OpError> {
    let mut out = HashMap::new();
    let mut generated = HashSet::new();
    if named.is_empty() {
        return Ok((out, generated));
    }
    let list = mentis_rules::id_list(named.iter().copied());
    for act in forms::read_acts(scope, forms::BY_ID, &list)? {
        if act.detail_object()?.is_truthy("approval_artifacts")? {
            generated.insert(act.id.clone());
        }
        out.insert(act.id.clone(), act.turn.filter(|turn| !turn.is_empty()));
    }
    let mut attached: Vec<(String, String)> = Vec::new();
    scope.query(forms::ATTACHED, &[Param::Text(&list)], &mut |row| {
        if let (Some(form), Some(turn)) = (text(row, 0)?, text(row, 1)?)
            && !turn.is_empty()
        {
            attached.push((form, turn));
        }
        Ok(Flow::Continue)
    })?;
    for (form, turn) in attached {
        if let Some(held) = out.get_mut(&form) {
            held.get_or_insert(turn);
        }
    }
    Ok((out, generated))
}

/// What one batch read, for [`state`] to assemble each row from.
struct Batch<'a> {
    children: HashMap<&'a str, Vec<&'a Act>>,
    order: HashMap<&'a str, usize>,
    replies: HashMap<&'a str, Vec<&'a reads::Link>>,
    posts: HashMap<String, Option<String>>,
    generated: HashSet<String>,
    sets: HashMap<String, Vec<Member>>,
}

fn state(expectation: &Act, batch: &Batch<'_>) -> Result<ExpectationState, OpError> {
    let detail = Object::exactly(expectation.detail()?.text())?;
    let direct = batch
        .children
        .get(expectation.id.as_str())
        .map_or(&[][..], Vec::as_slice);
    let assigned = assigned(expectation, direct)?;
    let responder = assigned.carrier.clone();
    let mine = forms::own_acts(&expectation.id, &batch.children);
    for act in &mine {
        act.about()?;
        act.detail_decodes()?;
    }

    let by_responder = |act: &Act| responder.is_some() && act.actor == responder;
    let satisfied_by: Vec<String> = mine
        .iter()
        .filter(|act| act.is("expectation-met"))
        .map(|act| act.id.clone())
        .collect();
    let is_form = detail.is_truthy("form")?;
    let answers: Vec<&&Act> = mine
        .iter()
        .filter(|act| is_form && act.is("decision-answered") && by_responder(act))
        .collect();
    let replies_from_expected: Vec<Stored> = if is_form {
        let mut said = Vec::with_capacity(answers.len());
        for act in &answers {
            said.push(act.detail_object()?.get_or_null("reply"));
        }
        said
    } else if responder.is_none() {
        // no responder: no reply is from them, whatever the Turn
        Vec::new()
    } else {
        // A request with no Turn has no replies (Python's `_replies_to(None)` is empty): only a
        // response or an explicit resolution that addresses THAT request answers it.
        match expectation.turn.as_deref() {
            None => Vec::new(),
            Some(turn) => batch
                .replies
                .get(turn)
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .filter(|link| responder.is_some() && link.attributed_to == responder)
                .map(|link| Stored::of(&link.from))
                .collect(),
        }
    };
    let withdrawn = forms::withdrawn_in(&mine, responder.as_ref())?;
    let lapsed = forms::lapsed_in(&mine)?;

    let mut present = !satisfied_by.is_empty() || !replies_from_expected.is_empty();
    if detail.is_truthy("reconsideration")? {
        // The owner's choice or withdrawal closes it -- or its asker taking it back
        // (`withdraw_decision`'s lapse, written by whoever asked). That answers and selects
        // nothing; it only stops the question being owed. Anybody else's lapse does not.
        present = withdrawn.is_some()
            || lapsed
                .as_ref()
                .is_some_and(|l| l.by.is_some() && l.by == expectation.actor);
        for act in &mine {
            present = present
                || (act.is("expectation-met")
                    && act.actor == responder
                    && act.detail_object()?.get("selections").is_some());
        }
    }
    let input = if detail.says("expects", "input")? {
        let given = input_given(&detail, responder.as_ref(), &batch.sets)?;
        present = withdrawn.is_some() || !given.ready.is_empty();
        Some(given)
    } else {
        None
    };

    let form = if is_form {
        Some(
            detail
                .text("form")?
                .ok_or_else(|| python_says("a form that isn't a reference"))?,
        )
    } else {
        None
    };
    let turn = match &form {
        Some(form) => batch.posts.get(form).cloned().flatten(),
        None => expectation.turn.clone(),
    };
    let mut failures = Vec::new();
    let mut delegations = Vec::new();
    for act in &mine {
        if act.is("delivery-failed") {
            failures.push(Failure {
                act: act.id.clone(),
                because: act.because.clone(),
                at: act.at,
            });
        } else if act.is("work-delegated") {
            delegations.push(Delegation {
                act: act.id.clone(),
                expectation: act
                    .about_items()?
                    .into_iter()
                    .next()
                    .unwrap_or_else(Stored::null),
                by: act.actor.clone(),
                at: act.at,
            });
        }
    }
    let latest = latest_of(&mine);
    Ok(ExpectationState {
        expectation: expectation.id.clone(),
        turn,
        conversation: expectation.conversation.clone(),
        expects: detail.get_or_null("expects"),
        requires: detail.get_or_null("requires").items_or_none()?,
        options: detail.get_or_null("options"),
        material: detail.get_or_null("material").items_or_none()?,
        because: expectation.because.clone(),
        recorded_by: expectation.actor.clone(),
        requested_by: expectation.actor.clone(),
        unassigned: responder.is_none(),
        expected_of: responder,
        assigned,
        response_present: present,
        satisfied_by,
        withdrawn,
        lapsed,
        replies_from_expected,
        durable_open: durable_open(&mine, &batch.order),
        failures,
        delegations,
        latest_activity: latest.map(row_of).transpose()?,
        input,
        index: is_form.then(|| detail.get_or_null("index")),
        question: is_form.then(|| detail.get_or_null("question")),
        presentation_fields: if detail.says("expects", "decision")? {
            Some(crate::decision_presentation::fields(
                &detail,
                expectation.because.as_deref(),
                form.as_ref().is_some_and(|id| batch.generated.contains(id)),
            )?)
        } else {
            None
        },
        answer: if is_form {
            Some(
                answers
                    .first()
                    .map(|act| forms::answer_of(act))
                    .transpose()?,
            )
        } else {
            None
        },
        form: form.as_ref().map(Stored::of),
    })
}

/// `latest_activity`'s act: `max` keeps the first of equal times, and `mine` is in time order.
fn latest_of<'a>(mine: &[&'a Act]) -> Option<&'a Act> {
    let mut latest: Option<&Act> = None;
    for act in mine {
        if latest.is_none_or(|held| act.at > held.at) {
            latest = Some(act);
        }
    }
    latest
}

/// The heavy acts' `detail`s [`state`] never looks into: a run's start, its operations and what it
/// returned (most of a busy Conversation's bytes). Held back where SQLite finds them JSON, and
/// read again for the one act per expectation that is shown whole, its `latest_activity`.
const UNDER_HELD: &str = "WITH RECURSIVE under(id, act) AS ( \
       SELECT o.id, o.act FROM operational o \
       WHERE o.caused_by IN (SELECT value FROM json_each(?1)) \
       UNION SELECT o.id, o.act FROM under u JOIN operational o ON o.caused_by = u.id \
         WHERE u.act IS NOT 'expectation-recorded'), \
     held AS ( \
       SELECT seq, id, act, at, actor, conversation, turn, execution, runtime, because, caused_by, \
              about, detail, \
              (+act IN ('execution-started', 'result-returned', 'operation-answered', \
                        'work-resumed', 'artifacts-made-available') \
               AND coalesce(json_valid(detail), 0)) AS kept \
       FROM operational WHERE id IN (SELECT id FROM under)) \
     SELECT id, act, at, actor, conversation, turn, execution, runtime, because, caused_by, about, \
            CASE WHEN kept THEN NULL ELSE detail END, kept FROM held ORDER BY seq";

/// The held-back `detail` of an act that is some expectation's `latest_activity`.
const DETAILS: &str =
    "SELECT id, detail FROM operational WHERE id IN (SELECT value FROM json_each(?1))";

/// Reads back the `detail` [`UNDER_HELD`] held of each expectation's latest act. One statement,
/// where there is one.
fn give_latest(
    scope: &mut dyn ReadScope,
    found: &HashMap<&str, &Act>,
    under: &mut [Act],
) -> Result<(), OpError> {
    let wanted: HashSet<String> = {
        let mut children: HashMap<&str, Vec<&Act>> = HashMap::new();
        for act in under.iter() {
            if let Some(cause) = act.caused_by.as_deref() {
                children.entry(cause).or_default().push(act);
            }
        }
        found
            .keys()
            .filter_map(|id| latest_of(&forms::own_acts(id, &children)))
            .filter(|act| act.detail_held())
            .map(|act| act.id.clone())
            .collect()
    };
    if wanted.is_empty() {
        return Ok(());
    }
    let mut details: HashMap<String, String> = HashMap::with_capacity(wanted.len());
    scope.query(
        DETAILS,
        &[Param::Text(&mentis_rules::id_list(
            wanted.iter().map(String::as_str),
        ))],
        &mut |row| {
            if let (Some(id), Some(detail)) = (text(row, 0)?, text(row, 1)?) {
                details.insert(id, detail);
            }
            Ok(Flow::Continue)
        },
    )?;
    for act in under.iter_mut() {
        if act.detail_held()
            && let Some(detail) = details.get(&act.id)
        {
            act.give_detail(detail);
        }
    }
    Ok(())
}

/// `_expectation_states(rows, open_only=False)` of these ids, in the order asked. An id that isn't
/// an expectation is left out, where Python raises at it: what that means is the route's to say.
pub(crate) fn states(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<Vec<ExpectationState>, OpError> {
    let missing = SHARED.with(|shared| {
        shared.borrow().as_ref().map(|held| {
            let mut missing: Vec<String> = ids
                .iter()
                .filter(|id| !held.contains_key(*id))
                .cloned()
                .collect();
            missing.sort_unstable();
            missing.dedup();
            missing
        })
    });
    let Some(missing) = missing else {
        return Ok(states_and_under(scope, ids)?.0);
    };
    let read = if missing.is_empty() {
        Vec::new()
    } else {
        states_and_under(scope, &missing)?.0
    };
    SHARED.with(|shared| {
        let mut shared = shared.borrow_mut();
        let held = shared.as_mut().expect("held while this read runs");
        for state in read {
            held.insert(state.expectation.clone(), state);
        }
        Ok(ids.iter().filter_map(|id| held.get(id).cloned()).collect())
    })
}

thread_local! {
    /// The states read so far by the read that holds [`Shared`], by expectation id.
    static SHARED: std::cell::RefCell<Option<HashMap<String, ExpectationState>>> =
        const { std::cell::RefCell::new(None) };
}

/// While held, [`states`] reads each expectation's state once and answers it again from what it
/// read. For one read (one scope, so one snapshot) that asks for the same expectations from more
/// than one of its pieces: the whole Conversation read's flow and its `owed`. A state is the
/// expectation's own acts and the records they name, whichever other ids were asked with it, so
/// what is answered again is what reading it again would answer. Dropped, it forgets them.
pub(crate) struct Shared {
    outer: bool,
}

impl Shared {
    /// Holds the states for the rest of the current read; inside another holder, shares its.
    pub(crate) fn hold() -> Shared {
        SHARED.with(|shared| {
            let mut shared = shared.borrow_mut();
            if shared.is_some() {
                return Shared { outer: false };
            }
            *shared = Some(HashMap::new());
            Shared { outer: true }
        })
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        if self.outer {
            SHARED.with(|shared| *shared.borrow_mut() = None);
        }
    }
}

/// [`states`], with every act it read under the expectations (in write order), for a reader that
/// walks their own acts too (`_child_state`).
pub(crate) fn states_and_under(
    scope: &mut dyn ReadScope,
    ids: &[String],
) -> Result<(Vec<ExpectationState>, Vec<Act>), OpError> {
    if ids.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let asked = mentis_rules::id_list(ids.iter().map(String::as_str));
    let acts = forms::read_acts(scope, forms::BY_ID, &asked)?;
    let found: HashMap<&str, &Act> = acts
        .iter()
        .filter(|act| act.is("expectation-recorded"))
        .map(|act| (act.id.as_str(), act))
        .collect();
    if found.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let roots = mentis_rules::id_list(found.keys().copied());
    let mut under = Vec::new();
    scope.query(UNDER_HELD, &[Param::Text(&roots)], &mut |row| {
        under.push(Act::read_held(row, 0)?);
        Ok(Flow::Continue)
    })?;
    give_latest(scope, &found, &mut under)?;
    let mut order = HashMap::with_capacity(under.len());
    let mut children: HashMap<&str, Vec<&Act>> = HashMap::new();
    for (seq, act) in under.iter().enumerate() {
        order.insert(act.id.as_str(), seq);
        if let Some(cause) = act.caused_by.as_deref() {
            children.entry(cause).or_default().push(act);
        }
    }

    let mut turns: Vec<&str> = Vec::new();
    let mut named: Vec<String> = Vec::new();
    let mut wanted: Vec<String> = Vec::new();
    for act in found.values() {
        let detail = Object::exactly(act.detail()?.text())?;
        if detail.is_truthy("form")? {
            named.extend(detail.text("form")?);
        } else if let Some(turn) = act.turn.as_deref() {
            turns.push(turn);
        }
        if detail.says("expects", "input")? {
            wanted.extend(detail.text("response_set")?.filter(|set| !set.is_empty()));
        }
    }
    let links = reads::links_to(scope, reads::REPLIES_TO, &turns)?;
    let mut replies: HashMap<&str, Vec<&reads::Link>> = HashMap::new();
    for link in &links {
        replies.entry(link.to.as_str()).or_default().push(link);
    }
    let named: Vec<&str> = named.iter().map(String::as_str).collect();
    let (posts, generated) = form_posts(scope, &named)?;
    let wanted: Vec<&str> = wanted.iter().map(String::as_str).collect();
    let sets = members(scope, &wanted)?;

    let batch = Batch {
        children,
        order,
        replies,
        posts,
        generated,
        sets,
    };
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(act) = found.get(id.as_str()) {
            out.push(state(act, &batch)?);
        }
    }
    drop(batch);
    Ok((out, under))
}
