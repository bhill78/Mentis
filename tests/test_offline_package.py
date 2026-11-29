from __future__ import annotations

import hashlib
import importlib.util
import json
import pathlib
import tarfile


ROOT = pathlib.Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location(
    "build_offline_package", ROOT / "tools" / "build_offline_package.py"
)
assert SPEC and SPEC.loader
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


def digest(path: pathlib.Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def test_transfer_package_is_complete_and_every_installed_byte_is_named(tmp_path):
    target = tmp_path / "target"
    fluid = tmp_path / "fluid"
    target.mkdir()
    fluid.mkdir()
    for name in MODULE.BINARIES:
        path = target / name
        path.write_bytes(name.encode())
        path.chmod(0o755)
    (fluid / "index.html").write_text("offline", encoding="utf-8")
    route = tmp_path / "routes.json"
    route.write_text('{"format":1,"routes":[]}', encoding="utf-8")

    result = MODULE.build(
        output=tmp_path / "out",
        version="test.1",
        target=target,
        fluid=fluid,
        route_table=route,
    )
    package = pathlib.Path(result["package"])
    manifest = json.loads((package / "MENTIS-PACKAGE.json").read_text())
    description = json.loads((package / "OFFLINE-CONTENTS.json").read_text())
    actual = {
        path.relative_to(package).as_posix()
        for path in package.rglob("*")
        if path.is_file() and path.name != "MENTIS-PACKAGE.json"
    }
    assert set(manifest["files"]) == actual
    assert all(digest(package / name) == expected for name, expected in manifest["files"].items())
    assert description["install_or_update_network_fetches"] == []
    assert description["not_included"]

    archive = pathlib.Path(result["archive"])
    with tarfile.open(archive, "r:gz") as packed:
        members = {member.name for member in packed.getmembers() if member.isfile()}
    assert f"{package.name}/MENTIS-PACKAGE.json" in members
    assert f"{package.name}/bin/mentis" in members
    assert pathlib.Path(result["checksum"]).read_text().startswith(digest(archive))
