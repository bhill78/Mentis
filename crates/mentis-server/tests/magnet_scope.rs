//! `magnet_scope::decide` against `mentis.magnet.scope.why_not`, case for case, on one Brain built
//! as the Python suite builds a Magnet world (`support/magnet_scope_side.py`): a committed
//! collection batch, the Magnet's own Conversation, a managed exchange and one with a selected
//! reference, another Conversation, three acquired collections (configured, opened by the owner
//! for one exchange, neither), a forged authorization and an exchange asked on a decision form;
//! every kind of Magnet grant (conversation and synthesis exchanges, authorized and forged ones, no
//! request, a Magnet with no definition, no id, a malformed id) × every operation a Magnet run may
//! call and some it may not, over in-scope and out-of-scope targets. Allowed where Python allows
//! and refused in Python's words where Python refuses, every one decided natively, and the notes of
//! authorized outside reads are Python's row for row.

use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_record::pyjson;
use mentis_record::write::{Writer, WriterConfig};
use mentis_server::magnet_scope::{Decision, Granted, Stamp, decide};
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// The notes of outside reads in the Brain at `root`, in record order, less their ids and times.
fn notes(root: &Path) -> Vec<Value> {
    let exe = std::env::var_os("MENTIS_PARITY_PYTHON").unwrap();
    let out = Command::new(exe)
        .arg("-c")
        .arg(
            "import json, sqlite3, sys\nc = sqlite3.connect(sys.argv[1])\n\
             print(json.dumps([list(r) for r in c.execute(\"SELECT actor, act, conversation, turn, \
             execution, runtime, because, caused_by, about, detail FROM operational WHERE act = \
             'magnet-outside-source-read' ORDER BY seq\")]))",
        )
        .arg(root.join("corpus.db"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// The Magnet world Python builds at `root`, and what Python said of it; `pristine`, where named,
/// takes the Brain as it stood before Python decided anything.
fn side(root: &Path, scratch: &Path, pristine: Option<&Path>) -> Value {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let made = Command::new(exe)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("TMP", scratch)
        .env("TEMP", scratch)
        .arg(repo_root().join("crates/mentis-server/tests/support/magnet_scope_side.py"))
        .arg(root)
        .args(pristine)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&made.stderr)
    );
    serde_json::from_slice(&made.stdout).unwrap()
}

#[test]
fn the_native_decision_is_python_s_case_for_case() {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("magnet-scope-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).unwrap();
    let python_s = scratch.join("brain");
    let root = scratch.join("rust-brain");
    let said = side(&python_s, &scratch, Some(&root));
    let cases = said["cases"].as_array().unwrap().clone();
    assert!(cases.len() > 2000, "{}", cases.len());
    let agent = said["agent"].as_str().unwrap().to_owned();

    let (writer, task) = Writer::open(&root, WriterConfig::default()).unwrap();
    let (mut allowed, mut refused) = (0, 0);
    let mut minted = 0;
    let mut wrong = Vec::new();
    for case in &cases {
        let args = pyjson::loads(&case["args"].to_string()).unwrap();
        let (scope, op) = (case["scope"].as_str().unwrap(), case["op"].as_str().unwrap());
        let expectation = case["expectation"].as_str().map(str::to_owned);
        let run = case["run"].as_str().map(str::to_owned);
        let (root_at, scope_at, op_at) = (root.clone(), scope.to_owned(), op.to_owned());
        let agent = agent.clone();
        minted += 1;
        let id = format!("opr-{minted:012}");
        let got = writer
            .run(move |tx| {
                let grant = Granted {
                    scope: &scope_at,
                    expectation: expectation.as_deref(),
                    run: run.as_deref(),
                    participant: Some(&agent),
                    execution: Some("magnet-run"),
                    runtime: Some("claude"),
                };
                let mut next = |_: &str| id.clone();
                let mut stamp = Stamp {
                    now: 1_700_000_100.0,
                    new_id: &mut next,
                };
                decide(tx, &root_at, &grant, &mut stamp, &op_at, &args)
            })
            .unwrap();
        let expected = case["python"].as_str();
        match (&got, expected) {
            (Decision::Allowed, None) => allowed += 1,
            (Decision::Refused(why), Some(said)) if why == said => refused += 1,
            _ => wrong.push(format!(
                "{} {op} {}: Rust {got:?}, Python {expected:?}",
                case["grant"], case["args"]
            )),
        }
    }
    drop(writer);
    task.join();
    println!("{allowed} allowed, {refused} refused alike");
    assert!(
        wrong.is_empty(),
        "{} of {} differ:\n{}",
        wrong.len(),
        cases.len(),
        wrong.join("\n")
    );
    assert!(allowed > 100 && refused > 500, "the matrix exercises both answers");
    let (theirs, ours) = (notes(&python_s), notes(&root));
    println!("{} outside reads noted", theirs.len());
    assert_eq!(ours, theirs, "the outside-read notes");
    // Each opened object, each of its three reads by ref, and each source read of the opened
    // collection: once per execution and target, and only under the authorized exchange.
    assert!(theirs.len() >= 8, "{theirs:?}");
    let _ = std::fs::remove_dir_all(&scratch);
}

// -- the door: a real front and a real Python over the same Magnet world -------------------------

mod door {
    use std::io::{BufRead, BufReader};
    use std::net::SocketAddr;
    use std::path::Path;
    use std::process::{Child, Stdio};
    use std::time::Duration;

    use mentis_server::front::grants::{Grant, Identity};
    use mentis_server::front::{self, Config};
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    use super::repo_root;

    const SECRET: &str = "magnet-scope-door-secret";

    struct Python {
        process: Child,
        address: SocketAddr,
    }

    impl Python {
        fn start(root: &Path) -> Python {
            let exe = std::env::var_os("MENTIS_PARITY_PYTHON").unwrap();
            let mut process = std::process::Command::new(exe)
                .current_dir(repo_root())
                .env("PYTHONPATH", repo_root())
                .env("PYTHONDONTWRITEBYTECODE", "1")
                .env("PYTHONIOENCODING", "utf-8")
                .arg(repo_root().join("crates/mentis-server/tests/support/handover_upstream.py"))
                .arg(root)
                .arg(SECRET)
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut said = String::new();
            BufReader::new(process.stdout.take().unwrap())
                .read_line(&mut said)
                .unwrap();
            let port: u16 = said.trim().parse().expect("the port Python serves");
            Python {
                process,
                address: ([127, 0, 0, 1], port).into(),
            }
        }
    }

    impl Drop for Python {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }

    /// One worker call: its status and body. `extra` header lines go as given.
    async fn ask(
        at: SocketAddr,
        brain: &Path,
        token: &str,
        extra: &str,
        op: &str,
        args: &Value,
    ) -> (u16, String) {
        let body = json!({"corpus": brain.to_str().unwrap(), "op": op, "args": args}).to_string();
        let request = format!(
            "POST /api/worker HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\n\
             X-Mentis-Worker: {token}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n\
             {body}",
            at.port(),
            body.len()
        );
        let mut stream = TcpStream::connect(at).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        let _ =
            tokio::time::timeout(Duration::from_secs(60), stream.read_to_end(&mut answer)).await;
        let answer = String::from_utf8_lossy(&answer).into_owned();
        let status = answer
            .split(' ')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| panic!("{op}: no answer: {answer}"));
        let body = answer.split_once("\r\n\r\n").map_or("", |(_, b)| b);
        (status, unstamped(body))
    }

    /// The answer less the moment it was read at (`as_read_at`), which two asks never share, and
    /// less a Conversation `orient`'s `cache` (whether Python's cache held it; the front keeps none
    /// and says `hit: false`, for every grant alike).
    fn unstamped(body: &str) -> String {
        const STAMP: &str = "\"as_read_at\": \"";
        const CACHE: &str = "\"cache\": {\"hit\": ";
        let body = match body.find(STAMP) {
            Some(at) => {
                let from = at + STAMP.len();
                let to = body[from..].find('"').map_or(body.len(), |end| from + end);
                format!("{}<at>{}", &body[..from], &body[to..])
            }
            None => body.to_owned(),
        };
        match body.find(CACHE) {
            Some(at) => {
                let from = at + CACHE.len();
                let to = body[from..].find(',').map_or(body.len(), |end| from + end);
                format!("{}<hit>{}", &body[..from], &body[to..])
            }
            None => body,
        }
    }

    /// A natively dispatched Magnet run's confined reads are answered by the front as Python
    /// answers them (Python asked directly, the grant handed to it), and with Python gone too.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_magnet_run_s_confined_reads_are_the_front_s_and_python_s_alike() {
        let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("magnet-scope-door-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).unwrap();
        let root = scratch.join("brain");
        let said = super::side(&root, &scratch, None);
        let dist = scratch.join("dist");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(dist.join("index.html"), "<index>").unwrap();
        let credential = scratch.join("brain.owner-auth.json");
        std::fs::write(&credential, r#"{"format":1,"mode":"trusted-local"}"#).unwrap();
        let upstream = Python::start(&root);
        let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
        // The only test in this process that reads the environment.
        unsafe { std::env::set_var("MENTIS_RUST_WRITES", "leases,artifacts") };
        let running = front::start_with(
            Config {
                brain: root.clone(),
                workspace: root.clone(),
                host: "127.0.0.1".into(),
                port: 0,
                upstream: upstream.address,
                dist,
                route_table: None,
                secret: SECRET.into(),
                drain_limit: Duration::from_secs(2),
                mars: vec!["no-mars-here".into()],
                lanes: None,
                public_origin: None,
            },
            reader.clone(),
        )
        .await
        .unwrap();
        let at = running.address;
        let table = running.native_grants();
        let serving = tokio::spawn(running.serve());

        let mut prepared = Vec::new();
        // Each with a request, as a dispatched Magnet run's grant always is (Python is handed no
        // other kind: `web._handed_grant`).
        for name in ["conversation", "synthesis", "unknown-magnet", "authorized"] {
            let g = &said["grants"][name];
            let grant = table
                .prepare(Grant {
                    corpus: said["brain"].as_str().unwrap().to_owned(),
                    scope: g["scope"].as_str().unwrap().to_owned(),
                    operations: Some(vec!["respond".into()]),
                    identity: Some(Identity {
                        instance: Some(format!("exe-{name}")),
                        participant: Some(said["agent"].as_str().unwrap().to_owned()),
                        runtime: Some("native-stand-in".into()),
                        expectation: g["expectation"].as_str().map(str::to_owned),
                        conversation: None,
                        run: g["run"].as_str().map(str::to_owned),
                        persona: None,
                        host: None,
                    }),
                    delivered: Some(Vec::new()),
                })
                .unwrap();
            grant.activate().unwrap();
            prepared.push((name, grant));
        }
        let refs = said["refs"].as_object().unwrap().clone();
        let mut calls: Vec<(String, Value)> = vec![
            ("kinds".into(), json!({})),
            ("capabilities".into(), json!({})),
            ("history".into(), json!({})),
            ("history".into(), json!({"participant": said["agent"]})),
            ("find".into(), json!({"text": "anything"})),
            // Outside every Magnet's narrowed set: refused as Python's door refuses, fields and
            // all, and never judged by the work's authority in force (`turns::admits_in_job`).
            ("open_topic".into(), json!({"title": "a Topic", "op_key": "t"})),
            ("delegate".into(), json!({"to": "someone", "text": "work"})),
            ("brief".into(), json!({})),
            ("work_overview".into(), json!({})),
            ("".into(), json!({})),
            ("orient".into(), json!({})),
            ("orient".into(), json!({"conversation": refs["own conversation"]})),
            (
                "orient".into(),
                json!({"conversation": format!(" {} ", refs["own conversation"].as_str().unwrap())}),
            ),
            ("orient".into(), json!({"conversation": refs["other conversation"]})),
            ("orient".into(), json!({"conversation": "ent-000000000000"})),
            ("check_rendering".into(), json!({"text": "plain words"})),
            ("check_rendering".into(), json!({"parts": []})),
            ("check_rendering".into(), json!({"text": "**Choose one:**
- [ ] this
- [ ] that"})),
            ("resources".into(), json!({})),
            ("read_artifact".into(), json!({})),
            ("resources".into(), json!({"kind": "port"})),
        ];
        for collection in ["col-configured", "col-opened", "col-unrelated"] {
            calls.push(("sources".into(), json!({"collection": collection})));
            calls.push((
                "source_history".into(),
                json!({"collection": collection, "path": "notes/a.md"}),
            ));
            calls.push((
                "source_links".into(),
                json!({"collection": collection, "path": "notes/a.md"}),
            ));
            calls.push((
                "read_source".into(),
                json!({"collection": collection, "path": "notes/a.md"}),
            ));
        }
        calls.push(("sources".into(), json!({})));
        for name in ["configured text", "opened text", "unrelated text"] {
            calls.push(("read_source".into(), json!({"ref": refs[name]})));
        }
        for r in refs.values() {
            calls.push(("resolve".into(), json!({"ref": r})));
            calls.push(("history".into(), json!({"turn": r})));
            calls.push(("history".into(), json!({"conversation": r})));
            calls.push(("read_artifact".into(), json!({"ref": r})));
        }
        // Python's answer to each, asked of Python itself with the grant handed over.
        let mut python_said = Vec::new();
        for (name, grant) in &prepared {
            let handed = table.handover(grant.token()).unwrap();
            let extra =
                format!("X-Mentis-Boot-Secret: {SECRET}\r\nX-Mentis-Native-Grant: {handed}\r\n");
            for (op, args) in &calls {
                let python = ask(upstream.address, &root, grant.token(), &extra, op, args).await;
                let front = ask(at, &root, grant.token(), "", op, args).await;
                assert_eq!(front, python, "{name} {op} {args}");
                python_said.push(((*name, op.clone(), args.clone()), python));
            }
        }
        // The Magnet's own collection batch is read (its bytes, `magnet-own-material`), not only
        // refused alike, under each confirmed grant.
        for name in ["conversation", "synthesis"] {
            let batch = python_said.iter().find(|((n, op, args), _)| {
                *n == name && op == "read_artifact" && args["ref"] == refs["batch"]
            });
            let (_, (status, body)) = batch.expect("the batch was read");
            assert_eq!(*status, 200, "{name}: {body}");
            assert!(body.contains("\"bytes_b64\"") && body.contains("magnet-extract"), "{name}: {body}");
        }
        let refused = python_said.iter().filter(|(_, (s, _))| *s == 403).count();
        let answered = python_said.iter().filter(|(_, (s, _))| *s == 200).count();
        assert!(
            refused > 40 && answered > 20,
            "{refused} refused, {answered} answered"
        );

        // A Magnet run's leases are the front's, held by the grant's Participant and execution, and
        // Python (the grant handed over) lists them as the front does. An unconfirmed Magnet's claim
        // is refused by both alike, before anything is written.
        for (name, grant) in &prepared {
            let handed = table.handover(grant.token()).unwrap();
            let extra =
                format!("X-Mentis-Boot-Secret: {SECRET}
X-Mentis-Native-Grant: {handed}
");
            let claim = json!({"kind": "port", "name": 7001, "op_key": format!("claim-{name}")});
            let listed = json!({});
            if *name == "unknown-magnet" {
                let python =
                    ask(upstream.address, &root, grant.token(), &extra, "claim_resource", &claim)
                        .await;
                let front = ask(at, &root, grant.token(), "", "claim_resource", &claim).await;
                assert_eq!(python.0, 403, "{python:?}");
                assert_eq!(front, python);
                continue;
            }
            // A release of nothing held, each side under its own key: the same answer.
            let none = |side: &str| {
                json!({"kind": "port", "name": 7999, "op_key": format!("none-{side}-{name}")})
            };
            let python = ask(
                upstream.address,
                &root,
                grant.token(),
                &extra,
                "release_resource",
                &none("python"),
            )
            .await;
            let front = ask(at, &root, grant.token(), "", "release_resource", &none("front")).await;
            assert_eq!(front, python, "{name}: a release of nothing held");
            let claimed = ask(at, &root, grant.token(), "", "claim_resource", &claim).await;
            assert_eq!(claimed.0, 200, "{name}: {claimed:?}");
            let lease: Value = serde_json::from_str(&claimed.1).unwrap();
            let lease = lease["lease"].as_str().unwrap().to_owned();

            // Sent again under its key: the first answer, nothing claimed twice.
            let again = ask(at, &root, grant.token(), "", "claim_resource", &claim).await;
            let replayed: Value = serde_json::from_str(&again.1).unwrap();
            assert_eq!(again.0, 200, "{name}: {again:?}");
            assert_eq!(replayed["replayed"], json!(true), "{name}: {again:?}");
            assert_eq!(replayed["lease"].as_str(), Some(lease.as_str()), "{name}: {again:?}");
            let front = ask(at, &root, grant.token(), "", "resources", &listed).await;
            let python =
                ask(upstream.address, &root, grant.token(), &extra, "resources", &listed).await;
            assert_eq!(front, python, "{name}: resources after the front's claim");
            assert!(front.1.contains(&lease), "{name}: {front:?}");
            let release = json!({"kind": "port", "name": 7001, "op_key": format!("release-{name}")});
            let released = ask(at, &root, grant.token(), "", "release_resource", &release).await;
            assert_eq!(released.0, 200, "{name}: {released:?}");
            let front = ask(at, &root, grant.token(), "", "resources", &listed).await;
            let python =
                ask(upstream.address, &root, grant.token(), &extra, "resources", &listed).await;
            assert_eq!(front, python, "{name}: resources after the front's release");
        }

        // With Python gone, every confinement refusal is still the front's, the same words, and
        // every read the front answers is the same answer. A read the ordinary native path hands
        // to Python whatever the grant (`worker_reads`' `NotOwned`) is unavailable, never other.
        drop(upstream);
        let (mut native, mut unavailable) = (0, 0);
        // Operations this front takes from no grant in this configuration (no Turn family is on,
        // and `delegate`/`work_overview` are not its): Python's for everybody, so not compared.
        let taken_by_nobody = ["open_topic", "delegate", "work_overview", ""];
        for ((name, op, args), python) in &python_said {
            if taken_by_nobody.contains(&op.as_str()) {
                continue;
            }
            let grant = &prepared.iter().find(|(n, _)| n == name).unwrap().1;
            let front = ask(at, &root, grant.token(), "", op, args).await;
            if front == *python {
                native += 1;
            } else {
                assert!(
                    python.0 == 200 && front.0 == 503 && front.1.contains("Python is not answering"),
                    "{name} {op} {args}, Python gone: front {front:?}, Python {python:?}"
                );
                println!("unavailable with Python gone: {name} {op} {args}");
                unavailable += 1;
            }
        }
        println!("Python gone: {native} answered alike, {unavailable} reads unavailable");
        assert!(native >= refused + 10, "{native} native, {refused} refusals");
        // What the front doesn't confine itself is still Python's: unanswerable without it.
        let conversation = &prepared[0].1;
        let (status, body) = ask(
            at,
            &root,
            conversation.token(),
            "",
            "respond",
            &json!({"text": "words", "op_key": "k"}),
        )
        .await;
        assert_ne!(status, 200, "{body}");

        serving.abort();
        drop(reader);
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
