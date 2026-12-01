"""`mentis brain create` (Rust, no Python) declares what this library declares in a new Brain."""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]


def test_the_rust_new_brain_vocabulary_is_this_librarys():
    done = subprocess.run(
        [sys.executable, "-B", str(REPO / "tools" / "rust" / "gen_new_brain_vocabulary.py"),
         "--check"], capture_output=True, text=True)
    assert done.returncode == 0, done.stderr
