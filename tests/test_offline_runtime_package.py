from __future__ import annotations

import hashlib
import importlib.util
import json
import pathlib
import tarfile

import pytest


ROOT = pathlib.Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location(
    "build_offline_runtime_package", ROOT / "tools" / "build_offline_runtime_package.py"
)
assert SPEC and SPEC.loader
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


def digest(path: pathlib.Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def put(path: pathlib.Path, words: str) -> pathlib.Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(words, encoding="utf-8")
    return path


def cargo_build(top: pathlib.Path) -> tuple[pathlib.Path, pathlib.Path]:
    """A build of ``mars`` linking ``linked``, with ``tested`` for its tests only."""
    packages = [
        {"id": name, "name": name, "version": "1.0.0", "license": "MIT", "source": source}
        for name, source in (("mars", None), ("linked", "registry"), ("tested", "registry"))
    ]
    nodes = [
        {
            "id": "mars",
            "deps": [
                {"pkg": "linked", "dep_kinds": [{"kind": None}]},
                {"pkg": "tested", "dep_kinds": [{"kind": "dev"}]},
            ],
        },
        {"id": "linked", "deps": []},
        {"id": "tested", "deps": []},
    ]
    metadata = put(
        top / "metadata.json", json.dumps({"packages": packages, "resolve": {"nodes": nodes}})
    )
    put(top / "src" / "index" / "linked-1.0.0" / "LICENSE-MIT", "the linked license")
    return metadata, top / "src"


def test_runtime_package_is_optional_complete_and_fetch_free(tmp_path):
    mars = put(tmp_path / "mars", "mars")
    runtime = put(tmp_path / "mentis-test", "mentis-test")
    metadata, sources = cargo_build(tmp_path)
    result = MODULE.build(
        output=tmp_path / "out",
        version="test.1",
        mars=mars,
        runtime=runtime,
        cargo_metadata=metadata,
        cargo_sources=sources,
        mars_revision="abc123",
    )
    package = pathlib.Path(result["package"])
    manifest = json.loads((package / "RUNTIME-PACKAGE.json").read_text())
    description = json.loads((package / "RUNTIME-CONTENTS.json").read_text())
    actual = {
        path.relative_to(package).as_posix()
        for path in package.rglob("*")
        if path.is_file() and path.name not in ("RUNTIME-PACKAGE.json", "RUNTIME-SHA256SUMS")
    }
    assert set(manifest["files"]) == actual
    assert all(digest(package / name) == expected for name, expected in manifest["files"].items())
    sums = (package / "RUNTIME-SHA256SUMS").read_bytes()
    assert b"\r" not in sums
    assert sums.decode().splitlines() == [
        f"{expected}  {name}" for name, expected in manifest["files"].items()
    ]
    assert description["optional"] is True
    assert description["core_package_dependency"] is False
    assert description["network_fetches"] == []
    assert "not a grant" in description["licensing"]["Mentis_and_MARS_project_code"]
    backend = json.loads((package / "etc" / "backends.json").read_text())["backends"][0]
    assert backend["id"] == "mentis-test"
    assert backend["command"] == ["/opt/mentis-runtime/bin/mentis-test"]
    assert backend["mcp_assembly"] == "trust"
    environment = (package / "etc" / "runtime.env").read_bytes()
    assert b"MENTIS_DISPATCH=rust\n" in environment
    index = json.loads((package / "share" / "licenses" / "rust" / "INDEX.json").read_text())
    assert [crate["crate"] for crate in index] == ["linked"]
    assert (package / "share/licenses/rust/linked-1.0.0/LICENSE-MIT").is_file()
    with tarfile.open(result["archive"]) as archive:
        names = archive.getnames()
    assert "mentis-runtime-offline-test.1/bin/mars" in names
    assert digest(pathlib.Path(result["archive"])) == result["archive_sha256"]


def test_runtime_package_refuses_a_crate_whose_sources_are_missing(tmp_path):
    metadata, _ = cargo_build(tmp_path)
    (tmp_path / "empty").mkdir()
    with pytest.raises(ValueError, match="linked-1.0.0"):
        MODULE.crate_licenses(metadata, tmp_path / "empty", tmp_path / "licenses")


def local_model_parts(top: pathlib.Path, license_layer: bool = True) -> dict[str, pathlib.Path]:
    put(top / "python" / "bin" / "python3.12", "python")
    put(top / "python" / "bin" / "python3.12-config", "config")
    put(
        top / "python" / "lib" / "python3.12" / "site-packages" / "thing-2.0.dist-info" / "METADATA",
        "Name: thing\nVersion: 2.0\nClassifier: License :: OSI Approved :: MIT License\n\n",
    )
    put(top / "python" / "lib" / "python3.12" / "__pycache__" / "x.pyc", "cached")
    put(top / "ollama" / "bin" / "ollama", "ollama")
    layers = [{"mediaType": "application/vnd.ollama.image.model", "digest": "sha256:aa"}]
    put(top / "models" / "blobs" / "sha256-aa", "weights")
    if license_layer:
        layers.append({"mediaType": "application/vnd.ollama.image.license", "digest": "sha256:bb"})
        put(top / "models" / "blobs" / "sha256-bb", "the model license")
    put(
        top / "models" / "manifests" / "registry.ollama.ai" / "library" / "tiny" / "1b",
        json.dumps({"layers": layers}),
    )
    return {"python": top / "python", "ollama": top / "ollama", "models": top / "models"}


def test_local_model_package_declares_what_it_carries(tmp_path):
    result = MODULE.build_local_model(
        output=tmp_path / "out",
        version="test.1",
        model="tiny:1b",
        ollama_version="v0",
        **local_model_parts(tmp_path),
    )
    assert "package" not in result, "a large package is not kept a second time unpacked"
    with tarfile.open(result["archive"]) as archive:
        root = "mentis-localmodel-offline-test.1/"

        def read(name: str) -> bytes:
            member = archive.extractfile(root + name)
            assert member is not None
            return member.read()

        names = archive.getnames()
        manifest = json.loads(read("LOCAL-MODEL-PACKAGE.json"))
        description = json.loads(read("LOCAL-MODEL-CONTENTS.json"))
        assert all(
            hashlib.sha256(read(name)).hexdigest() == expected
            for name, expected in manifest["files"].items()
        )
        assert read("share/licenses/MODEL-LICENSE.txt") == b"the model license"
        distributions = json.loads(read("share/licenses/PYTHON-DISTRIBUTIONS.json"))
        environment = read("etc/local-model.env")
    assert not any("__pycache__" in name for name in names)
    # Nothing here collides with the runtime package unpacked into the same directory.
    assert not any(name.startswith(root + "RUNTIME-") for name in names)
    assert distributions == [{"name": "thing", "version": "2.0", "license": "MIT License"}]
    assert b"MARS_LOCAL_PYTHON=/opt/mentis-runtime/python/bin/python3.12\n" in environment
    assert b"OLLAMA_NO_CLOUD=1\n" in environment
    assert description["optional"] is True
    assert description["network_fetches"] == []


def test_a_model_without_a_license_is_refused(tmp_path):
    with pytest.raises(ValueError, match="license"):
        MODULE.build_local_model(
            output=tmp_path / "out",
            version="test.1",
            model="tiny:1b",
            ollama_version="v0",
            **local_model_parts(tmp_path, license_layer=False),
        )
