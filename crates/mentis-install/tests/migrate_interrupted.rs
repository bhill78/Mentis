//! RELEASE GATE (owner, 2026-11-30, release-blocking): the Rust migration (through
//! `0006-entry-fts-upkeep` and every later step), killed part way from the schemas production runs (0001-0002 or
//! 0001-0003) and from the one TEST ran (0001-0005 without 0006), leaves the Brain exactly where it was or
//! exactly upgraded; run again it completes, with integrity, the chain, every earlier record
//! row and the erasure guarantees holding. Python's runner and the remediation are
//! `tests/test_erasure_upgrade.py`.

use mentis_record::READER_VERSION;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

fn python(script: &str, args: &[&str]) -> Option<String> {
    let interpreter = std::env::var_os("MENTIS_PARITY_PYTHON")?;
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let done = Command::new(interpreter)
        .current_dir(&repo)
        .env("PYTHONPATH", &repo)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .args(["-c", script])
        .args(args)
        .output()
        .expect("Python starts");
    assert!(
        done.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&done.stdout),
        String::from_utf8_lossy(&done.stderr)
    );
    Some(String::from_utf8(done.stdout).unwrap())
}

/// A Brain at schema `count`, large enough that its upgrade takes a while; at 5 with a
/// deletion the defective erasure made.
const MAKE: &str = r#"
import json, sys
from tests import _erasure_world as w
root, count = sys.argv[1], int(sys.argv[2])
with w.at_schema(count):
    ids = w.build(root, extra_posts=1500)
    if count == 5:
        with w.World(root) as world:
            with w.unrepaired_erasure(world.corpus._store):
                w.delete(world, ids["doomed"]["id"], ids["me"])
# beside the Brain's folder, not named as one of its files
open(root + "-ids.json", "w").write(json.dumps(ids))
"#;

/// Where the Brain is, that it is sound, and its record rows' digest up to what `before` held.
const LOOK: &str = r#"
import hashlib, json, sys
from tests import _erasure_world as w
from mentis.spine import migrations as M
root = sys.argv[1]
st = M.status_of(root)
w.sound(root)
rows = w.records(root)
if len(sys.argv) > 2:
    held = {tuple(k) for k in json.load(open(sys.argv[2]))}
    rows = {k: v for k, v in rows.items() if k in held}
else:
    json.dump(list(rows), open(root + "-keys.json", "w"))
digest = hashlib.sha256(repr(sorted(rows.items())).encode()).hexdigest()
print(json.dumps([st.state, st.version, digest]))
"#;

/// The erasure guarantees on the upgraded Brain: remediated where the defect left words, and a
/// deletion made now leaves nothing.
const PROVE: &str = r#"
import json, sys
from tests import _erasure_world as w
from mentis.spine import remediation as R
root, count = sys.argv[1], int(sys.argv[2])
ids = json.load(open(root + "-ids.json"))
ids["root"] = root
gone = w.seeded_words(ids["later_seeds"])
if count == 5:
    report = R.remediate(root)
    assert report["ok"], json.dumps(report["checks"], indent=1)
    gone |= w.seeded_words() | set(ids["doomed"]["many"])
with w.World(root) as world:
    if count < 5:
        w.delete(world, ids["doomed"]["id"], ids["me"])
        gone |= w.seeded_words() | set(ids["doomed"]["many"])
    got = w.delete(world, ids["later"]["id"], ids["me"])
    assert got["physical_cleanup"]["status"] == "completed", got["physical_cleanup"]
w.assert_gone(root, gone)
w.sound(root)
"#;

fn copy(from: &Path, to: &Path) {
    if from.is_dir() {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            copy(&entry.path(), &to.join(entry.file_name()));
        }
    } else {
        std::fs::copy(from, to).unwrap();
    }
}

/// A copy of the Brain at `from`, with the files beside it.
fn copy_brain(from: &Path, to_dir: &Path) -> PathBuf {
    let parent = from.parent().unwrap();
    std::fs::create_dir_all(to_dir).unwrap();
    for entry in std::fs::read_dir(parent).unwrap() {
        let entry = entry.unwrap();
        copy(&entry.path(), &to_dir.join(entry.file_name()));
    }
    to_dir.join(from.file_name().unwrap())
}

fn migration(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mentis"));
    command
        .args(["brain", "migrate", "--brain"])
        .arg(root)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    command
}

fn interrupted_from(count: usize) {
    if std::env::var_os("MENTIS_PARITY_PYTHON").is_none() {
        eprintln!("skipped: MENTIS_PARITY_PYTHON is not set");
        return;
    }
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("migrate-interrupted-{count}"));
    let _ = std::fs::remove_dir_all(&base);
    let made = base.join("made").join("brain");
    std::fs::create_dir_all(made.parent().unwrap()).unwrap();
    python(MAKE, &[made.to_str().unwrap(), &count.to_string()]).unwrap();
    let look = |root: &Path, keys: Option<&Path>| -> (String, i64, String) {
        let mut args = vec![root.to_str().unwrap().to_string()];
        if let Some(keys) = keys {
            args.push(keys.to_str().unwrap().to_string());
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let said = python(LOOK, &args).unwrap();
        serde_json::from_str(said.lines().last().unwrap()).unwrap()
    };

    // how long a whole upgrade takes, so the kills below fall inside it
    let whole = copy_brain(&made, &base.join("whole"));
    let started = Instant::now();
    assert!(migration(&whole).status().unwrap().success());
    let took = started.elapsed();

    let mut cut_short = 0;
    for (n, hundredths) in [2u32, 10, 25, 40, 55, 70, 80, 90].iter().enumerate() {
        let root = copy_brain(&made, &base.join(format!("kill-{n}")));
        let before = look(&root, None);
        assert_eq!((before.0.as_str(), before.1), ("needs-migrate", count as i64));
        let keys = PathBuf::from(format!("{}-keys.json", root.display()));
        let mut child = migration(&root).spawn().unwrap();
        std::thread::sleep(took * *hundredths / 100);
        let _ = child.kill();
        let _ = child.wait();
        let after = look(&root, Some(&keys));
        assert_eq!(after.2, before.2, "an earlier record row changed");
        if after.1 == count as i64 {
            cut_short += 1;
            assert_eq!(after.0, "needs-migrate");
            let again = migration(&root).output().unwrap();
            assert!(
                again.status.success(),
                "{}",
                String::from_utf8_lossy(&again.stderr)
            );
        } else {
            assert_eq!((after.0.as_str(), after.1), ("open", READER_VERSION));
        }
        let done = look(&root, Some(&keys));
        assert_eq!((done.0.as_str(), done.1), ("open", READER_VERSION));
        assert_eq!(done.2, before.2);
        // the whole guarantee once for a Brain the kill cut short early and once late
        if n == 0 || n == 5 {
            python(PROVE, &[root.to_str().unwrap(), &count.to_string()]);
        }
    }
    assert!(
        cut_short >= 2,
        "only {cut_short} kills fell before the commit of a {took:?} upgrade"
    );
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn from_the_schema_production_runs() {
    interrupted_from(3);
}

#[test]
fn from_the_schema_before_the_act_index() {
    interrupted_from(2);
}

#[test]
fn from_the_schema_test_ran_without_0006() {
    interrupted_from(5);
}
