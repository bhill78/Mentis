"""R1's tests. They run on the fixtures in `docs/rust/R1-acceptance.md`, named by env
MENTIS_R1_FIXTURES.

Without it this directory's tests aren't collected, apart from the ones that need no fixture, so a
general `pytest` elsewhere isn't affected. A row is never passed that way: its command then runs 0
tests, which pytest exits 5 for and which isn't the row's count. Once it is set, a missing or
mismatched fixture fails: nothing here skips.
"""

from __future__ import annotations

import json
import os
import pathlib
import subprocess

import pytest

from tools.r1 import common, copy_brain

# Two workers (`-n 2`, the acceptance run) must not share R1's ports. Set before any test module reads
# `MENTIS_R1_PORTS`; a serial run, or one that chose its own ports, is untouched. Both workers move, so
# neither collides with a file that uses PY-ALONE's own default port.
_WORKER = os.environ.get("PYTEST_XDIST_WORKER", "")
if _WORKER.startswith("gw") and not os.environ.get("MENTIS_R1_PORTS"):
    os.environ["MENTIS_R1_PORTS"] = str(9200 + 20 * int(_WORKER[2:]))

NEED_NO_FIXTURE = {"test_fixture_tools.py", "test_permission_matrix.py"}

if os.environ.get("MENTIS_R1_FIXTURES"):
    collect_ignore: list[str] = []
else:
    collect_ignore = [p.name for p in pathlib.Path(__file__).parent.glob("test_*.py")
                      if p.name not in NEED_NO_FIXTURE]

SEED_IDENTITY = common.EVIDENCE / "brain-seed-identity.json"
COPY_MANIFEST = common.EVIDENCE / "brain-copy-manifest.json"


def build_seed(dest: pathlib.Path) -> dict:
    """BRAIN-SEED, as the document's command builds it. Returns what it says it built."""
    done = subprocess.run(
        [str(common.venv_python()), str(common.HERE / "seed_brain.py"), str(dest)],
        capture_output=True, text=True, encoding="utf-8",
        env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1", "PYTHONIOENCODING": "utf-8"})
    assert done.returncode == 0, done.stderr
    return json.loads(done.stdout)


@pytest.fixture(scope="module")
def brain_seed(tmp_path_factory) -> pathlib.Path:
    """A new BRAIN-SEED, per module, which must be what the manifest says, then brought to this
    commit's schema. PY_COMMIT writes it at schema 2; this commit reads 5
    (`0003-operational-act-index`, `0004-entry-fts` and corrective `0005-entry-fts-plan`
    are compatible, `min_reader` 2, so PY-ALONE
    still opens it). Migrated
    once here, every copy of it -- PAIR's, PY-ALONE's and those a test's own Python opens -- starts
    from one record at one position, rather than PAIR's alone gaining the migration's act."""
    dest = tmp_path_factory.mktemp("seed") / "brain"
    got = build_seed(dest)
    assert got == json.loads(SEED_IDENTITY.read_text(encoding="utf-8"))
    common.current_schema(dest)
    return dest


@pytest.fixture
def brain_copy(tmp_path) -> pathlib.Path:
    """A fresh BRAIN-COPY, checked against its manifest (a mismatch raises, and fails), then
    brought to this commit's schema."""
    dest = copy_brain.fresh(tmp_path / "brain", common.master_dir(), COPY_MANIFEST)
    common.current_schema(dest)
    return dest


@pytest.fixture(scope="module")
def pristine_brain_copy(tmp_path_factory) -> pathlib.Path:
    """One full BRAIN-COPY for a module whose cases preserve it or measure later changes."""
    dest = copy_brain.fresh(
        tmp_path_factory.mktemp("brain-copy") / "brain", common.master_dir(), COPY_MANIFEST)
    common.current_schema(dest)
    return dest


@pytest.fixture
def brain_database_copy(tmp_path) -> pathlib.Path:
    """BRAIN-COPY's representative database without its 3.2 GB artifact payload."""
    dest = copy_brain.fresh_database(tmp_path / "brain", common.master_dir(), COPY_MANIFEST)
    common.current_schema(dest)
    return dest
