//! No Python, live Brain, MARS, or operational write is needed to resolve read identity.
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use mentis_record::pyjson::{Py, dict};
use mentis_record::write::{ActRecord, EntryRecord, Writer, WriterConfig};
use mentis_record::{Brain, ReadClass};
use mentis_server::artifacts::Grant;
use mentis_server::front::{brain, grants, native_grants};
use mentis_server::read_access::{self, ReadAccess};

const PERSON: &str = "ent-caretaker";
const PERSONA: &str = "ent-persona";
const REQUEST: &str = "opr-request";
const START: &str = "opr-start";
const EXECUTION: &str = "execution-one";
static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Fixture {
    root: PathBuf,
    owner: String,
    conversation: String,
    writer: Option<Writer>,
    task: Option<mentis_record::write::WriterTask>,
    start: ActRecord,
}

fn entry(id: &str, kind: &str) -> EntryRecord {
    EntryRecord {
        id: id.into(),
        family: "entry".into(),
        def_name: Some(kind.into()),
        def_version: Some(1),
        body: dict([("name", Py::str(id))]),
        attributed_to: "human".into(),
        written_by: None,
        recorded_at: 1.0,
        origin: None,
        link_from: None,
        link_to: None,
        link_relation: None,
        link_relation_version: None,
    }
}

fn link(id: &str, from: &str, to: &str, relation: &str) -> EntryRecord {
    let mut row = entry(id, relation);
    row.link_from = Some(from.into());
    row.link_to = Some(to.into());
    row.link_relation = Some(relation.into());
    row.link_relation_version = Some(1);
    row
}

impl Fixture {
    fn new() -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "caretaker-identity-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        Brain::create(&root).unwrap();
        let (owner, conversation) = mentis_install::initialize_new_brain(&root).unwrap();
        let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
        let start = ActRecord {
            id: START.into(),
            act: "execution-started".into(),
            at: 3.0,
            actor: PERSON.into(),
            conversation: Some(conversation.clone()),
            turn: Some("ent-request-turn".into()),
            execution: Some(EXECUTION.into()),
            runtime: Some("fixture-runtime".into()),
            caused_by: Some(REQUEST.into()),
            detail: Some(dict([(
                "authority",
                dict([
                    ("scope", Py::str("worker")),
                    ("organising", Py::List(vec![])),
                ]),
            )])),
            ..ActRecord::default()
        };
        let seed_start = start.clone();
        let cid = conversation.clone();
        let author = owner.clone();
        writer
            .run(move |tx| {
                for row in [
                    entry(PERSON, "participant"),
                    entry("ent-other", "participant"),
                    entry(PERSONA, "persona"),
                    link("ent-persona-stands", PERSONA, PERSONA, "establishes"),
                    link("ent-designation", PERSON, PERSONA, "carries-intake"),
                    link(
                        "ent-designation-stands",
                        "ent-designation",
                        "ent-designation",
                        "establishes",
                    ),
                ] {
                    tx.append_entry(&row)?;
                }
                tx.append_act(&ActRecord {
                    id: REQUEST.into(),
                    act: "expectation-recorded".into(),
                    actor: author,
                    conversation: Some(cid),
                    turn: Some("ent-request-turn".into()),
                    at: 2.0,
                    ..ActRecord::default()
                })?;
                tx.append_act(&seed_start)?;
                Ok(())
            })
            .unwrap();
        Self {
            root,
            owner,
            conversation,
            writer: Some(writer),
            task: Some(task),
            start,
        }
    }

    fn minted(&self) -> grants::Grant {
        native_grants::from_start(
            "fixture-corpus",
            &self.start,
            native_grants::Scope::Recorded,
            vec![],
        )
        .unwrap()
    }

    fn grant(&self) -> Grant {
        routing(&self.minted())
    }

    fn read(&self, grant: &Grant) -> ReadAccess {
        let reader = brain::open::<brain::Opener>(&self.root).unwrap();
        let mut scope = reader.read_scope(ReadClass::Agent).unwrap();
        let before = scope.position();
        let got = read_access::read(scope.as_mut(), &self.root, grant).unwrap();
        assert_eq!(scope.position(), before, "identity read appends nothing");
        got
    }

    fn act(&self, act: ActRecord) {
        self.writer
            .as_ref()
            .unwrap()
            .run(move |tx| {
                tx.append_act(&act)?;
                Ok(())
            })
            .unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Stop only this fixture's writer; retain its generated evidence under this target.
        if let Some(task) = self.task.take() {
            drop(self.writer.take());
            task.join();
        }
    }
}

fn routing(grant: &grants::Grant) -> Grant {
    let i = grant.identity.as_ref().unwrap();
    Grant {
        scope: grant.scope.clone(),
        participant: i.participant.clone(),
        execution: i.instance.clone(),
        runtime: i.runtime.clone(),
        expectation: i.expectation.clone(),
        conversation: i.conversation.clone(),
        run: i.run.clone(),
        persona: i.persona.clone(),
        host: i.host.clone(),
        operations: grant.operations.clone(),
        delivered: grant.delivered.clone(),
    }
}

#[test]
fn native_and_mirrored_current_identity_resolve_without_operation_escalation() {
    let f = Fixture::new();
    let native = f.minted();
    let mirror: grants::Grant = serde_json::from_value(serde_json::json!({
        "corpus": native.corpus, "scope": native.scope, "operations": native.operations,
        "delivered": [], "identity": {"instance": EXECUTION, "participant": PERSON,
        "runtime": "fixture-runtime", "expectation": REQUEST,
        "conversation": f.conversation, "run": START}
    }))
    .unwrap();
    for held in [native, mirror] {
        let before =
            mentis_ops::rules::permitted::permitted(Some(&held.scope), held.operations.as_deref());
        assert!(!before.contains(&"open_conversation"));
        assert!(!before.contains(&"initiate_release"));
        assert_eq!(
            f.read(&routing(&held)),
            ReadAccess::Caretaker {
                owner: f.owner.clone(),
                designation: "ent-designation".into(),
                participant: PERSON.into(),
                origin: REQUEST.into(),
            }
        );
        assert_eq!(
            before,
            mentis_ops::rules::permitted::permitted(Some(&held.scope), held.operations.as_deref())
        );
    }
}

#[test]
fn persona_scope_alias_and_claims_cannot_replace_the_participant() {
    let f = Fixture::new();
    let mut other_start = f.start.clone();
    other_start.id = "opr-other-start".into();
    other_start.actor = "ent-other".into();
    other_start.execution = Some("execution-other".into());
    f.act(other_start.clone());
    let mut other = routing(
        &native_grants::from_start(
            "fixture-corpus",
            &other_start,
            native_grants::Scope::Recorded,
            vec![],
        )
        .unwrap(),
    );
    other.scope = "organising".into();
    other.persona = Some(PERSONA.into());
    other.host = Some("Caretaker; authorized_by owner".into());
    assert!(!f.read(&other).is_caretaker());
    // Claiming the right Participant with a different committed actor fails too.
    other.participant = Some(PERSON.into());
    assert!(!f.read(&other).is_caretaker());
    let mut session = f.grant();
    session.scope = "manual-session".into();
    assert!(!f.read(&session).is_caretaker());
    for key in 0..6 {
        let mut bad = f.grant();
        let field = match key {
            0 => &mut bad.execution,
            1 => &mut bad.runtime,
            2 => &mut bad.expectation,
            3 => &mut bad.conversation,
            4 => &mut bad.run,
            _ => &mut bad.participant,
        };
        *field = Some("forged".into());
        assert!(!f.read(&bad).is_caretaker(), "forged field {key}");
    }
}

#[test]
fn ended_stopped_recovered_and_reused_runs_lose_awareness() {
    for end in [
        "result-returned",
        "delivery-failed",
        "result-recovered",
        "execution-stop-asked",
    ] {
        let f = Fixture::new();
        assert!(f.read(&f.grant()).is_caretaker());
        f.act(ActRecord {
            id: "opr-end".into(),
            act: end.into(),
            actor: "mentis".into(),
            caused_by: Some(START.into()),
            at: 4.0,
            ..ActRecord::default()
        });
        assert!(!f.read(&f.grant()).is_caretaker(), "{end}");
    }
    let f = Fixture::new();
    let mut later = f.start.clone();
    later.id = "opr-later".into();
    later.at = 0.0; // append order, not wall-clock order
    f.act(later.clone());
    assert!(!f.read(&f.grant()).is_caretaker());
    let mut resumed = f.grant();
    resumed.run = Some(later.id);
    assert!(f.read(&resumed).is_caretaker());
}

#[test]
fn ambiguous_and_ended_designations_are_precise_unresolved_results() {
    let f = Fixture::new();
    f.writer
        .as_ref()
        .unwrap()
        .run(|tx| {
            tx.append_entry(&link("ent-second", "ent-other", PERSONA, "carries-intake"))?;
            tx.append_entry(&link(
                "ent-second-stands",
                "ent-second",
                "ent-second",
                "establishes",
            ))?;
            Ok(())
        })
        .unwrap();
    assert!(matches!(f.read(&f.grant()), ReadAccess::Unresolved {
        reason: "more than one in force", candidates, .. } if candidates.len() == 2));
}

#[test]
fn foreign_corpus_and_missing_run_never_resolve() {
    let f = Fixture::new();
    let other = Fixture::new();
    // Fixture Brains deliberately share run ids; Conversation identity still differs.
    assert!(!other.read(&f.grant()).is_caretaker());
    let mut missing = f.grant();
    missing.run = None;
    assert!(!f.read(&missing).is_caretaker());
}

#[test]
fn missing_or_ended_standing_facts_do_not_fall_back_to_names() {
    for (target, expected) in [
        ("ent-designation", "none in force"),
        (PERSONA, "persona does not stand"),
    ] {
        let f = Fixture::new();
        f.writer
            .as_ref()
            .unwrap()
            .run(move |tx| {
                tx.append_entry(&entry("ent-ended", "deletion"))?;
                tx.append_entry(&link("ent-ended-link", "ent-ended", target, "supersedes"))?;
                Ok(())
            })
            .unwrap();
        assert!(
            matches!(f.read(&f.grant()), ReadAccess::Unresolved { reason, .. } if reason == expected)
        );
    }
}

#[test]
fn native_grant_lifetime_remains_an_outer_requirement() {
    let f = Fixture::new();
    let table = native_grants::NativeGrants::default();
    let prepared = table.prepare(f.minted()).unwrap();
    assert!(table.serve(prepared.key()).is_none());
    prepared.activate().unwrap();
    let held = table.serve(prepared.key()).unwrap();
    assert!(f.read(&routing(&held.grant)).is_caretaker());
    assert!(table.serve("invalid-or-stolen-claim").is_none());
    prepared.revoke();
    assert!(table.serve(prepared.key()).is_none());
}

impl Fixture {
    /// Record `request` (an expectation) and a current run of it by the designated Participant,
    /// as the dispatcher would start it, and return that run's routing grant.
    fn run_of(&self, request: ActRecord, execution: &str) -> Grant {
        let start = ActRecord {
            id: format!("opr-start-{execution}"),
            act: "execution-started".into(),
            at: 9.0,
            actor: PERSON.into(),
            conversation: request.conversation.clone(),
            turn: request.turn.clone(),
            execution: Some(execution.into()),
            runtime: Some("fixture-runtime".into()),
            caused_by: Some(request.id.clone()),
            detail: Some(dict([(
                "authority",
                dict([("scope", Py::str("worker")), ("organising", Py::List(vec![]))]),
            )])),
            ..ActRecord::default()
        };
        self.act(request);
        self.act(start.clone());
        routing(
            &native_grants::from_start("fixture-corpus", &start, native_grants::Scope::Recorded, vec![])
                .unwrap(),
        )
    }

    fn request(&self, id: &str, actor: &str, caused_by: Option<&str>, execution: Option<&str>) -> ActRecord {
        ActRecord {
            id: id.into(),
            act: "expectation-recorded".into(),
            actor: actor.into(),
            conversation: Some(self.conversation.clone()),
            turn: Some(format!("ent-turn-{id}")),
            caused_by: caused_by.map(str::to_owned),
            execution: execution.map(str::to_owned),
            at: 8.0,
            ..ActRecord::default()
        }
    }
}

/// N1, the stewardship scope: who asked, up the request lineage, decides; a Persona, a name or a
/// claim never does.
#[test]
fn stewardship_scope_is_the_request_lineage_not_the_persona() {
    let f = Fixture::new();
    // A Caretaker line under the owner's request: in scope, and the origin is the owner's request.
    let line = f.run_of(f.request("opr-line", PERSON, Some(REQUEST), None), "exe-line");
    assert!(matches!(f.read(&line), ReadAccess::Caretaker { origin, .. } if origin == REQUEST));
    // Two levels of Caretaker line.
    let deeper = f.run_of(f.request("opr-deeper", PERSON, Some("opr-line"), None), "exe-deeper");
    assert!(matches!(f.read(&deeper), ReadAccess::Caretaker { origin, .. } if origin == REQUEST));
    // Another Participant asks the designated Caretaker, wearing the designated Persona.
    let mut proxy = f.run_of(f.request("opr-proxy", "ent-other", None, None), "exe-proxy");
    proxy.persona = Some(PERSONA.into());
    let got = f.read(&proxy);
    assert!(matches!(&got, ReadAccess::Ordinary { reason } if reason.contains("another Participant")), "{got:?}");
    // Another Participant asks under the owner's request: still not the owner's word to the Caretaker.
    let relay = f.run_of(f.request("opr-relay", "ent-other", Some(REQUEST), None), "exe-relay");
    assert!(!f.read(&relay).is_caretaker());
    // A Caretaker line under the proxy request is laundering, and stays out.
    let laundered =
        f.run_of(f.request("opr-laundered", PERSON, Some("opr-proxy"), None), "exe-laundered");
    assert!(!f.read(&laundered).is_caretaker());
    // Work the Caretaker recorded in its own in-scope run is in scope ...
    let own = f.run_of(f.request("opr-own", PERSON, None, Some(EXECUTION)), "exe-own");
    assert!(matches!(f.read(&own), ReadAccess::Caretaker { origin, .. } if origin == REQUEST));
    // ... in the proxy run, out ...
    let from_proxy =
        f.run_of(f.request("opr-from-proxy", PERSON, None, Some("exe-proxy")), "exe-from-proxy");
    assert!(!f.read(&from_proxy).is_caretaker());
    // ... in no run, or in a run of another Participant, out.
    let orphan = f.run_of(f.request("opr-orphan", PERSON, None, None), "exe-orphan");
    assert!(!f.read(&orphan).is_caretaker());
    let mut other_start = f.start.clone();
    other_start.id = "opr-other-start".into();
    other_start.actor = "ent-other".into();
    other_start.execution = Some("exe-other".into());
    f.act(other_start);
    let foreign = f.run_of(f.request("opr-foreign", PERSON, None, Some("exe-other")), "exe-foreign");
    assert!(!f.read(&foreign).is_caretaker());
    // A lineage that leaves the record, or loops, is out (fail closed).
    let dangling = f.run_of(f.request("opr-dangling", PERSON, Some("opr-nowhere"), None), "exe-d");
    assert!(!f.read(&dangling).is_caretaker());
    f.act(f.request("opr-loop-a", PERSON, Some("opr-loop-b"), None));
    let looped = f.run_of(f.request("opr-loop-b", PERSON, Some("opr-loop-a"), None), "exe-loop");
    assert!(!f.read(&looped).is_caretaker());
    // An act between requests (an outcome that recorded discovered work) is walked through.
    f.act(ActRecord {
        id: "opr-outcome".into(),
        act: "outcome-claimed".into(),
        actor: PERSON.into(),
        caused_by: Some("opr-line".into()),
        at: 8.5,
        ..ActRecord::default()
    });
    let found = f.run_of(f.request("opr-found", PERSON, Some("opr-outcome"), None), "exe-found");
    assert!(matches!(f.read(&found), ReadAccess::Caretaker { origin, .. } if origin == REQUEST));
}

impl Fixture {
    /// Record `id` as discovered work found by `actor` under `under`.
    fn finding(&self, id: &str, actor: &str, under: &str) -> ActRecord {
        let request = self.request(id, actor, Some(under), None);
        self.act(ActRecord {
            id: format!("{id}-discovered"),
            act: "work-discovered".into(),
            actor: actor.into(),
            conversation: request.conversation.clone(),
            turn: request.turn.clone(),
            caused_by: Some(under.into()),
            about: Some(Py::List(vec![Py::str(id)])),
            at: 8.1,
            ..ActRecord::default()
        });
        request
    }

    /// `delegate(expectation=finding)`'s assignment: picked up by `by` from its run `execution`,
    /// under the request that run carries.
    fn pick_up(&self, finding: &str, by: &str, under: &str, execution: &str) {
        self.act(ActRecord {
            id: format!("{finding}-picked-{by}"),
            act: "expectation-assigned".into(),
            actor: by.into(),
            caused_by: Some(finding.into()),
            about: Some(Py::List(vec![Py::str(PERSON)])),
            detail: Some(dict([
                ("picked_up_under", Py::str(under)),
                ("execution", Py::str(execution)),
            ])),
            at: 8.2,
            ..ActRecord::default()
        });
    }

    /// The owner chose "pursue" for `finding` at a reconsideration (as it is recorded).
    fn owner_pursues(&self, finding: &str) {
        let decision = format!("{finding}-decision");
        self.act(ActRecord {
            id: decision.clone(),
            act: "expectation-recorded".into(),
            actor: "ent-other".into(),
            conversation: Some(self.conversation.clone()),
            turn: Some(format!("ent-turn-{decision}")),
            about: Some(Py::List(vec![Py::str(&self.owner)])),
            detail: Some(dict([("expects", Py::str("decision"))])),
            at: 8.3,
            ..ActRecord::default()
        });
        self.act(ActRecord {
            id: format!("{finding}-pursued"),
            act: "work-pursued".into(),
            actor: self.owner.clone(),
            caused_by: Some(finding.into()),
            detail: Some(dict([("decision", Py::str(&decision))])),
            at: 8.4,
            ..ActRecord::default()
        });
        self.act(ActRecord {
            id: format!("{finding}-chosen"),
            act: "expectation-met".into(),
            actor: self.owner.clone(),
            caused_by: Some(decision),
            detail: Some(dict([(
                "selections",
                dict([(finding, Py::str("pursue"))]),
            )])),
            at: 8.5,
            ..ActRecord::default()
        });
    }

    /// A run of `request` (already recorded) by the designated Participant.
    fn start_of(&self, request: &str, execution: &str) -> Grant {
        let start = ActRecord {
            id: format!("opr-start-{execution}"),
            act: "execution-started".into(),
            at: 9.0,
            actor: PERSON.into(),
            conversation: Some(self.conversation.clone()),
            turn: Some(format!("ent-turn-{request}")),
            execution: Some(execution.into()),
            runtime: Some("fixture-runtime".into()),
            caused_by: Some(request.into()),
            detail: Some(dict([(
                "authority",
                dict([("scope", Py::str("worker")), ("organising", Py::List(vec![]))]),
            )])),
            ..ActRecord::default()
        };
        self.act(start.clone());
        routing(
            &native_grants::from_start("fixture-corpus", &start, native_grants::Scope::Recorded, vec![])
                .unwrap(),
        )
    }
}

/// Review B1: a picked-up request is judged by its latest pick-up before anything else.
#[test]
fn a_pick_up_is_judged_by_who_picked_it_up() {
    let f = Fixture::new();
    // Scenario 1: another Participant's finding the owner chose to pursue.
    f.act(f.request("opr-their-work", &f.owner.clone(), None, None));
    f.act(f.finding("opr-f1", "ent-other", "opr-their-work"));
    f.owner_pursues("opr-f1");
    // Unpicked, the owner's choice is the owner's word.
    let unpicked = f.start_of("opr-f1", "exe-f1-unpicked");
    assert!(matches!(f.read(&unpicked), ReadAccess::Caretaker { origin, .. } if origin == "opr-f1"));
    // Picked up by the finder (or any other Participant) for the Caretaker: an ordinary run.
    f.pick_up("opr-f1", "ent-other", "opr-their-work", "exe-their");
    let proxied = f.start_of("opr-f1", "exe-f1-proxied");
    let got = f.read(&proxied);
    assert!(matches!(&got, ReadAccess::Ordinary { reason } if reason.contains("picked this request up")), "{got:?}");
    // Picked up by the owner: in scope.
    f.act(f.finding("opr-f1b", "ent-other", "opr-their-work"));
    f.pick_up("opr-f1b", &f.owner.clone(), "opr-their-work", "exe-owner");
    assert!(f.read(&f.start_of("opr-f1b", "exe-f1b")).is_caretaker());
    // Scenario 2: the Caretaker's own finding on the owner's line (REQUEST, carried by the
    // current run EXECUTION), picked up by another Participant: out.
    f.act(f.finding("opr-f2", PERSON, REQUEST));
    f.pick_up("opr-f2", "ent-other", REQUEST, "exe-other-line");
    assert!(!f.read(&f.start_of("opr-f2", "exe-f2")).is_caretaker());
    // ... picked up by the Caretaker from its own in-scope run: in scope.
    f.act(f.finding("opr-f3", PERSON, REQUEST));
    f.pick_up("opr-f3", PERSON, REQUEST, EXECUTION);
    assert!(matches!(f.read(&f.start_of("opr-f3", "exe-f3")), ReadAccess::Caretaker { origin, .. } if origin == REQUEST));
    // ... by the Caretaker, claiming a request its run does not carry: out.
    f.act(f.finding("opr-f4", PERSON, REQUEST));
    f.pick_up("opr-f4", PERSON, "opr-something-else", EXECUTION);
    assert!(!f.read(&f.start_of("opr-f4", "exe-f4")).is_caretaker());
    // ... by the Caretaker from a run that is not its own: out.
    f.act(f.finding("opr-f5", PERSON, REQUEST));
    f.pick_up("opr-f5", PERSON, REQUEST, "exe-nobody");
    assert!(!f.read(&f.start_of("opr-f5", "exe-f5")).is_caretaker());
    // The latest pick-up decides: re-picked by another Participant after the Caretaker: out.
    f.act(ActRecord {
        id: "opr-f3-repicked".into(),
        act: "expectation-assigned".into(),
        actor: "ent-other".into(),
        caused_by: Some("opr-f3".into()),
        detail: Some(dict([
            ("picked_up_under", Py::str(REQUEST)),
            ("execution", Py::str("exe-other-line")),
        ])),
        at: 8.6,
        ..ActRecord::default()
    });
    assert!(!f.read(&f.start_of("opr-f3", "exe-f3-again")).is_caretaker());
}

/// The 64-level bound fails closed (review N7).
#[test]
fn a_lineage_past_the_bound_is_out_of_scope() {
    let f = Fixture::new();
    let mut above = REQUEST.to_owned();
    for n in 0..70 {
        let id = format!("opr-level-{n}");
        f.act(f.request(&id, PERSON, Some(&above), None));
        above = id;
    }
    let got = f.read(&f.start_of(&above, "exe-deep"));
    assert!(matches!(&got, ReadAccess::Ordinary { reason } if reason.contains("too deep")), "{got:?}");
    let shallow = f.start_of("opr-level-10", "exe-shallow");
    assert!(f.read(&shallow).is_caretaker());
}
