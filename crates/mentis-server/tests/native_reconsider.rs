//! The findings offer a native run's end makes (`operational.reconsider_after`), written
//! natively and by Python over copies of one record, compared record by record.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use mentis_record::write::{Writer, WriterConfig};
use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn side(args: &[&str]) -> Value {
    let python =
        std::env::var_os("MENTIS_PARITY_PYTHON").expect("MENTIS_PARITY_PYTHON names the oracle");
    let made = Command::new(python)
        .current_dir(repo_root())
        .env("PYTHONPATH", repo_root())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .arg(repo_root().join("crates/mentis-server/tests/support/native_reconsider_side.py"))
        .args(args)
        .output()
        .unwrap();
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
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("{prefix}-{:012x}", NEXT.fetch_add(1, Ordering::Relaxed))
}

#[test]
fn finished_work_offers_its_findings_as_python_does() {
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let seed = tmp.join(format!("native-reconsider-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&seed);
    let seeded = side(&["seed", seed.to_str().unwrap()]);
    let requests: Vec<&str> = seeded["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap())
        .collect();
    let seq = seeded["seq"].to_string();
    let native = seed.with_extension("native");
    let python = seed.with_extension("python");
    for copy in [&native, &python] {
        let _ = std::fs::remove_dir_all(copy);
        copy_tree(&seed, copy);
    }

    let mut args = vec!["offer", python.to_str().unwrap()];
    args.extend(&requests);
    side(&args);

    let (writer, task) = Writer::open(&native, WriterConfig::default()).unwrap();
    let mut offered = Vec::new();
    for request in &requests {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs_f64();
        let decision =
            mentis_server::reconsider::after_run(&writer, &native, request, now, new_id).unwrap();
        offered.push(decision.is_some());
    }
    drop(writer);
    task.join();
    let wrote = side(&["rows", native.to_str().unwrap(), &seq]);
    let expected = side(&["rows", python.to_str().unwrap(), &seq]);
    let (wrote, expected) = (wrote.as_array().unwrap(), expected.as_array().unwrap());
    for (at, (native, python)) in wrote.iter().zip(expected).enumerate() {
        assert_eq!(native, python, "record {at}");
    }
    assert_eq!(wrote.len(), expected.len());
    // The first two trunks and the finding's own trunk are asked about, once each.
    assert_eq!(
        offered,
        [true, true, false, false, true, false, false, false, true],
        "which requests' ends wrote an offer"
    );
    for copy in [seed, native, python] {
        std::fs::remove_dir_all(copy).unwrap();
    }
}
