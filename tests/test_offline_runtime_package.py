from __future__ import annotations

import hashlib
import importlib.util
import json
import pathlib


ROOT = pathlib.Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location(
    "build_offline_runtime_package", ROOT / "tools" / "build_offline_runtime_package.py"
)
assert SPEC and SPEC.loader
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


def digest(path: pathlib.Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def test_runtime_package_is_optional_complete_and_fetch_free(tmp_path):
    mars = tmp_path / "mars"
    runtime = tmp_path / "mentis-test"
    notices = tmp_path / "notices"
    for path in (mars, runtime):
        path.write_bytes(path.name.encode())
        path.chmod(0o755)
    notices.write_text("license notices", encoding="utf-8")
    result = MODULE.build(
        output=tmp_path / "out",
        version="test.1",
        mars=mars,
        runtime=runtime,
        notices=notices,
        mars_revision="abc123",
    )
    package = pathlib.Path(result["package"])
    manifest = json.loads((package / "RUNTIME-PACKAGE.json").read_text())
    description = json.loads((package / "RUNTIME-CONTENTS.json").read_text())
    actual = {
        path.relative_to(package).as_posix()
        for path in package.rglob("*")
        if path.is_file() and path.name != "RUNTIME-PACKAGE.json"
    }
    assert set(manifest["files"]) == actual
    assert all(digest(package / name) == expected for name, expected in manifest["files"].items())
    assert description["optional"] is True
    assert description["core_package_dependency"] is False
    assert description["network_fetches"] == []
    assert "not a grant" in description["licensing"]["Mentis_and_MARS_project_code"]
    backend = json.loads((package / "etc" / "backends.json").read_text())["backends"][0]
    assert backend["id"] == "mentis-test"
    assert backend["command"] == ["/opt/mentis-runtime/bin/mentis-test"]
