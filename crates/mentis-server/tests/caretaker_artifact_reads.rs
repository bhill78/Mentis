//! P2 evidence contract at the authenticated native worker door. Python prepares disposable
//! fixtures only; no Python server, connector, MARS, or live Brain answers these reads.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Once};
use std::time::Duration;

use mentis_record::{Flow, ReadClass, RecordReader};
use mentis_server::front::grants::{Grant, Identity};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

static ENV: Once = Once::new();

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Fixture {
    root: PathBuf,
    ids: Value,
    reader: Arc<dyn RecordReader>,
    address: std::net::SocketAddr,
    caretaker: String,
    ordinary: String,
    _grants: Vec<front::native_grants::Prepared>,
    serving: tokio::task::JoinHandle<()>,
}

impl Fixture {
    async fn new(label: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "caretaker-artifacts-{label}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.join("brain");
        let done = Command::new(std::env::var_os("MENTIS_PARITY_PYTHON").expect("checkout Python"))
            .current_dir(repo())
            .env("PYTHONPATH", repo())
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .arg(repo().join("crates/mentis-server/tests/support/artifacts_side.py"))
            .arg("caretaker-seed")
            .arg(&root)
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
        let ids: Value = serde_json::from_slice(&done.stdout).unwrap();
        let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
        let dist = dir.join("dist");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(
            dir.join("brain.owner-auth.json"),
            r#"{"format":1,"mode":"trusted-local"}"#,
        )
        .unwrap();
        ENV.call_once(|| unsafe {
            std::env::set_var("MENTIS_RUST_WRITES", "artifacts,conversation_writes,detached,delegation")
        });
        // Retain this unaccepted socket: any attempted fallback/refresh will time out the test.
        let upstream = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let running = front::start_with(
            Config {
                brain: root.clone(),
                workspace: root.clone(),
                host: "127.0.0.1".into(),
                port: 0,
                upstream: upstream.local_addr().unwrap(),
                dist,
                route_table: Some(repo().join("crates/mentis-server/route-table.no-python.json")),
                secret: "p2-fixture-secret".into(),
                drain_limit: Duration::from_secs(1),
                mars: vec!["no-mars-here".into()],
                lanes: None,
                public_origin: None,
            },
            reader.clone(),
        )
        .await
        .unwrap();
        let native = running.native_grants();
        let mut tokens = Vec::new();
        let mut held_grants = Vec::new();
        for label in ["caretaker", "ordinary"] {
            let g = &ids["grants"][label];
            let text = |key: &str| g[key].as_str().map(str::to_owned);
            let prepared = native
                .prepare(Grant {
                    corpus: root.to_string_lossy().into_owned(),
                    scope: "worker".into(),
                    operations: Some(vec![]),
                    delivered: Some(vec![]),
                    identity: Some(Identity {
                        participant: text("participant"),
                        instance: text("instance"),
                        runtime: text("runtime"),
                        expectation: text("expectation"),
                        conversation: text("conversation"),
                        run: text("run"),
                        persona: None,
                        host: None,
                    }),
                })
                .unwrap();
            prepared.activate().unwrap();
            tokens.push(prepared.token().to_owned());
            held_grants.push(prepared);
        }
        let address = running.address;
        let serving = tokio::spawn(running.serve());
        // No Python listener exists after construction. Read success must be native.
        drop(upstream);
        Self {
            root,
            ids,
            reader,
            address,
            caretaker: tokens[0].clone(),
            ordinary: tokens[1].clone(),
            _grants: held_grants,
            serving,
        }
    }

    fn evidence(&self, name: &str) -> &str {
        self.ids["evidence"][name]["admission"].as_str().unwrap()
    }

    async fn call(&self, token: &str, op: &str, args: Value) -> (u16, Value) {
        self.call_in(token, op, args, &self.root).await
    }

    async fn call_in(&self, token: &str, op: &str, args: Value, corpus: &Path) -> (u16, Value) {
        let body = json!({"corpus": corpus.to_string_lossy(), "op": op, "args": args}).to_string();
        let head = format!(
            "POST /api/worker HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nX-Mentis-Worker: {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.address,
            body.len()
        );
        let mut stream = TcpStream::connect(self.address).await.unwrap();
        stream.write_all(head.as_bytes()).await.unwrap();
        let mut bytes = Vec::new();
        tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut bytes))
            .await
            .expect("native read without fallback")
            .unwrap();
        let end = bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let status = String::from_utf8_lossy(&bytes[..end])
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        let answer = serde_json::from_slice(&bytes[end..]).unwrap_or_else(|_| {
            panic!(
                "non-JSON status {status}: {}",
                String::from_utf8_lossy(&bytes[end..])
            )
        });
        (status, answer)
    }

    fn rows(&self, sql: &'static str) -> Vec<Value> {
        let mut out = Vec::new();
        let mut scope = self.reader.read_scope(ReadClass::Agent).unwrap();
        scope
            .query(sql, &[], &mut |row| {
                out.push(serde_json::from_str(row.value(0)?.text().unwrap()).unwrap());
                Ok(Flow::Continue)
            })
            .unwrap();
        out
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreign_restricted_and_deleted_evidence_keeps_original_identity_and_audited_reach() {
    let f = Fixture::new("provenance").await;
    let producers = f.rows("SELECT json_object('id',id,'hash',hash) FROM operational WHERE act IN ('artifact-returned','artifact-submitted') ORDER BY seq");
    let admissions = f.rows(
        "SELECT json_object('id',id,'hash',hash) FROM entry WHERE family='admission' ORDER BY seq",
    );
    let mut supplied = 0;
    for name in [
        "foreign",
        "restricted",
        "attachment",
        "deleted-turn",
        "deleted-conversation",
        "large-image",
    ] {
        let r = f.evidence(name);
        let (status, got) = f
            .call(&f.caretaker, "read_artifact", json!({"ref": r}))
            .await;
        assert_eq!(status, 200, "{name}: {got}");
        supplied += 1;
        let expected = &f.ids["evidence"][name];
        assert_eq!(got["ref"], r);
        assert_eq!(got["digest"], expected["digest"]);
        assert_eq!(got["size"], expected["size"]);
        let data = mentis_mcp::files::b64decode(got["bytes_b64"].as_str().unwrap()).unwrap();
        let digest: String = Sha256::digest(&data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(got["digest"], digest);
        if name == "large-image" {
            assert_eq!(got["view"], "file");
            assert_eq!(got["served_as"], "image/png");
            assert!(
                got["note"]
                    .as_str()
                    .unwrap()
                    .contains("complete original bytes")
            );
        }
        if name.starts_with("deleted-") {
            assert!(got["note"].as_str().unwrap().contains("DELETED MATERIAL"));
            assert_eq!(
                got["deleted"]["ref"],
                f.ids[if name == "deleted-turn" {
                    "deleted_turn"
                } else {
                    "deleted_conversation"
                }]
            );
        } else {
            assert!(got.get("deleted").is_none());
        }
        let (status, ordinary) = f
            .call(&f.ordinary, "read_artifact", json!({"ref": r}))
            .await;
        assert_eq!(status, 403, "ordinary {name}: {ordinary}");
    }
    // OWNER-MARKED CONFIDENTIALITY HOLDS (N2): a return of work the owner restricted is refused
    // to the Caretaker as to anybody outside that line, and says why; nothing is supplied.
    for token in [&f.caretaker, &f.ordinary] {
        let (status, got) = f
            .call(token, "read_artifact", json!({"ref": f.evidence("confidential")}))
            .await;
        assert_eq!(status, 403, "confidential: {got}");
        assert!(got.get("bytes_b64").is_none());
    }
    let (_, got) = f
        .call(&f.caretaker, "read_artifact", json!({"ref": f.evidence("confidential")}))
        .await;
    let said = got.to_string();
    assert!(said.contains("the owner restricted") && said.contains(f.ids["confidential"].as_str().unwrap()), "{said}");
    let audit = f.rows("SELECT detail FROM operational WHERE act='artifact-supplied' ORDER BY seq");
    assert_eq!(audit.len(), supplied);
    for (entry, name) in audit.iter().zip([
        "foreign",
        "restricted",
        "attachment",
        "deleted-turn",
        "deleted-conversation",
        "large-image",
    ]) {
        let why = &entry["reachable"];
        assert_eq!(why["because"], "caretaker-held-evidence");
        assert_eq!(why["designation"], f.ids["designation"]);
        assert_eq!(why["owner"], f.ids["owner"]);
        assert_eq!(why["participant"], f.ids["caretaker"]);
        assert_eq!(why["producer"]["act"], f.ids["evidence"][name]["act"]);
        assert_eq!(entry["digest"], f.ids["evidence"][name]["digest"]);
        // Where the stewardship walk found the owner's word: the request the run carries.
        assert_eq!(why["stewardship"], f.ids["grants"]["caretaker"]["expectation"]);
        if name == "restricted" {
            assert_eq!(why["restriction"], f.ids["private"]);
            assert_eq!(why["conversation"], f.ids["a"]);
            assert_eq!(why["turn"], f.ids["source_turn"]);
        }
    }
    assert_eq!(producers, f.rows("SELECT json_object('id',id,'hash',hash) FROM operational WHERE act IN ('artifact-returned','artifact-submitted') ORDER BY seq"));
    assert_eq!(admissions, f.rows("SELECT json_object('id',id,'hash',hash) FROM entry WHERE family='admission' ORDER BY seq"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unavailable_evidence_and_external_corpus_and_operational_boundaries_stay_closed() {
    let f = Fixture::new("boundaries").await;
    for (name, state) in [
        ("missing", "held-but-missing"),
        ("corrupt", "held-but-corrupt"),
        ("purged", "purged"),
        ("erased", "not-held"),
    ] {
        let (status, got) = f
            .call(
                &f.caretaker,
                "read_artifact",
                json!({"ref": f.evidence(name)}),
            )
            .await;
        assert_eq!(status, 403, "{name}: {got}");
        assert!(got.to_string().contains(state), "{name}: {got}");
        assert!(got.get("bytes_b64").is_none());
    }
    assert!(
        f.rows("SELECT detail FROM operational WHERE act='artifact-supplied'")
            .is_empty()
    );
    for name in ["acq words_md", "acq paper_pdf"] {
        let (status, got) = f
            .call(
                &f.caretaker,
                "read_artifact",
                json!({"ref": f.ids["acquired"][name]}),
            )
            .await;
        assert_eq!(status, 403, "{got}");
        assert!(got.to_string().contains("read_source"), "{got}");
    }
    let (status, got) = f
        .call(
            &f.caretaker,
            "read_artifact",
            json!({"ref": f.ids["acquired"]["acq map_png"]}),
        )
        .await;
    assert_eq!(status, 200, "{got}");
    assert_eq!(got["collection"], "col-maps");
    assert_eq!(got["key"], "map.png");
    let (status, got) = f
        .call(
            &f.caretaker,
            "read_artifact",
            json!({"ref": f.ids["acquired"]["acq huge_png"]}),
        )
        .await;
    assert_eq!(status, 200, "{got}");
    assert_eq!(got["view"], "file");
    let (_, ordinary) = f
        .call(
            &f.ordinary,
            "read_artifact",
            json!({"ref": f.ids["acquired"]["acq huge_png"]}),
        )
        .await;
    assert!(ordinary.to_string().contains("at most"), "{ordinary}");
    for op in ["open_conversation", "initiate_release"] {
        for token in [&f.caretaker, &f.ordinary] {
            let (status, got) = f
                .call(
                    token,
                    op,
                    json!({"name":"unrelated", "conversation":f.ids["a"]}),
                )
                .await;
            assert_eq!(status, 403, "{op}: {got}");
        }
    }
    // Mechanical node execution is an ordinary use of carried Work; changing where the Work
    // runs does not add another authority grant. Both runs therefore reach the write contract,
    // while this deliberately incomplete request still cannot create a job.
    for token in [&f.caretaker, &f.ordinary] {
        let (status, got) = f
            .call(
                token,
                "submit_job",
                json!({"name":"unrelated", "conversation":f.ids["a"]}),
            )
            .await;
        assert_eq!(status, 422, "submit_job: {got}");
        assert_eq!(got["kind"], "UnsupportedShape", "submit_job: {got}");
        assert_eq!(got["reason"], "a write with no op_key", "submit_job: {got}");
    }
    let foreign = f.root.join("another-brain");
    let got = f
        .call_in(
            &f.caretaker,
            "read_artifact",
            json!({"ref": f.evidence("foreign")}),
            &foreign,
        )
        .await;
    let ordinary = f.call_in(&f.ordinary, "read_artifact",
        json!({"ref": f.evidence("foreign")}), &foreign).await;
    assert_eq!(got, ordinary, "awareness cannot cross the corpus door");
    assert!(matches!(got.0, 403 | 422), "{got:?}");
    assert!(got.1.get("bytes_b64").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn curated_foreign_references_keep_provenance_without_widening_workspace_selection() {
    let f = Fixture::new("workspace").await;
    let (status, got) = f
        .call(
            &f.caretaker,
            "workspace_objects",
            json!({"workspace": f.ids["workspace"]}),
        )
        .await;
    assert_eq!(status, 200, "{got}");
    assert_eq!(got["withheld"], 1);
    assert_eq!(got["provenance_withheld"], 0);
    assert_eq!(got["objects"][0]["ref"], f.evidence("restricted"));
    assert_eq!(
        got["objects"][0]["provenance"]["source"]["ref"],
        f.ids["source_turn"]
    );
    assert_eq!(got["objects"][0]["provenance"]["by"], f.ids["ordinary"]);
    assert_eq!(got["objects"][4]["ref"], f.ids["deleted_turn"]);
    // N4: a reference to a deleted Turn the Caretaker is told says that it was deleted.
    assert_eq!(got["objects"][4]["deleted"], true, "{got}");
    assert!(got["objects"][4]["note"].as_str().unwrap().contains("DELETED MATERIAL"));
    assert!(got["objects"][0].get("deleted").is_none(), "{got}");
    // C2 review N2: an artifact reference whose material came in on a deleted Turn is marked.
    assert_eq!(got["objects"][7]["ref"], f.evidence("deleted-turn"));
    assert_eq!(got["objects"][7]["deleted"], true, "{got}");
    assert!(got["objects"][0]["provenance"]["source"].get("deleted").is_none(), "{got}");
    assert!(got["objects"][6].get("ref").is_none());
    let (status, ordinary) = f
        .call(
            &f.ordinary,
            "workspace_objects",
            json!({"workspace": f.ids["workspace"]}),
        )
        .await;
    assert_eq!(status, 200, "{ordinary}");
    assert!(ordinary["withheld"].as_u64().unwrap() >= 5, "{ordinary}");
    for token in [&f.caretaker, &f.ordinary] {
        let (status, got) = f
            .call(
                token,
                "workspace_objects",
                json!({"workspace": "wsp-0000000000000000"}),
            )
            .await;
        assert_eq!(status, 403, "{got}");
    }
    assert!(
        f.rows("SELECT detail FROM operational WHERE act='artifact-supplied'")
            .is_empty(),
        "curation supplies no bytes"
    );
}
