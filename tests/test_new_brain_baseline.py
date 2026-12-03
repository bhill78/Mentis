"""`mentis brain bootstrap` (Rust, no Python) writes what this library's setup writes."""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]


def test_the_rust_new_brain_baseline_is_this_librarys():
    done = subprocess.run(
        [sys.executable, "-B", str(REPO / "tools" / "rust" / "gen_new_brain_baseline.py"),
         "--check"], capture_output=True, text=True)
    assert done.returncode == 0, done.stderr
