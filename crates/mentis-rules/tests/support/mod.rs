//! A changed BRAIN-SEED, and Python's answers on it. `crates/mentis-ops/tests` uses this too.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

/// R1's fixtures. These tests fail without them: nothing here skips.
pub fn fixtures() -> PathBuf {
    PathBuf::from(
        std::env::var("MENTIS_R1_FIXTURES").expect("MENTIS_R1_FIXTURES names R1's fixtures"),
    )
}

/// The oracle's interpreter: `MENTIS_PARITY_PYTHON` when set, else the fixtures' venv
/// (`venv/Scripts/python.exe` on Windows, `venv/bin/python` elsewhere).
pub fn parity_python() -> PathBuf {
    if let Some(named) = std::env::var_os("MENTIS_PARITY_PYTHON") {
        return PathBuf::from(named);
    }
    let venv = fixtures().join("venv");
    if cfg!(windows) {
        venv.join("Scripts").join("python.exe")
    } else {
        venv.join("bin").join("python")
    }
}

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// The test environment's Python, with this clone's `mentis` importable.
pub fn python() -> Command {
    let exe = parity_python();
    assert!(exe.is_file(), "no test environment at {}", exe.display());
    let mut command = Command::new(exe);
    // Part C can compare its Rust commit with the exact, exported part B Python commit
    // without merging either branch. This changes only the test oracle's import root;
    // scripts, fixture Brains and build output still belong to this work's checkout.
    let imports = std::env::var_os("MENTIS_DECISION_PYTHON_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(repo_root);
    assert!(
        imports.join("mentis").is_dir(),
        "no Python oracle at {}",
        imports.display()
    );
    command
        .current_dir(repo_root())
        .env("PYTHONPATH", imports)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8");
    command
}

fn run(command: &mut Command) -> String {
    let done = command.output().expect("Python starts");
    assert!(
        done.status.success(),
        "Python failed: {}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).expect("Python's output is UTF-8")
}

/// This side's script: its path, from either crate's tests.
pub fn side(arg: &str, brain: &Path) -> String {
    let script = repo_root()
        .join("crates")
        .join("mentis-rules")
        .join("tests")
        .join("support")
        .join("python_side.py");
    run(python().arg(script).arg(arg).arg(brain))
}

fn copy_dir_writable(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir_writable(&from, &to);
        } else {
            std::fs::copy(&from, &to).unwrap();
            let mut perms = std::fs::metadata(&to).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            std::fs::set_permissions(&to, perms).unwrap();
        }
    }
}

fn prepared_seed_template() -> &'static Path {
    static TEMPLATE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    TEMPLATE.get_or_init(|| {
        let helper = repo_root()
            .join("crates")
            .join("mentis-record")
            .join("tests")
            .join("support")
            .join("prepared_brain.py");
        let out = run(python()
            .env("CARGO_TARGET_TMPDIR", env!("CARGO_TARGET_TMPDIR"))
            .arg(helper)
            .args(["seed", "--template-only"]));
        let path = PathBuf::from(out.lines().last().expect("prepared_brain prints path").trim());
        assert!(
            path.join("corpus.db").is_file(),
            "no prepared BRAIN-SEED at {}",
            path.display()
        );
        path
    })
}

/// BRAIN-SEED at `dest`, as `seed_brain.py` builds it, and its identity checked by that script;
/// then brought to this clone's schema by this clone's `mentis.migrate` (0002-erasure raises
/// `min_reader`, and this build's ledger names it). Prepared once per `(seed inputs, migrations)`
/// key and copied into an isolated mutable directory per test.
pub fn seed(dest: &Path) {
    let _ = std::fs::remove_dir_all(dest);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    copy_dir_writable(prepared_seed_template(), dest);
}

/// A new scratch directory holding a BRAIN-SEED with the changes written.
pub fn changed_seed(target_tmp: &Path, name: &str) -> PathBuf {
    let dest = target_tmp
        .join(format!("{name}-{}", std::process::id()))
        .join("brain");
    seed(&dest);
    side("change", &dest);
    dest
}
