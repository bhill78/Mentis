"""A release carries each platform's node binaries with their digests (RELEASE.json `nodes`), which a
linked node of another build downloads from the serving release (crates/mentis-server/src/mars/
node_update.rs). Only binaries of the release's own front and MARS commits are carried."""
import hashlib
import json
import pathlib
import sys

import pytest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tools" / "env"))
import mentis_env as me  # noqa: E402

FRONT = "a" * 40
MARS = "b" * 40


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


@pytest.fixture
def stage(tmp_path):
    top = tmp_path / "stage"
    (top / "bin").mkdir(parents=True)
    for name, data in {"mentis-server.exe": b"win server " + FRONT.encode(), "mars.exe": b"win mars",
                       "mentis-mcp.exe": b"win mcp", "mentis-launch.exe": b"launcher"}.items():
        (top / "bin" / name).write_bytes(data)
    return top


def linux_dir(tmp_path, *, commit=FRONT, mars=MARS, embeds=FRONT, name="linux"):
    folder = tmp_path / name
    folder.mkdir()
    (folder / "mentis-server").write_bytes(b"\x7fELF server \x00" + embeds.encode() + b"\x00")
    (folder / "mars").write_bytes(b"\x7fELF mars")
    (folder / "mentis-mcp").write_bytes(b"\x7fELF mcp")
    (folder / "PROVENANCE.json").write_text(json.dumps(
        {"commit": commit, "mars_commit": mars, "how": "cargo build --release on a linux node"}), "utf-8")
    return folder


def test_the_own_platform_is_the_releases_bin_and_another_is_copied_with_its_digests(stage, tmp_path):
    nodes = me.node_binaries(stage, FRONT, MARS, [f"linux-x86_64={linux_dir(tmp_path)}"])
    own = nodes["windows-x86_64"]
    assert own["dir"] == "bin" and own["commit"] == FRONT and own["mars_commit"] == MARS
    assert set(own["files"]) == {"mentis-server.exe", "mars.exe", "mentis-mcp.exe"}
    assert own["files"]["mars.exe"] == sha(b"win mars")
    linux = nodes["linux-x86_64"]
    assert linux["dir"] == "nodes/linux-x86_64" and linux["commit"] == FRONT
    assert set(linux["files"]) == {"mentis-server", "mars", "mentis-mcp"}
    for name, digest in linux["files"].items():
        assert me.sha_file(stage / "nodes" / "linux-x86_64" / name) == digest
    assert linux["files"]["mars"] == sha(b"\x7fELF mars")
    assert "PROVENANCE.json" not in linux["files"]


def test_optional_agy_adapter_is_packaged_and_hashed_on_both_platforms(stage, tmp_path):
    (stage / "bin" / "agy-adapter.exe").write_bytes(b"windows adapter")
    folder = linux_dir(tmp_path)
    (folder / "agy-adapter").write_bytes(b"linux adapter")
    nodes = me.node_binaries(stage, FRONT, MARS, [f"linux-x86_64={folder}"])
    assert nodes["windows-x86_64"]["files"]["agy-adapter.exe"] == sha(b"windows adapter")
    assert nodes["linux-x86_64"]["files"]["agy-adapter"] == sha(b"linux adapter")
    assert (stage / "nodes" / "linux-x86_64" / "agy-adapter").read_bytes() == b"linux adapter"
    assert me.components_of({"agy_adapter": {}})["agy_adapter"] == "mars"
    assert "agy_adapter" not in me.components_of({})


def test_gemini_adapter_packaging_and_digest(stage, tmp_path):
    (stage / "bin" / "mars-gemini-adapter.exe").write_bytes(b"windows gemini")
    folder = linux_dir(tmp_path)
    with pytest.raises(me.Refused, match="mars-gemini-adapter does not exist"):
        me.node_binaries(stage, FRONT, MARS, [f"linux-x86_64={folder}"])
    (folder / "mars-gemini-adapter").write_bytes(b"linux gemini")
    provenance = folder / "PROVENANCE.json"
    data = json.loads(provenance.read_text(encoding="utf-8"))
    data["gemini_adapter_sha256"] = sha(b"wrong")
    provenance.write_text(json.dumps(data), encoding="utf-8")
    with pytest.raises(me.Refused, match="Gemini adapter does not match"):
        me.node_binaries(stage, FRONT, MARS, [f"linux-x86_64={folder}"])
    data["gemini_adapter_sha256"] = sha(b"linux gemini")
    provenance.write_text(json.dumps(data), encoding="utf-8")
    nodes = me.node_binaries(stage, FRONT, MARS, [f"linux-x86_64={folder}"])
    assert nodes["windows-x86_64"]["files"]["mars-gemini-adapter.exe"] == sha(b"windows gemini")
    assert nodes["linux-x86_64"]["files"]["mars-gemini-adapter"] == sha(b"linux gemini")
    assert me.components_of({"gemini_adapter": {}})["gemini_adapter"] == "mars"
    manifest = tmp_path / "Cargo.toml"
    assert not me.has_gemini_adapter(manifest)
    manifest.write_text('[package]\nname = "mars-gemini-adapter"\n', encoding="utf-8")
    assert me.has_gemini_adapter(manifest)


def test_kimi_adapter_packaging_and_digest(stage, tmp_path):
    (stage / "bin" / "mars-kimi-adapter.exe").write_bytes(b"windows kimi")
    folder = linux_dir(tmp_path)
    with pytest.raises(me.Refused, match="mars-kimi-adapter does not exist"):
        me.node_binaries(stage, FRONT, MARS, [f"linux-x86_64={folder}"])
    (folder / "mars-kimi-adapter").write_bytes(b"linux kimi")
    provenance = folder / "PROVENANCE.json"
    data = json.loads(provenance.read_text(encoding="utf-8"))
    data["kimi_adapter_sha256"] = sha(b"wrong")
    provenance.write_text(json.dumps(data), encoding="utf-8")
    with pytest.raises(me.Refused, match="Kimi adapter does not match"):
        me.node_binaries(stage, FRONT, MARS, [f"linux-x86_64={folder}"])
    data["kimi_adapter_sha256"] = sha(b"linux kimi")
    provenance.write_text(json.dumps(data), encoding="utf-8")
    nodes = me.node_binaries(stage, FRONT, MARS, [f"linux-x86_64={folder}"])
    assert nodes["windows-x86_64"]["files"]["mars-kimi-adapter.exe"] == sha(b"windows kimi")
    assert nodes["linux-x86_64"]["files"]["mars-kimi-adapter"] == sha(b"linux kimi")
    assert me.components_of({"kimi_adapter": {}})["kimi_adapter"] == "mars"
    manifest = tmp_path / "Cargo.toml"
    assert not me.has_kimi_adapter(manifest)
    manifest.write_text('[package]\nname = "mars-kimi-adapter"\n', encoding="utf-8")
    assert not me.has_kimi_adapter(manifest)
    manifest.write_text('[package]\nname = "mars-kimi-adapter"\n[package.metadata.mentis-release]\ninclude = false\n', encoding="utf-8")
    assert not me.has_kimi_adapter(manifest)
    manifest.write_text('[package]\nname = "other"\n[package.metadata.mentis-release]\ninclude = true\n', encoding="utf-8")
    assert not me.has_kimi_adapter(manifest)
    manifest.write_text('[package]\nname = "mars-kimi-adapter"\n[package.metadata.mentis-release]\ninclude = true\n', encoding="utf-8")
    assert me.has_kimi_adapter(manifest)


def test_old_prototype_is_not_mistaken_for_distributable_adapter(tmp_path):
    manifest = tmp_path / "Cargo.toml"
    assert not me.has_agy_adapter(manifest)
    manifest.write_text('[package]\nname = "mars-agy-adapter-prototype"\n', encoding="utf-8")
    assert not me.has_agy_adapter(manifest)
    manifest.write_text('[package]\nname = "agy-adapter"\n', encoding="utf-8")
    assert me.has_agy_adapter(manifest)
    manifest.write_text('[package]\nname = "other"\n[[bin]]\nname = "agy-adapter"\n', encoding="utf-8")
    assert me.has_agy_adapter(manifest)


def test_node_package_cannot_omit_an_adapter_present_in_the_release(stage, tmp_path):
    (stage / "bin" / "agy-adapter.exe").write_bytes(b"windows adapter")
    folder = linux_dir(tmp_path)
    with pytest.raises(me.Refused, match="agy-adapter does not exist"):
        me.node_binaries(stage, FRONT, MARS, [f"linux-x86_64={folder}"])


def test_stated_adapter_digest_is_checked_before_packaging(stage, tmp_path):
    folder = linux_dir(tmp_path)
    (folder / "agy-adapter").write_bytes(b"adapter")
    provenance = folder / "PROVENANCE.json"
    data = json.loads(provenance.read_text(encoding="utf-8"))
    data["agy_adapter_sha256"] = sha(b"wrong")
    provenance.write_text(json.dumps(data), encoding="utf-8")
    with pytest.raises(me.Refused, match="does not match its stated SHA-256"):
        me.node_binaries(stage, FRONT, MARS, [f"linux-x86_64={folder}"])
    data["agy_adapter_sha256"] = sha(b"adapter")
    provenance.write_text(json.dumps(data), encoding="utf-8")
    nodes = me.node_binaries(stage, FRONT, MARS, [f"linux-x86_64={folder}"])
    assert nodes["linux-x86_64"]["files"]["agy-adapter"] == sha(b"adapter")


def test_stated_adapter_digest_is_checked_again_after_copy(stage, tmp_path, monkeypatch):
    folder = linux_dir(tmp_path)
    (folder / "agy-adapter").write_bytes(b"adapter")
    provenance = folder / "PROVENANCE.json"
    data = json.loads(provenance.read_text(encoding="utf-8"))
    data["agy_adapter_sha256"] = sha(b"adapter")
    provenance.write_text(json.dumps(data), encoding="utf-8")
    copy = me.shutil.copy2
    def changed_copy(source, target):
        result = copy(source, target)
        if pathlib.Path(target).name == "agy-adapter":
            pathlib.Path(target).write_bytes(b"changed")
        return result
    monkeypatch.setattr(me.shutil, "copy2", changed_copy)
    with pytest.raises(me.Refused, match="copied Agy adapter does not match"):
        me.node_binaries(stage, FRONT, MARS, [f"linux-x86_64={folder}"])


@pytest.mark.parametrize("kw, words", [
    ({"commit": "c" * 40}, "says commit"),
    ({"mars": "d" * 40}, "says MARS"),
    ({"embeds": "e" * 40}, "does not embed"),
])
def test_binaries_of_another_commit_than_the_releases_are_refused(stage, tmp_path, kw, words):
    with pytest.raises(me.Refused) as refused:
        me.node_binaries(stage, FRONT, MARS, [f"linux-x86_64={linux_dir(tmp_path, **kw)}"])
    assert words in str(refused.value)
    assert not (stage / "nodes").exists()


@pytest.mark.parametrize("spec", ["linux-x86_64", "=/x", "Linux X=/x", "windows-x86_64=/x"])
def test_a_node_from_that_is_not_another_platform_and_a_folder_is_refused(stage, spec):
    with pytest.raises(me.Refused):
        me.node_binaries(stage, FRONT, MARS, [spec])


def test_a_folder_without_its_provenance_or_server_is_refused(stage, tmp_path):
    folder = linux_dir(tmp_path)
    (folder / "PROVENANCE.json").unlink()
    with pytest.raises(me.Refused, match="PROVENANCE.json does not exist"):
        me.node_binaries(stage, FRONT, MARS, [f"linux-x86_64={folder}"])


def test_a_front_without_a_recorded_commit_carries_no_node_binaries(stage, tmp_path):
    assert me.node_binaries(stage, None, MARS, []) == {}
    with pytest.raises(me.Refused, match="source commit"):
        me.node_binaries(stage, None, MARS, [f"linux-x86_64={linux_dir(tmp_path)}"])


def test_the_base_releases_binaries_are_carried_only_when_they_are_of_the_same_commits_and_intact(
        stage, tmp_path):
    base = tmp_path / "base"
    (base / "bin").mkdir(parents=True)
    for name, data in {"mentis-server.exe": b"s", "mars.exe": b"m"}.items():
        (base / "bin" / name).write_bytes(data)
    base_doc = {"id": "r-base", "nodes": me.node_binaries(
        base, FRONT, MARS, [f"linux-x86_64={linux_dir(tmp_path)}"])}
    carried = me.node_binaries(stage, FRONT, MARS, [], base, base_doc)
    assert carried["linux-x86_64"]["files"] == base_doc["nodes"]["linux-x86_64"]["files"]
    assert carried["linux-x86_64"]["how"].startswith("carried from r-base")
    assert (stage / "nodes" / "linux-x86_64" / "mentis-server").is_file()
    # The own platform is always this release's bin/, never the base's.
    assert carried["windows-x86_64"]["files"]["mars.exe"] == sha(b"win mars")

    for front, mars in (("f" * 40, MARS), (FRONT, "f" * 40)):
        fresh = tmp_path / f"stage-{front[0]}{mars[0]}"
        (fresh / "bin").mkdir(parents=True)
        (fresh / "bin" / "mentis-server.exe").write_bytes(b"x")
        assert "linux-x86_64" not in me.node_binaries(fresh, front, mars, [], base, base_doc)
    # A base whose files no longer match their digests is not carried.
    (base / "nodes" / "linux-x86_64" / "mars").write_bytes(b"changed")
    fresh = tmp_path / "stage-changed"
    (fresh / "bin").mkdir(parents=True)
    (fresh / "bin" / "mentis-server.exe").write_bytes(b"x")
    assert "linux-x86_64" not in me.node_binaries(fresh, FRONT, MARS, [], base, base_doc)


def test_the_build_command_takes_node_from_and_records_nodes_in_the_manifest():
    import inspect
    source = inspect.getsource(me.cmd_build)
    assert "node_binaries(" in source and '"nodes": nodes' in source
    parser_source = inspect.getsource(me.main) if hasattr(me, "main") else ""
    assert "--node-from" in (parser_source or inspect.getsource(me))
