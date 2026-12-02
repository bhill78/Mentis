//! Fluid's post commands (`mentis_server::fluid_commands` on the M2 writer) against Python's
//! command door (`mentis.fluid.commands`): one script on two copies of one seeded Brain, the same
//! status and answer for every command, the same requests handed to dispatch, and every row of
//! every table the same, chain hashes included. Then: the Python-free HTTP front and the tenfold
//! unrelated-history guard.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mentis_record::write::{WriteError, Writer, WriterConfig};
use mentis_record::{Brain, BrainOpener};
use mentis_server::fluid_commands::{self, Decision};
use mentis_server::front::{self, Config};
use mentis_server::mars::NodeOffer;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const T0: f64 = 1_900_000_200.5;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn python() -> Command {
    let exe =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let fixtures =
        PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"));
    let mut c = Command::new(exe);
    c.current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env(
            "MENTIS_FLUID_DIST",
            fixtures.join("py-b8e324c/apps/fluid-web/dist"),
        );
    c
}

fn ran(mut command: Command) -> String {
    let done = command.output().unwrap();
    assert!(
        done.status.success(),
        "Python: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap()
}

fn side(args: &[&str]) -> String {
    let mut c = python();
    c.arg(repo_root().join("crates/mentis-server/tests/support/fluid_commands_side.py"))
        .args(args);
    ran(c)
}

fn seeded(name: &str) -> (PathBuf, Value) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("fluid-commands-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.join("base");
    let mut made = python();
    made.arg("-c")
        .arg("import sys\nfrom mentis.api import create_corpus\ncreate_corpus(sys.argv[1]).close()")
        .arg(&root);
    ran(made);
    let ids = serde_json::from_str(&side(&["seed", root.to_str().unwrap()])).unwrap();
    (root, ids)
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let t = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), t).unwrap();
        }
    }
}

fn rows(root: &Path) -> BTreeMap<String, Vec<String>> {
    let mut c = python();
    c.arg("-c")
        .arg(
            "import sqlite3, sys, json\nc = sqlite3.connect(sys.argv[1])\nout = {}\n\
             def enc(x): return {'$bytes': x.hex()} if isinstance(x, bytes) else str(x)\n\
             for (t,) in c.execute(\"SELECT name FROM sqlite_master WHERE type='table'\"):\n\
             \x20   out[t] = sorted(json.dumps(list(r), default=enc) for r in c.execute(f'SELECT * FROM \"{t}\"'))\n\
             print(json.dumps(out))",
        )
        .arg(root.join(mentis_record::CORPUS_DB));
    serde_json::from_str(&ran(c)).unwrap()
}

fn same_rows(a: &Path, b: &Path) {
    let (pr, rr) = (rows(a), rows(b));
    assert_eq!(pr.keys().collect::<Vec<_>>(), rr.keys().collect::<Vec<_>>());
    for (t, p) in &pr {
        let r = &rr[t];
        for (p, r) in p.iter().zip(r) {
            assert_eq!(p, r, "one {t} row, column for column");
        }
        assert_eq!(p.len(), r.len(), "the same number of {t} rows");
    }
}

fn offers(judge: &Value) -> Vec<NodeOffer> {
    let backends = ["claude", "codex"]
        .map(|runtime| {
            let unavailable = judge["unavailable"]
                .as_array()
                .is_some_and(|names| names.iter().any(|n| n == runtime));
            let lacks = judge["lacks"][runtime]
                .as_array()
                .cloned()
                .unwrap_or_default();
            json!({"id": runtime, "available": !unavailable, "capabilities": ["invoke_headless"],
                   "lacks": lacks, "supports": {"mcp": ["stdio"]}})
        })
        .to_vec();
    vec![NodeOffer {
        node: "local".into(),
        generation: 0,
        facts: None,
        backends,
        capacity: json!({}),
        backends_error: None,
        capacity_error: None,
    }]
}

fn ids_of(step: &Value) -> Vec<String> {
    step["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_str().unwrap().to_owned())
        .collect()
}

fn decide(
    writer: &Writer,
    root: &Path,
    step: &Value,
    given: Option<Vec<NodeOffer>>,
) -> Result<Decision, WriteError> {
    let path = step["path"].as_str().unwrap();
    let cmd = fluid_commands::parse_path(path)
        .unwrap_or_else(|| panic!("a command path the module owns: {path}"));
    let mut ids = ids_of(step).into_iter();
    fluid_commands::run(
        writer,
        cmd,
        step["body"].clone(),
        root.to_path_buf(),
        step["at"].as_f64().unwrap(),
        Box::new(move |_| ids.next().expect("an id the step gave")),
        given,
    )
}

fn rust_answer(writer: &Writer, root: &Path, step: &Value) -> (Value, bool) {
    let mut judged = false;
    let mut said = decide(writer, root, step, None);
    if matches!(said, Ok(Decision::NeedsOffers)) {
        judged = true;
        said = decide(writer, root, step, Some(offers(&step["judge"])));
    }
    let answer = match said {
        Ok(Decision::Done(done)) => {
            json!({
                "status": 200,
                "dispatch": done.dispatch.iter()
                    .map(|(exp, said)| json!([exp, said.because, said.work]))
                    .collect::<Vec<_>>(),
                "answer": serde_json::from_str::<Value>(&done.body.dumps()).unwrap(),
            })
        }
        Ok(Decision::Refused { status, body } | Decision::Audited { status, body }) => json!({
            "status": status,
            "body": serde_json::from_str::<Value>(&body.dumps()).unwrap(),
        }),
        Ok(other) => panic!("a command the module owns was {other:?}: {step}"),
        Err(WriteError::NotWritable { .. }) => json!({"status": 409}),
        Err(error) => panic!("{error}: {step}"),
    };
    (answer, judged)
}

fn steps(ids: &Value) -> Vec<Value> {
    let s = |k: &str| ids[k].as_str().unwrap().to_owned();
    let (owner, coach, checker, builder) = (s("owner"), s("coach"), s("checker"), s("builder"));
    let (c1, c2, c3, renamed_ver) = (s("c1"), s("c2"), s("c3"), s("renamed_ver"));
    let (t1, t2, t_c2, t_other) = (s("t1"), s("t2"), s("t_c2"), s("t_other"));
    let (p1, p_linked, p_del, p_reply) = (s("p1"), s("p_linked"), s("p_del"), s("p_reply"));
    let p_trash = s("p_trash");
    let (c_mag, p_mag, p_mag_c) = (s("c_mag"), s("p_mag"), s("p_mag_c"));
    let (p_man, p_man_edit) = (s("p_man"), s("p_man_edit"));

    // Pinned IDs that will be minted by steps and referenced by subsequent steps:
    let r1_id = "ent-cmd000010002"; // reaction 1 on p1 (anchor is ent-cmd000010000)
    let r3_id = "ent-cmd000040002"; // reaction 3 by coach on passage anchor
    let p1_v2_id = "ent-cmd000110000"; // edited version of p1

    let raw: Vec<(&str, String, Value, Value)> = vec![
        // 0: Not a post (404)
        (
            "not-a-post-edit",
            "/fluid/api/posts/ent-no-such-post/edit".into(),
            json!({"attributed_to": owner, "text": "x"}),
            json!({}),
        ),
        // 1: Reaction on whole version (creates anchor + reaction + opkey)
        (
            "react-version",
            format!("/fluid/api/posts/{p1}/reactions"),
            json!({"author": owner, "token": "👍", "op": "react-op-1"}),
            json!({}),
        ),
        // 2: Replay of react-version (anchor already exists, opkey replays)
        (
            "react-version-replay",
            format!("/fluid/api/posts/{p1}/reactions"),
            json!({"author": owner, "token": "👍", "op": "react-op-1"}),
            json!({}),
        ),
        // 3: Change reaction r1_id -> r2_id
        (
            "react-change",
            format!("/fluid/api/posts/{p1}/reactions"),
            json!({"author": owner, "token": "🎉", "changes": r1_id, "because": "better token", "op": "react-op-2"}),
            json!({}),
        ),
        // 4: Passage reaction by coach (codepoint range on part 2: " world 👍🏽 flag 🇺🇸!")
        (
            "react-passage-codepoint",
            format!("/fluid/api/posts/{p1}/reactions"),
            json!({
                "author": coach,
                "token": "check",
                "passage": {
                    "part": 2,
                    "start": 1,
                    "end": 6,
                    "unit": "codepoint",
                    "expected_excerpt": "world"
                }
            }),
            json!({}),
        ),
        // 5: Passage reaction using utf16 offsets over surrogate pairs ("👍🏽" starts at cp 7, utf16 7..11)
        (
            "react-passage-utf16",
            format!("/fluid/api/posts/{p1}/reactions"),
            json!({
                "author": checker,
                "token": "utf16-ok",
                "passage": {
                    "part": 2,
                    "start": 7,
                    "end": 11,
                    "unit": "utf16",
                    "expected_excerpt": "👍🏽"
                }
            }),
            json!({}),
        ),
        // 6: Refused: grapheme cluster split (between 👍 and 🏽 at codepoint 8)
        (
            "react-grapheme-split",
            format!("/fluid/api/posts/{p1}/reactions"),
            json!({
                "author": checker,
                "token": "bad",
                "passage": {
                    "part": 2,
                    "start": 7,
                    "end": 8,
                    "unit": "codepoint",
                    "expected_excerpt": "👍"
                }
            }),
            json!({}),
        ),
        // 7: Refused: flag regional indicator split (between 🇺 and 🇸 at codepoint 16)
        (
            "react-flag-split",
            format!("/fluid/api/posts/{p1}/reactions"),
            json!({
                "author": checker,
                "token": "bad",
                "passage": {
                    "part": 2,
                    "start": 15,
                    "end": 16,
                    "unit": "codepoint",
                    "expected_excerpt": "🇺"
                }
            }),
            json!({}),
        ),
        // 8: Refused: changing already-changed reaction r1_id
        (
            "react-change-stale",
            format!("/fluid/api/posts/{p1}/reactions"),
            json!({"author": owner, "token": "🚀", "changes": r1_id}),
            json!({}),
        ),
        // 9: Refused: withdrawing someone else's reaction
        (
            "withdraw-wrong-actor",
            format!("/fluid/api/reactions/{r3_id}/withdraw"),
            json!({"attributed_to": owner}),
            json!({}),
        ),
        // 10: Withdraw reaction r3_id by coach
        (
            "withdraw-ok",
            format!("/fluid/api/reactions/{r3_id}/withdraw"),
            json!({"attributed_to": coach, "because": "took it back"}),
            json!({}),
        ),
        // 11: Edit p1 (keeping inline reference #Caching, changing surrounding text)
        (
            "edit-p1",
            format!("/fluid/api/posts/{p1}/edit"),
            json!({
                "attributed_to": owner,
                "text": "Updated #Caching world and more!",
                "because": "clarified wording"
            }),
            json!({}),
        ),
        // 12: Refused: edit p1 with unchanged text
        (
            "edit-p1-unchanged",
            format!("/fluid/api/posts/{p1}/edit"),
            json!({
                "attributed_to": owner,
                "text": "Updated #Caching world and more!"
            }),
            json!({}),
        ),
        // 13: Refused: edit p1 by non-author
        (
            "edit-p1-wrong-author",
            format!("/fluid/api/posts/{p1}/edit"),
            json!({
                "attributed_to": coach,
                "text": "forged words"
            }),
            json!({}),
        ),
        // 14: Comment on earlier version (p1) after p1 was edited to p1_v2_id (tests likeness_in_current!)
        (
            "comment-on-old-version",
            format!("/fluid/api/posts/{p1}/comments"),
            json!({
                "author": coach,
                "text": "Commenting on the original world passage",
                "version": p1,
                "passage": {
                    "part": 2,
                    "start": 1,
                    "end": 6,
                    "unit": "codepoint",
                    "expected_excerpt": "world"
                },
                "op": "comment-op-1"
            }),
            json!({}),
        ),
        // 15: Replay of comment-on-old-version
        (
            "comment-on-old-version-replay",
            format!("/fluid/api/posts/{p1}/comments"),
            json!({
                "author": coach,
                "text": "Commenting on the original world passage",
                "version": p1,
                "passage": {
                    "part": 2,
                    "start": 1,
                    "end": 6,
                    "unit": "codepoint",
                    "expected_excerpt": "world"
                },
                "op": "comment-op-1"
            }),
            json!({}),
        ),
        // 16: Comment on p_linked inside c2 (a conversation p_linked is linked into)
        (
            "comment-in-linked-conv",
            format!("/fluid/api/posts/{p_linked}/comments"),
            json!({
                "author": owner,
                "conversation": c2,
                "text": "Discussing this in Linked"
            }),
            json!({}),
        ),
        // 17: Refused: comment on p_linked in c3 (not its home and not linked there)
        (
            "comment-in-unlinked-conv",
            format!("/fluid/api/posts/{p_linked}/comments"),
            json!({
                "author": owner,
                "conversation": c3,
                "text": "Not in c3"
            }),
            json!({}),
        ),
        // 18: Refused: comment into a renamed Conversation's later version
        (
            "comment-in-later-conv-version",
            format!("/fluid/api/posts/{p_linked}/comments"),
            json!({
                "author": owner,
                "conversation": renamed_ver,
                "text": "Wrong conv id"
            }),
            json!({}),
        ),
        // 19: Deep dive from p1 (current version p1_v2_id)
        (
            "deep-dive-ok",
            format!("/fluid/api/posts/{p1}/deep-dives"),
            json!({
                "author": owner,
                "why": "Explore the caching design separately in detail",
                "op": "dive-op-1"
            }),
            json!({}),
        ),
        // 20: Replay of deep-dive-ok
        (
            "deep-dive-replay",
            format!("/fluid/api/posts/{p1}/deep-dives"),
            json!({
                "author": owner,
                "why": "Explore the caching design separately in detail",
                "op": "dive-op-1"
            }),
            json!({}),
        ),
        // 21: File p1 under existing topic t1
        (
            "topics-existing",
            format!("/fluid/api/posts/{p1}/topics"),
            json!({"by": owner, "topic": t1}),
            json!({}),
        ),
        // 22: File p1 under t1 again (already_filed: true)
        (
            "topics-existing-again",
            format!("/fluid/api/posts/{p1}/topics"),
            json!({"by": owner, "topic": t1}),
            json!({}),
        ),
        // 23: File p1 under a newly created topic ("Observability")
        (
            "topics-new-name",
            format!("/fluid/api/posts/{p1}/topics"),
            json!({"by": owner, "name": "Observability"}),
            json!({}),
        ),
        // 24: File p_linked under t_c2 (a topic of c2, where p_linked is linked into)
        (
            "topics-linked-conv",
            format!("/fluid/api/posts/{p_linked}/topics"),
            json!({"by": owner, "topic": t_c2}),
            json!({}),
        ),
        // 25: Refused (400 ValueError): file p1 under t_other (different conversation)
        (
            "topics-wrong-conv",
            format!("/fluid/api/posts/{p1}/topics"),
            json!({"by": owner, "topic": t_other}),
            json!({}),
        ),
        // 26: Move p1 to t2 (unfiles from t1 and Observability, files under t2)
        (
            "move-to-t2",
            format!("/fluid/api/posts/{p1}/move"),
            json!({"by": owner, "topic": t2}),
            json!({}),
        ),
        // 27: Unfile p1 from t2
        (
            "unfile-t2",
            format!("/fluid/api/posts/{p1}/unfile"),
            json!({"by": owner, "topic": t2, "because": "done with release filing"}),
            json!({}),
        ),
        // 28: Unfile p1 from t2 again (was_filed: false)
        (
            "unfile-t2-again",
            format!("/fluid/api/posts/{p1}/unfile"),
            json!({"by": owner, "topic": t2}),
            json!({}),
        ),
        // 29: Delete p_del
        (
            "delete-p-del",
            format!("/fluid/api/posts/{p_del}/delete"),
            json!({"attributed_to": owner, "because": "obsolete note"}),
            json!({}),
        ),
        // 30: Refused: delete p_del again
        (
            "delete-p-del-again",
            format!("/fluid/api/posts/{p_del}/delete"),
            json!({"attributed_to": owner}),
            json!({}),
        ),
        // 31: Refused: edit deleted Turn p_del (inert_refusal)
        (
            "edit-deleted-post",
            format!("/fluid/api/posts/{p_del}/edit"),
            json!({"attributed_to": coach, "text": "resurrect"}),
            json!({}),
        ),
        // 32: Refused: file deleted Turn p_del under t1 (inert_refusal)
        (
            "topics-deleted-post",
            format!("/fluid/api/posts/{p_del}/topics"),
            json!({"by": owner, "topic": t1}),
            json!({}),
        ),
        // 33: Address p1 record-only to checker
        (
            "address-record-only",
            format!("/fluid/api/posts/{p1}/address"),
            json!({"by": owner, "participant": checker, "because": "FYI", "action": "record-only"}),
            json!({}),
        ),
        // 34: Address p_reply ask-participant to coach (designated persona Coach)
        (
            "address-ask-coach",
            format!("/fluid/api/posts/{p_reply}/address"),
            json!({
                "by": owner,
                "participant": coach,
                "because": "Please handle this follow-up",
                "action": "ask-participant",
                "op": "addr-op-1"
            }),
            json!({}),
        ),
        // 35: Replay of address-ask-coach
        (
            "address-ask-coach-replay",
            format!("/fluid/api/posts/{p_reply}/address"),
            json!({
                "by": owner,
                "participant": coach,
                "because": "Please handle this follow-up",
                "action": "ask-participant",
                "op": "addr-op-1"
            }),
            json!({}),
        ),
        // 36: Address p1 ask-participant to builder (has declared runtime default 'claude' -> NeedsOffers!)
        (
            "address-ask-builder-judged",
            format!("/fluid/api/posts/{p1}/address"),
            json!({
                "by": owner,
                "participant": builder,
                "action": "ask-participant",
                "op": "addr-op-2"
            }),
            json!({}),
        ),
        // 37: Refused: address ask-participant without op key
        (
            "address-ask-no-op",
            format!("/fluid/api/posts/{p1}/address"),
            json!({
                "by": owner,
                "participant": coach,
                "action": "ask-participant"
            }),
            json!({}),
        ),
        // 38: verify p1_v2_id is used as current version
        (
            "react-on-current-v2",
            format!("/fluid/api/posts/{p1}/reactions"),
            json!({"author": coach, "token": "✨", "version": p1_v2_id}),
            json!({}),
        ),
        // Writes into a Conversation in Trash are refused, whichever command.
        (
            "react-in-trash",
            format!("/fluid/api/posts/{p_trash}/reactions"),
            json!({"author": owner, "token": "👍"}),
            json!({}),
        ),
        (
            "edit-in-trash",
            format!("/fluid/api/posts/{p_trash}/edit"),
            json!({"attributed_to": owner, "text": "Edited in the bin"}),
            json!({}),
        ),
        (
            "delete-in-trash",
            format!("/fluid/api/posts/{p_trash}/delete"),
            json!({"attributed_to": owner}),
            json!({}),
        ),
        (
            "topics-new-name-in-trash",
            format!("/fluid/api/posts/{p_trash}/topics"),
            json!({"by": owner, "name": "InTheBin"}),
            json!({}),
        ),
        (
            "address-in-trash",
            format!("/fluid/api/posts/{p_trash}/address"),
            json!({"by": owner, "participant": checker}),
            json!({}),
        ),
        // Refusals the anchored acts share.
        (
            "passage-without-excerpt",
            format!("/fluid/api/posts/{p_reply}/reactions"),
            json!({"author": owner, "token": "x",
                "passage": {"part": 0, "start": 0, "end": 6, "unit": "codepoint"}}),
            json!({}),
        ),
        (
            "react-deleted-post",
            format!("/fluid/api/posts/{p_del}/reactions"),
            json!({"author": owner, "token": "x"}),
            json!({}),
        ),
        (
            "dive-without-why",
            format!("/fluid/api/posts/{p_reply}/deep-dives"),
            json!({"author": owner}),
            json!({}),
        ),
        (
            "react-key-reused",
            format!("/fluid/api/posts/{p1}/reactions"),
            json!({"author": owner, "token": "different", "op": "react-op-1"}),
            json!({}),
        ),
        (
            "react-not-a-participant",
            format!("/fluid/api/posts/{p_reply}/reactions"),
            json!({"author": c1, "token": "x"}),
            json!({}),
        ),
        (
            "change-a-withdrawn-reaction",
            format!("/fluid/api/posts/{p1}/reactions"),
            json!({"author": coach, "token": "again", "changes": r3_id,
                "passage": {"part": 2, "start": 1, "end": 6, "unit": "codepoint",
                    "expected_excerpt": "world"}, "version": p1}),
            json!({}),
        ),
        (
            "withdraw-again",
            format!("/fluid/api/reactions/{r3_id}/withdraw"),
            json!({"attributed_to": coach}),
            json!({}),
        ),
        // Magnet-claimed Conversation: comments are ordinary record-only replies.
        (
            "magnet-comment-home",
            format!("/fluid/api/posts/{p_mag}/comments"),
            json!({"author": owner, "text": "A comment in the Magnet's Conversation", "op": "mag-op-1"}),
            json!({}),
        ),
        (
            "magnet-comment-by-coach",
            format!("/fluid/api/posts/{p_mag_c}/comments"),
            json!({"author": coach, "text": "A coach's comment"}),
            json!({}),
        ),
        (
            "magnet-comment-grounded",
            format!("/fluid/api/posts/{p_mag}/comments"),
            json!({"author": owner, "text": "x", "mode": "grounded"}),
            json!({}),
        ),
        (
            "magnet-comment-override",
            format!("/fluid/api/posts/{p_mag}/comments"),
            json!({"author": owner, "text": "x", "dispatch": [{"work": "w"}]}),
            json!({}),
        ),
        (
            "magnet-comment-context",
            format!("/fluid/api/posts/{p_mag}/comments"),
            json!({"author": owner, "text": "x", "magnet_context": {"mode": "retained"}}),
            json!({}),
        ),
        (
            "magnet-comment-plain-mode",
            format!("/fluid/api/posts/{p_mag}/comments"),
            json!({"author": owner, "text": "y", "mode": "ordinary", "grounded": false}),
            json!({}),
        ),
        (
            "managed-address-owner",
            format!("/fluid/api/posts/{p_man}/address"),
            json!({"by": owner, "participant": coach, "because": "go", "action": "ask-participant", "op": "man-op-1"}),
            json!({}),
        ),
        (
            "managed-address-owner-replay",
            format!("/fluid/api/posts/{p_man}/address"),
            json!({"by": owner, "participant": coach, "because": "go", "action": "ask-participant", "op": "man-op-1"}),
            json!({}),
        ),
        (
            "managed-address-not-owner",
            format!("/fluid/api/posts/{p_man}/address"),
            json!({"by": coach, "participant": coach, "action": "ask-participant", "op": "man-op-2"}),
            json!({}),
        ),
        (
            "managed-address-edited",
            format!("/fluid/api/posts/{p_man_edit}/address"),
            json!({"by": owner, "participant": coach, "action": "ask-participant", "op": "man-op-3"}),
            json!({}),
        ),
        (
            "managed-address-record-only",
            format!("/fluid/api/posts/{p_man}/address"),
            json!({"by": owner, "participant": checker, "action": "record-only"}),
            json!({}),
        ),
        (
            "magnet-comment-linked-into",
            format!("/fluid/api/posts/{p_linked}/comments"),
            json!({"author": owner, "conversation": c_mag, "text": "Said in the Magnet's"}),
            json!({}),
        ),
    ];

    raw.into_iter()
        .enumerate()
        .map(|(i, (name, path, body, judge))| {
            let ids: Vec<String> = (0..16)
                .map(|j| format!("ent-cmd{i:05}{j:04}"))
                .collect();
            json!({
                "name": name,
                "path": path,
                "body": body,
                "judge": judge,
                "at": T0 + (i as f64) * 1.25,
                "ids": ids,
            })
        })
        .collect()
}

#[test]
fn fluid_post_commands_match_python_and_write_the_same_records() {
    let (base, ids) = seeded("parity");
    // A managed request's context names the Brain by the folder it is served from, so each side
    // is served from the SEEDED folder itself: Python first (the folder is then set aside as
    // `py`), then Rust on a fresh copy put back in its place.
    let py_dir = base.parent().unwrap().join("py");
    let pristine = base.parent().unwrap().join("pristine");
    copy(&base, &pristine);
    let rs_dir = base.clone();

    let all_steps = steps(&ids);
    let steps_file = base.parent().unwrap().join("steps.json");
    std::fs::write(&steps_file, serde_json::to_string(&all_steps).unwrap()).unwrap();

    let py_out: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        base.to_str().unwrap(),
        steps_file.to_str().unwrap(),
    ]))
    .unwrap();
    std::fs::rename(&base, &py_dir).unwrap();
    copy(&pristine, &rs_dir);

    let (writer, _task) = Writer::open(&rs_dir, WriterConfig::default()).unwrap();
    let mut judged_any = false;
    for (i, (step, want)) in all_steps.iter().zip(&py_out).enumerate() {
        let (got, judged) = rust_answer(&writer, &rs_dir, step);
        judged_any |= judged;
        assert_eq!(&got, want, "step {i} ({}): {step}", step["name"]);
    }
    assert!(judged_any, "builder's declared runtime default was judged");
    drop(writer);
    same_rows(&py_dir, &rs_dir);
}

/// A post edited more than 512 times (the old forward cap on a versions line):
/// Rust walks the whole line and answers as Python does, writing the same records.
#[test]
fn a_post_edited_past_the_old_line_cap_matches_python() {
    let (base, ids) = seeded("longline");
    let py_dir = base.parent().unwrap().join("py");
    let rs_dir = base.parent().unwrap().join("rs");
    copy(&base, &py_dir);
    copy(&base, &rs_dir);
    let owner = ids["owner"].as_str().unwrap().to_owned();
    let p1 = ids["p1"].as_str().unwrap().to_owned();
    let mut raw: Vec<(String, String, Value)> = Vec::new();
    for n in 0..530 {
        raw.push((
            format!("edit-{n}"),
            format!("/fluid/api/posts/{p1}/edit"),
            json!({"attributed_to": owner, "text": format!("version number {n} of the long line")}),
        ));
    }
    raw.push(("delete-line".into(), format!("/fluid/api/posts/{p1}/delete"), json!({"attributed_to": owner})));
    raw.push(("delete-again".into(), format!("/fluid/api/posts/{p1}/delete"), json!({"attributed_to": owner})));
    raw.push(("edit-after-delete".into(), format!("/fluid/api/posts/{p1}/edit"), json!({"attributed_to": owner, "text": "too late"})));
    let all_steps: Vec<Value> = raw
        .into_iter()
        .enumerate()
        .map(|(i, (name, path, body))| {
            let ids: Vec<String> = (0..16).map(|j| format!("ent-cmd{i:05}{j:04}")).collect();
            json!({"name": name, "path": path, "body": body, "judge": {},
                "at": T0 + (i as f64) * 1.25, "ids": ids})
        })
        .collect();
    let steps_file = base.parent().unwrap().join("steps.json");
    std::fs::write(&steps_file, serde_json::to_string(&all_steps).unwrap()).unwrap();
    let py_out: Vec<Value> = serde_json::from_str(&side(&[
        "run",
        py_dir.to_str().unwrap(),
        steps_file.to_str().unwrap(),
    ]))
    .unwrap();
    let (writer, _task) = Writer::open(&rs_dir, WriterConfig::default()).unwrap();
    for (i, (step, want)) in all_steps.iter().zip(&py_out).enumerate() {
        let (got, _) = rust_answer(&writer, &rs_dir, step);
        assert_eq!(&got, want, "step {i} ({})", step["name"]);
    }
    drop(writer);
    same_rows(&py_dir, &rs_dir);
}

async fn front_on(root: &Path) -> (SocketAddr, String) {
    std::fs::create_dir_all(root.join("dist")).unwrap();
    let credential = root.parent().unwrap().join(format!(
        "{}.owner-auth.json",
        root.file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(
        credential,
        r#"{"format":1,"install":"native","mode":"trusted-local","sessions":[]}"#,
    )
    .unwrap();
    let reader = Brain::open(root).unwrap();
    let brain = front::brain::key(root, &reader).unwrap().unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = Config {
        brain: root.to_path_buf(),
        workspace: root.to_path_buf(),
        host: "127.0.0.1".into(),
        port: 0,
        upstream: upstream.local_addr().unwrap(),
        dist: root.join("dist"),
        route_table: Some(repo_root().join("crates/mentis-server/route-table.no-python.json")),
        secret: "fluid-commands-test".into(),
        drain_limit: Duration::from_secs(2),
        mars: vec!["no-mars-here".into()],
        lanes: None,
        public_origin: None,
    };
    let running = front::start_with(config, Arc::new(reader)).await.unwrap();
    let address = running.address;
    tokio::spawn(running.serve());
    let (mirror, _) = tokio::time::timeout(Duration::from_secs(1), upstream.accept())
        .await
        .unwrap()
        .unwrap();
    drop(mirror);
    (address, brain)
}

async fn ask(
    address: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&Value>,
    brain: &str,
) -> (u16, Value) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let body = body.map(Value::to_string).unwrap_or_default();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nX-Mentis-Client: 1\r\nX-Mentis-Brain: {brain}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let split = answer
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap()
        + 4;
    let (head, body) = answer.split_at(split);
    let status = std::str::from_utf8(head)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, serde_json::from_slice(body).unwrap())
}

fn grow_unrelated(root: &Path, count: usize) -> Value {
    let mut c = python();
    c.arg(repo_root().join("crates/mentis-server/tests/support/object_reads_side.py"))
        .arg("grow-unrelated")
        .arg(root)
        .arg(count.to_string());
    serde_json::from_str(&ran(c)).unwrap()
}

async fn timed_command(address: SocketAddr, brain: &str, ids: &Value, phase: &str) -> Duration {
    let p1 = ids["p1"].as_str().unwrap();
    let owner = ids["owner"].as_str().unwrap();
    let mut best = Duration::MAX;
    for attempt in 0..5 {
        let body = json!({
            "attributed_to": owner,
            "text": format!("Edited {phase} attempt {attempt} #Caching"),
            "because": "cost check"
        });
        let started = Instant::now();
        let (status, answer) = ask(
            address,
            "POST",
            &format!("/fluid/api/posts/{p1}/edit"),
            Some(&body),
            brain,
        )
        .await;
        best = best.min(started.elapsed());
        assert_eq!(status, 200, "{answer}");
    }
    best
}

#[tokio::test(flavor = "multi_thread")]
async fn python_free_front_serves_fluid_post_commands_within_tenfold_guard() {
    let (root, ids) = seeded("front");
    let (address, brain) = front_on(&root).await;
    let p1 = ids["p1"].as_str().unwrap();
    let owner = ids["owner"].as_str().unwrap();
    let t1 = ids["t1"].as_str().unwrap();

    // React, withdraw, file, unfile, comment, deep-dive, address, edit, delete over HTTP without Python.
    let (status, reacted) = ask(
        address,
        "POST",
        &format!("/fluid/api/posts/{p1}/reactions"),
        Some(&json!({"author": owner, "token": "🔥"})),
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{reacted}");
    assert!(reacted["cursor"].is_string());
    let rid = reacted["reaction"].as_str().unwrap();

    let (status, withdrawn) = ask(
        address,
        "POST",
        &format!("/fluid/api/reactions/{rid}/withdraw"),
        Some(&json!({"attributed_to": owner})),
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{withdrawn}");
    assert_eq!(withdrawn["reaction"], rid);

    let (status, filed) = ask(
        address,
        "POST",
        &format!("/fluid/api/posts/{p1}/topics"),
        Some(&json!({"by": owner, "topic": t1})),
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{filed}");

    let (status, commented) = ask(
        address,
        "POST",
        &format!("/fluid/api/posts/{p1}/comments"),
        Some(&json!({"author": owner, "text": "Anchored reply over HTTP"})),
        &brain,
    )
    .await;
    assert_eq!(status, 200, "{commented}");
    assert_eq!(commented["on"], p1);

    let small = timed_command(address, &brain, &ids, "small").await;
    let grown = grow_unrelated(&root, 2_000);
    assert_eq!(grown["turns"], 2_000);
    let large = timed_command(address, &brain, &ids, "large").await;
    assert!(
        large <= small.saturating_mul(10).max(Duration::from_millis(50)),
        "tenfold unrelated-history guard: {small:?} -> {large:?}"
    );
}
