//! Selected original evidence crosses Conversations through ordinary delegation, never through
//! inherited Caretaker identity. Python builds fixtures only; every tested operation meets the
//! real worker door, including calls through the native MCP bridge. Fixture changes after boot
//! use the front's one writer through its private write door, not a second database writer.

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use mentis_record::pyjson;
use mentis_record::write::ActRecord;
use mentis_record::{Flow, Param, ReadClass, RecordReader};
use mentis_server::front::native_grants::{self, NativeGrants, Prepared, Scope};
use mentis_server::front::{self, Config};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SECRET: &str = "caretaker-handoff-fixture-secret";
const FIXTURE: &str = r#"
import base64, hashlib, json, sys
from mentis.api import create_corpus, open_corpus
from mentis import artifacts, worker
from mentis.conversation import text
root, mode = sys.argv[1:3]
if mode == 'seed':
    create_corpus(root).close()
corpus = open_corpus(root)
cv = worker.Surface(root, corpus=corpus).cv
if mode == 'seed':
    owner = cv.create_participant('@brian', about='the owner')
    caretaker = cv.create_participant('@Caretaker')
    builder = cv.create_participant('@Builder')
    other = cv.create_participant('@Other')
    persona = cv.define_persona('Caretaker', 'Steward the Brain.', attributed_to=owner)
    cv.designate_intake_carrier(caretaker, persona, attributed_to=owner)
    a = cv.open_conversation('Source A', attributed_to=owner)
    b = cv.open_conversation('Investigation B', attributed_to=owner)
    for cid in (a, b):
        for who in (owner, caretaker, builder, other):
            cv.join(who, cid, attributed_to=owner)
    def request(cid, who, words, **kw):
        turn = cv.say(cid, owner, [text(words)])
        return cv.expect(turn, of=who, kind='result', by=owner, **kw), turn
    source, source_turn = request(a, other, 'Produce original evidence')
    private, private_turn = request(a, other, 'Produce internally restricted evidence')
    artifacts.restrict(cv, private, by=owner, because='internal Work boundary')
    def returned(exp, data, key):
        grant = dict(participant=other, instance='source-'+key, runtime='fixture',
                     scope='worker', expectation=exp, conversation=a, delivered=[])
        return worker._operate(worker.Surface(root, corpus=corpus), 'return_artifact',
            dict(bytes_b64=base64.b64encode(data).decode(), claimed_name=key+'.md',
                 media_type='text/markdown', op_key=key), grant)['ref']
    original = returned(source, b'Original evidence from A.\n', 'original')
    restricted = returned(private, b'Internal restricted evidence from A.\n', 'restricted')
    unselected = returned(private, b'Unselected evidence from A.\n', 'unselected')
    # Evidence whose only carrying Turn is soft-deleted: the Caretaker reads it, marked.
    gone, gone_turn = request(a, other, 'Produce evidence that is later deleted')
    deleted = returned(gone, b'Deleted evidence from A.\n', 'deleted')
    from mentis.conversation import versions
    versions.delete(cv, gone_turn, by=owner, because='soft deletion')
    # Source Work is cancelled: reading its retained evidence must not resume it.
    cv.record_act(actor=owner, act='work-parked', conversation=a, turn=private_turn,
                  caused_by=private, about=[private], detail={'state':'cancelled'})
    parent, parent_turn = request(b, caretaker, 'Investigate A with selected relevant evidence',
                                  detail={'reach':'work'})
    answer, _ = request(b, caretaker, 'Answer with the evidence from A', detail={'reach':'work'})
    cv.grant_authority(answer, ['respond'], by=owner, source='granted',
                       because='fixture: this request answers in B')
    unrelated, unrelated_turn = request(b, builder, 'A later unrelated request',
                                        detail={'reach':'work'})
    discovered_turn = cv.say(b, other, [text('Unrelated discovered work')])
    discovered = cv.expect(discovered_turn, of=None, kind='result', by=other,
                           caused_by=unrelated)
    cv.record_act(actor=other, act='work-discovered', conversation=b, turn=discovered_turn,
                  caused_by=unrelated, about=[discovered])
    out = dict(owner=owner, caretaker=caretaker, builder=builder, other=other, persona=persona,
               a=a, b=b, source=source, private=private, source_turn=source_turn,
               private_turn=private_turn, original=original, restricted=restricted,
               unselected=unselected, deleted=deleted, gone_turn=gone_turn, answer=answer,
               parent=parent, unrelated=unrelated, discovered=discovered)
elif mode == 'start':
    exp, who, exe = sys.argv[3:6]
    ops = sys.argv[6:]
    asked = cv._act(exp)
    detail = {'authority': {'scope':'organising' if ops else 'worker', 'organising':ops}}
    run = cv.record_act(actor=who, act='execution-started', conversation=asked['conversation'],
                        turn=asked['turn'], caused_by=exp, execution=exe, runtime='fixture',
                        detail=detail)
    out = cv._act(run)
elif mode == 'continue':
    old, owner, who, cid = sys.argv[3:7]
    turn = cv.say(cid, owner, [text('Continue the same evidence investigation')])
    exp = cv.expect(turn, of=who, kind='result', by=owner, caused_by=old)
    out = {'expectation':exp}
else:
    raise AssertionError(mode)
corpus.close()
print(json.dumps(out))
"#;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The pinned Fluid build with its `render-check.js`, as the other native Turn-write tests use
/// (`delegate_front.rs`, `native_respond_end.rs`). The native Turn writes read the render bundle
/// before their job and forward without it (`front::door::turn_answer`), so a working tree's own
/// `apps/fluid-web/dist`, an untracked build output, must not decide whether the door answers.
fn dist() -> PathBuf {
    PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"))
        .join("py-b8e324c")
        .join("apps")
        .join("fluid-web")
        .join("dist")
}

fn fixture(root: &Path, mode: &str, args: &[&str], address: Option<SocketAddr>) -> Value {
    let mut command = Command::new(std::env::var_os("MENTIS_PARITY_PYTHON").unwrap());
    command
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg("-c")
        .arg(FIXTURE)
        .arg(root)
        .arg(mode)
        .args(args);
    if let Some(address) = address {
        command
            .env("MENTIS_WRITE_DOOR", "rust")
            .env("MENTIS_WRITE_DOOR_AT", address.to_string())
            .env("MENTIS_BOOT_SECRET", SECRET);
    } else {
        command
            .env_remove("MENTIS_WRITE_DOOR")
            .env_remove("MENTIS_WRITE_DOOR_AT");
    }
    let done = command.output().unwrap();
    assert!(
        done.status.success(),
        "fixture {mode}: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    serde_json::from_slice(&done.stdout).unwrap()
}

/// Stand in for the dispatcher only at start/grant minting, using its committed start and its
/// normal native grant constructor. This test does not change dispatch or execution behavior.
fn start(
    root: &Path,
    address: SocketAddr,
    grants: &NativeGrants,
    exp: &str,
    who: &str,
    exe: &str,
) -> Prepared {
    start_with(root, address, grants, exp, who, exe, &[])
}

/// `start`, for a run whose recorded authority also organises `ops` (scope `organising`).
fn start_with(
    root: &Path,
    address: SocketAddr,
    grants: &NativeGrants,
    exp: &str,
    who: &str,
    exe: &str,
    ops: &[&str],
) -> Prepared {
    let mut args = vec![exp, who, exe];
    args.extend_from_slice(ops);
    let said = fixture(root, "start", &args, Some(address));
    let text = |key: &str| said[key].as_str().map(str::to_owned);
    let start = ActRecord {
        id: text("id").unwrap(),
        at: said["at"].as_f64().unwrap(),
        actor: text("actor").unwrap(),
        act: "execution-started".into(),
        conversation: text("conversation"),
        turn: text("turn"),
        execution: text("execution"),
        runtime: text("runtime"),
        caused_by: text("caused_by"),
        detail: Some(pyjson::loads(&said["detail"].to_string()).unwrap()),
        ..ActRecord::default()
    };
    let grant = native_grants::from_start(&root.to_string_lossy(), &start, Scope::Recorded, vec![])
        .unwrap();
    let prepared = grants.prepare(grant).unwrap();
    prepared.activate().unwrap();
    prepared
}

async fn call(address: SocketAddr, token: &str, op: &str, args: Value) -> (u16, Value) {
    let body = json!({"op":op, "args":args}).to_string();
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(format!("POST /api/worker HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Worker: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    let mut response = vec![];
    tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    let response = String::from_utf8(response).unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    (
        head.split_whitespace().nth(1).unwrap().parse().unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}

fn rows(reader: &dyn RecordReader, sql: &'static str, argument: &str) -> Vec<Value> {
    let mut scope = reader.read_scope(ReadClass::Foreground).unwrap();
    let mut out = vec![];
    scope
        .query(sql, &[Param::Text(argument)], &mut |row| {
            out.push(serde_json::from_str(row.value(0)?.text().unwrap()).unwrap());
            Ok(Flow::Continue)
        })
        .unwrap();
    out
}

fn mcp(root: &Path, address: SocketAddr, grant: &Prepared, ops: Vec<(&str, Value)>) -> Vec<Value> {
    let scratch = root.join(format!("mcp-{}", grant.key()));
    std::fs::create_dir_all(&scratch).unwrap();
    let server = grant
        .mcp_server(
            env!("CARGO_BIN_EXE_mentis-mcp"),
            &root.to_string_lossy(),
            &format!("http://{address}"),
            None,
        )
        .unwrap();
    let mut child = Command::new(server["command"].as_str().unwrap())
        .args(
            server["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap()),
        )
        .arg("--scratch")
        .arg(&scratch)
        .current_dir(&scratch)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut input = child.stdin.take().unwrap();
        for (i, (op, args)) in ops.into_iter().enumerate() {
            writeln!(
                input,
                "{}",
                json!({"jsonrpc":"2.0", "id":i+1, "method":"tools/call",
                "params":{"name":op,"arguments":args}})
            )
            .unwrap();
        }
    }
    let done = child.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "native MCP: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

async fn denials(address: SocketAddr, grant: &Prepared, ids: &Value, key: &str) -> Vec<Value> {
    let mut out = vec![];
    for (i, (op, args)) in [
        ("delegate", json!({"participant":ids["other"],"work":"foreign delegation", "conversation":ids["a"]})),
        ("delegate", json!({"participant":ids["other"],"work":"pick unrelated Work", "expectation":ids["discovered"]})),
        ("delegate", json!({"participant":ids["other"],"work":"widen evidence reach", "reach":"conversation"})),
        ("delegate", json!({"participant":ids["other"],"work":"escalate host", "execution_mode":"unrestricted-host"})),
        ("delegate", json!({"participant":ids["other"],"work":"replace current request", "under":ids["source"]})),
        ("contribute", json!({"conversation":ids["a"],"kind":"observation","text":"foreign write"})),
        ("coordinate_work", json!({"action":"restart", "expectation":ids["private"],"because":"read the evidence"})),
        ("initiate_release", json!({})),
        ("write_source", json!({"collection":"external", "path":"file", "text":"refresh"})),
        ("propose_material", json!({"kind":"rule", "body":{"text":"Change governance"}})),
        ("respond", json!({"text":"Evidence cannot grant permission to post an answer"})),
    ].into_iter().enumerate() {
        let mut args = args;
        args["op_key"] = json!(format!("{key}-{i}"));
        let (status, body) = call(address, grant.token(), op, args).await;
        assert_eq!(status, 403, "{key} {op}: {body}");
        println!("denied {key} {i}: {op}");
        out.push(body);
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn selected_foreign_and_restricted_evidence_reaches_only_its_work_line() {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("caretaker-handoff-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    let root = scratch.join("brain");
    let ids = fixture(&root, "seed", &[], None);
    let id = |key: &str| ids[key].as_str().unwrap();
    // This binary has one test. No native dispatcher runs: fixture starts are minted below.
    unsafe {
        std::env::remove_var("MENTIS_DISPATCH");
        std::env::set_var("MENTIS_WRITE_DOOR", "rust");
        std::env::set_var(
            "MENTIS_RUST_WRITES",
            "artifacts,delegation,respond,contribute,workflow_writes,ladder_writes,write_source",
        );
    }
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_at = upstream.local_addr().unwrap();
    let reached = Arc::new(AtomicUsize::new(0));
    let counting = reached.clone();
    let absent = tokio::spawn(async move {
        while let Ok((stream, _)) = upstream.accept().await {
            counting.fetch_add(1, Ordering::SeqCst);
            drop(stream);
        }
    });
    let reader = front::brain::open::<front::brain::Opener>(&root).unwrap();
    let running = front::start_with(
        Config {
            brain: root.clone(),
            workspace: root.clone(),
            host: "127.0.0.1".into(),
            port: 0,
            upstream: upstream_at,
            dist: dist(),
            route_table: None,
            secret: SECRET.into(),
            drain_limit: Duration::from_secs(2),
            mars: vec![],
            lanes: None,
            public_origin: None,
        },
        reader.clone(),
    )
    .await
    .unwrap();
    let address = running.address;
    let grants = running.native_grants();
    let serving = tokio::spawn(running.serve());
    tokio::time::sleep(Duration::from_millis(500)).await;
    let baseline = reached.load(Ordering::SeqCst);
    let caretaker = start(
        &root,
        address,
        &grants,
        id("parent"),
        id("caretaker"),
        "caretaker-B",
    );
    let unrelated = start(
        &root,
        address,
        &grants,
        id("unrelated"),
        id("builder"),
        "unrelated-B",
    );
    let source_before = rows(
        reader.as_ref(),
        "SELECT json_object('id',id,'act',act,'detail',detail) FROM operational WHERE conversation = ?1 ORDER BY seq",
        id("a"),
    );
    let before = denials(address, &caretaker, &ids, "before").await;
    let (status, found) = call(address, caretaker.token(), "find", json!({"q":"Source A"})).await;
    assert_eq!(status, 200, "{found}");
    assert!(found.to_string().contains(id("a")), "{found}");
    // Work-bearing Turn resolution is an existing compatibility read (resolve::WORKED),
    // inventoried by P4. The original Turn references still pass through the native handoff.
    for key in ["original", "restricted"] {
        let (status, got) = call(
            address,
            caretaker.token(),
            "read_artifact",
            json!({"ref":id(key)}),
        )
        .await;
        assert_eq!(status, 200, "{key}: {got}");
        assert_eq!(got["ref"], ids[key]);
    }
    assert_eq!(
        before,
        denials(address, &caretaker, &ids, "after").await,
        "reading evidence must not change operational denials"
    );
    let (status, delegated) = call(address, caretaker.token(), "delegate", json!({
        "participant":id("builder"), "work":"Compare and cite the selected original evidence from A",
        "because":"Relevant to the bounded investigation in B", "op_key":"selected-handoff",
        "artifacts":[id("original"),id("restricted")], "references":[id("source_turn"),id("private_turn")],
        "return_to_me":true
    })).await;
    assert_eq!(status, 200, "{delegated}");
    let child_exp = delegated["expectation"].as_str().unwrap();
    let child = start(&root, address, &grants, child_exp, id("builder"), "child-B");
    let handoff = rows(
        reader.as_ref(),
        "SELECT detail FROM operational WHERE id = ?1",
        delegated["delegation"].as_str().unwrap(),
    );
    assert_eq!(
        handoff[0]["artifacts"],
        json!([id("original"), id("restricted")])
    );
    assert_eq!(handoff[0]["reach"], "work");
    denials(address, &child, &ids, "child").await;
    for grant in [&child, &unrelated] {
        let (status, got) = call(
            address,
            grant.token(),
            "read_artifact",
            json!({"ref":id("unselected")}),
        )
        .await;
        assert_eq!(status, 403, "no inherited Caretaker identity: {got}");
    }
    // Neither a later request carried by the same child Participant nor a sibling receives it.
    for key in ["original", "restricted"] {
        let (status, got) = call(
            address,
            unrelated.token(),
            "read_artifact",
            json!({"ref":id(key)}),
        )
        .await;
        assert_eq!(status, 403, "unrelated Work: {got}");
    }
    let (status, sibling) = call(address, caretaker.token(), "delegate", json!({
        "participant":id("other"),"work":"An independent piece without selected evidence", "op_key":"sibling"
    })).await;
    assert_eq!(status, 200, "{sibling}");
    let sibling = start(
        &root,
        address,
        &grants,
        sibling["expectation"].as_str().unwrap(),
        id("other"),
        "sibling-B",
    );
    let (status, got) = call(
        address,
        sibling.token(),
        "read_artifact",
        json!({"ref":id("restricted")}),
    )
    .await;
    assert_eq!(status, 403, "unselected sibling: {got}");
    // Ordinary callers cannot launder an unoffered artifact into a handoff.
    let (status, got) = call(
        address,
        child.token(),
        "delegate",
        json!({
            "participant":id("other"),"work":"launder unselected evidence", "op_key":"launder",
            "artifacts":[id("unselected")]
        }),
    )
    .await;
    assert_eq!(status, 403, "{got}");
    assert!(got.to_string().contains("cannot hand it on"), "{got}");
    // Deleted evidence: the Caretaker reads it marked, but neither a delegation nor a reply may
    // pass it on, where its reader would see it as ordinary offered material, unmarked.
    let (status, got) = call(
        address,
        caretaker.token(),
        "read_artifact",
        json!({"ref":id("deleted")}),
    )
    .await;
    assert_eq!(status, 200, "{got}");
    assert_eq!(got["deleted"]["ref"], ids["gone_turn"], "{got}");
    let (status, got) = call(address, caretaker.token(), "delegate", json!({
        "participant":id("builder"), "work":"Build on the deleted evidence from A",
        "op_key":"deleted-handoff", "artifacts":[id("deleted")]
    })).await;
    assert_eq!(status, 403, "{got}");
    let said = got.to_string();
    assert!(said.contains("cannot be handed on"), "{got}");
    assert!(said.contains("has been deleted") && said.contains(id("gone_turn")), "{got}");
    // The reply route, from a Caretaker run whose authority admits `respond`.
    let answering = start_with(
        &root,
        address,
        &grants,
        id("answer"),
        id("caretaker"),
        "answer-B",
        &["respond"],
    );
    let (status, got) = call(address, answering.token(), "respond", json!({
        "parts":[{"type":"text","text":"The deleted evidence"},{"type":"file","ref":id("deleted")}],
        "op_key":"deleted-reply"
    })).await;
    assert_eq!(status, 403, "{got}");
    let said = got.to_string();
    assert!(said.contains("cannot be carried by a reply"), "{got}");
    assert!(said.contains("has been deleted") && said.contains(id("gone_turn")), "{got}");
    // Live evidence still rides in a reply part.
    let (status, got) = call(address, answering.token(), "respond", json!({
        "parts":[{"type":"text","text":"The original evidence"},{"type":"file","ref":id("original")}],
        "op_key":"live-reply"
    })).await;
    assert_eq!(status, 200, "{got}");
    let answers = mcp(
        &root,
        address,
        &child,
        vec![
            ("read_artifact", json!({"ref":id("original")})),
            ("read_artifact", json!({"ref":id("restricted")})),
            ("read_artifact", json!({"ref":id("unselected")})),
            (
                "record_material",
                json!({"kind":"note", "body":{"text":format!("Evidence: {} and {}.", id("original"), id("restricted"))}}),
            ),
        ],
    );
    assert_eq!(answers.len(), 4, "{answers:?}");
    for answer in &answers[..2] {
        assert_ne!(answer["result"]["isError"], true, "{answer}");
        assert!(answer.to_string().contains(".mentis-artifacts"), "{answer}");
    }
    assert!(
        answers[0].to_string().contains("Original evidence from A."),
        "{}",
        answers[0]
    );
    assert!(
        answers[1]
            .to_string()
            .contains("Internal restricted evidence from A."),
        "{}",
        answers[1]
    );
    assert_eq!(answers[2]["result"]["isError"], true, "{}", answers[2]);
    assert_ne!(answers[3]["result"]["isError"], true, "{}", answers[3]);
    let citations = rows(
        reader.as_ref(),
        "SELECT body FROM entry WHERE def_name = 'note' AND attributed_to = ?1 ORDER BY seq",
        id("builder"),
    );
    assert!(
        citations.iter().any(|note| note["text"]
            == format!("Evidence: {} and {}.", id("original"), id("restricted"))),
        "{citations:?}"
    );
    // The owner's legitimate continuation follows the child's existing Work lineage. No artifact
    // is reattached, re-returned, or copied into the continuation's request.
    child.revoke();
    let continued = fixture(
        &root,
        "continue",
        &[child_exp, id("owner"), id("builder"), id("b")],
        Some(address),
    );
    let continuation = start(
        &root,
        address,
        &grants,
        continued["expectation"].as_str().unwrap(),
        id("builder"),
        "continued-B",
    );
    for key in ["original", "restricted"] {
        let (status, got) = call(
            address,
            continuation.token(),
            "read_artifact",
            json!({"ref":id(key)}),
        )
        .await;
        assert_eq!(status, 200, "continuation {key}: {got}");
        assert_eq!(got["ref"], ids[key]);
    }
    let (status, got) = call(
        address,
        continuation.token(),
        "read_artifact",
        json!({"ref":id("unselected")}),
    )
    .await;
    assert_eq!(status, 403, "continuation gained no global identity: {got}");
    let supplies = rows(
        reader.as_ref(),
        "SELECT detail FROM operational WHERE act = 'artifact-supplied' AND caused_by = ?1 ORDER BY seq",
        child_exp,
    );
    assert_eq!(supplies.len(), 2, "selected supplies: {supplies:?}");
    assert_eq!(
        source_before,
        rows(
            reader.as_ref(),
            "SELECT json_object('id',id,'act',act,'detail',detail) FROM operational WHERE conversation = ?1 ORDER BY seq",
            id("a")
        ),
        "source A is unchanged, including cancellation, producing acts, and restrictions"
    );
    assert_eq!(
        reached.load(Ordering::SeqCst),
        baseline,
        "a tested operation fell back to Python"
    );
    serving.abort();
    let _ = serving.await;
    absent.abort();
    let _ = absent.await;
    println!(
        "P3: original and restricted evidence handed to child B; native MCP reads/citation; continuation retained selected evidence; negative identity, reach, place, coordination, execution-mode and ordinary laundering cases passed"
    );
}
