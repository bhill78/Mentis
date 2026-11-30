//! What a run's end does with its answer post (`mars::run_reply`): the render check, a choice for
//! the owner asked as a decision form, and forms asked with no post put on it. Done natively and
//! by Python over copies of one record, compared record by record, with the render check built and
//! not built.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_ops::window::Window;
use mentis_record::pyjson::Py;
use mentis_record::write::{ActRecord, Writer, WriterConfig};
use mentis_server::mars::run_reply;
use serde_json::{Value, json};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// A built UI, as `tests/turns.rs` takes it.
fn built_dist() -> PathBuf {
    PathBuf::from(std::env::var_os("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES"))
        .join("py-b8e324c")
        .join("apps")
        .join("fluid-web")
        .join("dist")
}

fn side(dist: &Path, args: &[&str], input: Option<&str>) -> Value {
    let python =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let mut child = Command::new(python)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("MENTIS_FLUID_DIST", dist)
        .arg(repo_root().join("crates/mentis-server/tests/support/native_run_reply_side.py"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    if let Some(input) = input {
        stdin.write_all(input.as_bytes()).unwrap();
    }
    drop(stdin);
    let made = child.wait_with_output().unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    serde_json::from_slice(&made.stdout).unwrap()
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn new_id(prefix: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("{prefix}-{:012x}", NEXT.fetch_add(1, Ordering::Relaxed))
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn json_of(value: &Py) -> Value {
    serde_json::from_str(&value.dumps()).unwrap()
}

/// The seeded runs ended natively and by Python, with the UI at `dist`.
fn compare(name: &str, dist: &Path) -> Vec<Value> {
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let seed = tmp.join(format!("native-run-reply-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&seed);
    let seeded = side(dist, &["seed", seed.to_str().unwrap()], None);
    let runs = seeded["runs"].as_array().unwrap();
    let seq = seeded["seq"].to_string();
    let native = seed.with_extension("native");
    let python = seed.with_extension("python");
    for copy in [&native, &python] {
        let _ = std::fs::remove_dir_all(copy);
        copy_tree(&seed, copy);
    }
    let expected = side(
        dist,
        &["end", python.to_str().unwrap()],
        Some(&seeded["runs"].to_string()),
    );

    let (writer, task) = Writer::open(&native, WriterConfig::default()).unwrap();
    let window = Window::new(&native, dist);
    let mut said = Vec::new();
    for run in runs {
        let text = |key: &str| run[key].as_str().unwrap().to_owned();
        let start = ActRecord {
            id: text("start"),
            actor: text("actor"),
            act: "execution-started".into(),
            conversation: Some(text("conversation")),
            turn: Some(text("turn")),
            execution: Some(text("execution")),
            runtime: Some("codex".into()),
            caused_by: Some(text("request")),
            ..ActRecord::default()
        };
        let rendering = (!run["answered"].as_bool().unwrap()).then(|| {
            run_reply::check(
                &writer,
                &window,
                &start,
                &text("reply"),
                &text("text"),
                now,
                new_id,
            )
        });
        let unattached = run_reply::attach_forms(&writer, &start, &text("reply"), now, new_id);
        said.push(json!({
            "case": run["case"],
            "rendering": rendering.as_ref().map_or(Value::Null, json_of),
            "unattached": unattached.map_or_else(
                || json!({}),
                |unattached| json!({"pending_forms_unattached": json_of(&unattached)}),
            ),
        }));
    }
    drop(writer);
    task.join();

    let rows = |root: &Path, value: &Value| {
        side(
            dist,
            &["rows", root.to_str().unwrap(), &seq],
            Some(&value.to_string()),
        )
    };
    let wrote = rows(&native, &Value::Array(said));
    let oracle = rows(&python, &expected);
    for (native, python) in wrote["value"]
        .as_array()
        .unwrap()
        .iter()
        .zip(oracle["value"].as_array().unwrap())
    {
        assert_eq!(native, python, "{name}: {}", python["case"]);
    }
    let (written, held) = (
        wrote["rows"].as_array().unwrap(),
        oracle["rows"].as_array().unwrap(),
    );
    for (at, (native, python)) in written.iter().zip(held).enumerate() {
        assert_eq!(native, python, "{name}: record {at}");
    }
    assert_eq!(written.len(), held.len(), "{name}: records written");
    let value = wrote["value"].as_array().unwrap().clone();
    for copy in [seed, native, python] {
        std::fs::remove_dir_all(copy).unwrap();
    }
    value
}

fn asked(said: &[Value]) -> Vec<&str> {
    said.iter()
        .filter(|run| {
            run["rendering"]
                .to_string()
                .contains("so Mentis asked it as decision form")
        })
        .map(|run| run["case"].as_str().unwrap())
        .collect()
}

#[test]
fn a_reply_is_checked_and_its_choices_asked_as_python_does() {
    let said = compare("built", &built_dist());
    assert!(said[0]["rendering"]["checked"].as_bool().unwrap(), "{}", said[0]);
    assert_eq!(
        asked(&said),
        ["asked", "list-and-leave", "addressed", "same-lead", "checklist"],
        "which replies' choices were asked"
    );
}

#[test]
fn an_unbuilt_render_check_is_said_and_choices_are_still_asked_as_python_does() {
    let none = Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-such-dist");
    let said = compare("unbuilt", &none);
    assert!(!said[0]["rendering"]["checked"].as_bool().unwrap(), "{}", said[0]);
}
