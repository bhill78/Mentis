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
                participant: PERSON.into()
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
