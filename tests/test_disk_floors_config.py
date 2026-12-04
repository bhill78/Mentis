"""Test and acceptance tooling cannot fill the production disk (opsmech item 1, 2026-12-04).

DAY-TO-DAY's reads failed with "database or disk is full" when a front-tier run filled C:
(2026-12-03 04:56) and again on 2026-12-04 13:51. The floors live in the release tool's
configuration, not in each script: tools/acceptance/final_head.ps1 (and the builders' R11
wrapper) read `resources.disk_floors` from tools/env/environments.json.
"""

from __future__ import annotations

import json
import pathlib
import re

ROOT = pathlib.Path(__file__).resolve().parents[1]


def test_environments_file_sets_the_production_disk_floor():
    doc = json.loads((ROOT / "tools" / "env" / "environments.json").read_text("utf-8"))
    floors = doc["resources"]["disk_floors"]
    prod = next(e for e in doc["environments"].values() if e["role"] == "production")
    drive = prod["brain"][0].upper()
    f = floors[drive]
    assert 0 < f["stop_gb"] < f["start_gb"]


def test_front_step_reads_its_floors_from_the_configuration():
    text = (ROOT / "tools" / "acceptance" / "final_head.ps1").read_text("utf-8")
    front = text[text.index("function Front"):]
    front = front[:front.index("\nfunction ", 1) if "\nfunction " in front[1:] else len(front)]
    assert "resources.disk_floors" in front
    assert not re.search(r"\$(needGb|floorGb)\s*=\s*\d", front), "a hardcoded floor in the front step"
