use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use mentis_server::front::native_grants::mcp_statement;
use serde_json::{Value, json};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn oracle(root: &Path) -> Value {
    let python =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let output = Command::new(python)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg("-c")
        .arg(
            "import json,sys; from mentis.execution.mcp_policy import statement; \
             print(json.dumps(statement(brain=sys.argv[1], server='http://127.0.0.1:8760', execution='exe-native'), sort_keys=True))",
        )
        .arg(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn case(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "native-mcp-policy-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn rust(root: &Path) -> Value {
    mcp_statement(
        &root.to_string_lossy(),
        "http://127.0.0.1:8760",
        "exe-native",
    )
}

#[test]
fn native_mcp_policy_is_the_python_statement_byte_for_byte() {
    let absent = case("absent");
    assert_eq!(rust(&absent), oracle(&absent));

    let valid = case("valid");
    std::fs::write(
        valid.join("mcp-policy.json"),
        json!({
            "format": "mentis.mcp-policy",
            "version": 1,
            "user_servers": {
                "default": "deny",
                "allow": ["codex:docs"],
                "deny": ["other"],
                "other_brains": ["research"]
            },
            "mentis_servers": ["127.0.0.1:8760", "brain.example:443"]
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(rust(&valid), oracle(&valid));

    let invalid = case("invalid");
    std::fs::write(
        invalid.join("mcp-policy.json"),
        r#"{"format":"mentis.mcp-policy","version":1,"z":true,"a":false}"#,
    )
    .unwrap();
    assert_eq!(rust(&invalid), oracle(&invalid));

    let malformed = case("malformed");
    std::fs::write(malformed.join("mcp-policy.json"), b"{").unwrap();
    assert_eq!(rust(&malformed), oracle(&malformed));

    let unicode = case("unicode");
    std::fs::write(unicode.join("mcp-policy.json"), [0xff]).unwrap();
    assert_eq!(rust(&unicode), oracle(&unicode));

    for root in [absent, valid, invalid, malformed, unicode] {
        std::fs::remove_dir_all(root).unwrap();
    }
}
