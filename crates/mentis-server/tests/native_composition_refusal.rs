//! A dispatch whose governing material cannot be composed is refused (delivery-fix F5): no
//! prompt is built, the reason is recorded under the request as a failure before any start, and
//! the request stays retryable. There is no other rendering of governing material.
//!
//! Each request fails for its own reason: the Persona it wears is unreadable, a placement at its
//! Conversation cannot be read, the Workflow step it was delegated for cannot be said, and the
//! composer cannot say its Conversation. The step's request is then repaired and dispatched again.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use mentis_record::write::{Writer, WriterConfig};
use mentis_record::{Flow, Param};
use mentis_server::front::native_grants::NativeGrants;
use mentis_server::mars::{LOCAL, NodeOffer, admission, handoff};
use serde_json::{Map, Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn side(args: &[&str]) -> String {
    let python =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let made = Command::new(python)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/composition_refusal_side.py"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    String::from_utf8(made.stdout).unwrap()
}

/// (act, because, detail) of every act the request caused, in write order.
fn caused(writer: &Writer, request: &str) -> Vec<(String, String, Value)> {
    let request = request.to_owned();
    writer
        .run(move |tx| {
            let mut out = Vec::new();
            tx.query(
                "SELECT act, because, detail FROM operational WHERE caused_by = ?1 ORDER BY seq",
                &[Param::Text(&request)],
                &mut |row| {
                    out.push((
                        row.value(0)?.text().unwrap_or("").to_owned(),
                        row.value(1)?.text().unwrap_or("").to_owned(),
                        serde_json::from_str(row.value(2)?.text().unwrap_or("null")).unwrap(),
                    ));
                    Ok(Flow::Continue)
                },
            )?;
            Ok(out)
        })
        .unwrap()
}

fn dispatch(writer: &Writer, root: &Path, request: &str) -> Result<handoff::Prepared, String> {
    let grants = NativeGrants::default();
    let offer = NodeOffer {
        node: LOCAL.into(),
        generation: 1,
        facts: None,
        backends: vec![json!({"id": "codex", "available": true,
            "contract": {"capabilities": {"permission_enforcement": {"unasked": []}}}})],
        capacity: json!({"codex": {"state": "available"}}),
        backends_error: None,
        capacity_error: None,
    };
    handoff::compose(
        writer,
        request,
        handoff::Environment {
            root,
            workspace: root,
            offers: &[offer],
            history: None,
            grants: &grants,
            bridge: "mentis-mcp",
            via: "http://127.0.0.1:8760",
            project: None,
            meta: Map::new(),
            open_timeout: Duration::from_secs(20),
            cleanup_timeout: Duration::from_secs(2),
            resumed_from: None,
            live: Vec::new(),
        },
    )
}

#[test]
fn a_composition_that_fails_refuses_the_start_records_why_and_can_be_retried() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("composition-refusal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let seeded: Value = serde_json::from_str(&side(&["seed", root.to_str().unwrap()])).unwrap();
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    for (case, why) in [
        ("persona", "a Persona with no name"),
        ("placement", "a link body that is not JSON"),
        ("step", "an activity whose `who` is not an object"),
        ("composer", "a Conversation with no name"),
    ] {
        let request = seeded[case].as_str().unwrap();
        // What admission reads of the request is readable: only composition fails.
        let authored =
            admission::read(&writer, &root, request).unwrap_or_else(|e| panic!("{case}: {e}"));
        if case == "persona" {
            assert_eq!(authored.persona.as_deref(), seeded["persona_entry"].as_str());
        }
        let error = match dispatch(&writer, &root, request) {
            Ok(_) => panic!("{case}: a request whose governance cannot be composed was prepared"),
            Err(error) => error,
        };
        assert!(
            error.starts_with("what governs this work could not be composed, so the run was not started: "),
            "{case}: {error}"
        );
        let acts = caused(&writer, request);
        let failed: Vec<_> = acts.iter().filter(|(act, _, _)| act == "delivery-failed").collect();
        assert_eq!(failed.len(), 1, "{case}: {acts:?}");
        let (_, because, detail) = failed[0];
        assert_eq!(because, &error, "{case}: the reason is the record's, not only a log line");
        assert_eq!(detail["stage"], "composition", "{case}");
        assert_eq!(detail["before_execution_started"], true, "{case}");
        assert_eq!(detail["reason"], json!(error), "{case}");
        assert!(
            !acts.iter().any(|(act, _, _)| act == "execution-started"),
            "{case}: nothing started: {acts:?}"
        );
        assert!(error.contains(why), "{case}: {error}");
    }

    // RETRYABLE: the failure spent that hand-off and nothing else. Repaired, the same request is
    // dispatched again as a fresh run, composed, and told its step.
    drop(writer);
    task.join();
    let step = seeded["step"].as_str().unwrap();
    side(&["repair", root.to_str().unwrap(), seeded["workflow"].as_str().unwrap()]);
    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let prepared = dispatch(&writer, &root, step).expect("the repaired request is dispatched");
    let governance = prepared.governance.as_ref().expect("always composed");
    assert_eq!(governance.done_when.as_deref(), Some("It is built."));
    assert!(prepared.prompt.full.contains("Your step in this Workflow (build): Build it."));
    assert_eq!(
        caused(&writer, step)
            .iter()
            .filter(|(act, _, _)| act == "delivery-failed")
            .count(),
        1,
        "the retry adds no failure"
    );
    drop(prepared);
    drop(writer);
    task.join();
    let _ = std::fs::remove_dir_all(root);
}
