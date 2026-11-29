use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_server::mars::mode::{self, Selection};
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn oracle(contract: &Value, actor: Option<&str>, selected: bool) -> Value {
    let python =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let output = Command::new(python)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg("-c")
        .arg(
            r#"import json,sys
from mentis.execution.mode import resolve
OWNER='ent-owner'
class Corpus:
 def entries_of_kind(self, kind):
  return [{'id': OWNER, 'body': {'about': 'the owner'}}]
class CV:
 corpus=Corpus()
 def _act(self, ident):
  actor=sys.argv[2] or None
  detail={'execution_mode': {'mode':'unrestricted-host','ack':'unrestricted-host/v1','selected_by':OWNER}} if sys.argv[3]=='1' else {}
  return {'id':ident,'act':'expectation-recorded','actor':actor,'at':7.0,'caused_by':None,'detail':detail}
contract=json.loads(sys.argv[1])
expectation='opr-request' if sys.argv[2] else None
print(json.dumps(resolve(CV(), expectation, runtime='codex', contract=contract), sort_keys=True))"#,
        )
        .arg(contract.to_string())
        .arg(actor.unwrap_or(""))
        .arg(if selected { "1" } else { "0" })
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn native_execution_mode_matches_python_for_defaults_selection_and_agent_host_default() {
    let contract = json!({"execution_modes": {"default": "sandboxed", "modes": {
        "sandboxed": {"state": "supported", "mechanism": "workspace-write",
                      "permission_enforcement": "runtime-reviewer"},
        "unrestricted-host": {"state": "supported", "mechanism": "full-access",
                              "permission_enforcement": "none"},
        "container": {"state": "unsupported", "why": "not implemented"}
    }}});
    assert_eq!(
        mode::resolve("codex", Some(&contract), None, true)
            .unwrap()
            .record,
        oracle(&contract, None, false)
    );

    let selected = mode::requested(Selection {
        mode: mode::UNRESTRICTED_HOST.into(),
        ack: Some(mode::NOTICE_ID.into()),
        selected_by: Some("ent-owner".into()),
        request: "opr-request".into(),
        by_owner: true,
    })
    .unwrap();
    assert_eq!(
        mode::resolve("codex", Some(&contract), Some(&selected), true)
            .unwrap()
            .record,
        oracle(&contract, Some("ent-owner"), true)
    );

    let host = json!({"execution_modes": {"default": "unrestricted-host", "modes": {
        "unrestricted-host": {"state": "supported", "mechanism": "host",
                              "permission_enforcement": "client"}
    }}});
    assert_eq!(
        mode::resolve("codex", Some(&host), None, false)
            .unwrap()
            .record,
        oracle(&host, Some("ent-agent"), false)
    );
}
