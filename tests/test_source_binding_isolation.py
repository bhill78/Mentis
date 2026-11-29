"""SOURCE BINDINGS ARE PER INSTANCE (server readiness, closeout item 4).

Bindings are mutable machine-local configuration keyed by the Brain's durable id, and a copy of a
Brain keeps that id. With one per-user default file, a copy, a test Brain or a second server under
the same account read and changed its original's folder bindings (observed: the test suite had
written 823 pytest bindings into DAY-TO-DAY's own file on Windows, and 68 into the Linux user's).
Now the default is the file beside the Brain served; an environment can still name its own; the
legacy per-user file is only read to say what is there, and copied only on the owner's request."""
from __future__ import annotations

import json
import os
import shutil

import pytest

from mentis import api
from mentis.sources import bindings
from mentis.sources import git as src_git
from mentis.web import _State, fixture


@pytest.fixture
def home(tmp_path, monkeypatch):
    """The per-user location (LOCALAPPDATA / ~) moved into the test's own folder, no override."""
    h = tmp_path / "user-home"
    h.mkdir()
    monkeypatch.setenv("LOCALAPPDATA", str(h))
    monkeypatch.setenv("HOME", str(h))
    monkeypatch.setenv("USERPROFILE", str(h))
    monkeypatch.delenv(bindings.BINDINGS_ENV, raising=False)
    monkeypatch.delenv("MENTIS_SOURCE_CACHE", raising=False)
    return h


def _instance(tmp_path, name):
    root = tmp_path / name / "brain"
    root.parent.mkdir(parents=True)
    fixture.build(str(root))
    st = _State(str(root), str(tmp_path / name / "ws"))
    actor = st.cv.resolve_participant("@Ada")
    made = api.sources(st.corpus).declare("Local", declarer=actor)
    folder = tmp_path / name / "folder"
    folder.mkdir()
    return st, made["collection"], folder


def _close(*states):
    for st in states:
        st.agents.close()
        st.corpus.close()


def test_two_instances_under_one_account_keep_separate_bindings(tmp_path, home):
    a, col_a, folder_a = _instance(tmp_path, "a")
    b, col_b, folder_b = _instance(tmp_path, "b")
    try:
        bindings.bind(a.corpus, col_a, str(folder_a))
        assert bindings.binding(a.corpus, col_a)["root"] == os.path.realpath(folder_a)
        assert bindings.binding(b.corpus, col_b) is None            # b sees nothing of a's
        assert bindings.store_path(a.corpus) == a.corpus.root + bindings.SUFFIX
        assert os.path.exists(a.corpus.root + bindings.SUFFIX)
        assert not os.path.exists(b.corpus.root + bindings.SUFFIX)  # b's never written
        assert not os.path.exists(bindings.legacy_path())          # the per-user file never
        assert not os.listdir(home)                                 # nothing per-user at all
    finally:
        _close(a, b)


def test_a_copy_of_a_brain_does_not_inherit_its_originals_bindings(tmp_path, home):
    a, col, folder = _instance(tmp_path, "orig")
    try:
        bindings.bind(a.corpus, col, str(folder))
    finally:
        _close(a)
    copy_root = tmp_path / "copy" / "brain"
    copy_root.parent.mkdir()
    shutil.copytree(tmp_path / "orig" / "brain", copy_root)
    c = _State(str(copy_root), str(tmp_path / "copy" / "ws"))
    try:
        assert c.corpus.corpus_id                                   # same durable id ...
        assert bindings.binding(c.corpus, col) is None              # ... yet nothing bound here
        elsewhere = tmp_path / "copy-folder"
        elsewhere.mkdir()
        bindings.bind(c.corpus, col, str(elsewhere))                # binding the copy ...
        orig = json.load(open(str(tmp_path / "orig" / "brain") + bindings.SUFFIX))
        assert orig[c.corpus.corpus_id][col]["root"] == os.path.realpath(folder)  # ... leaves the original's
    finally:
        _close(c)


def test_an_environment_that_names_its_file_keeps_using_it(tmp_path, home, monkeypatch):
    named = tmp_path / "env" / "source-bindings.json"
    monkeypatch.setenv(bindings.BINDINGS_ENV, str(named))
    a, col, folder = _instance(tmp_path, "a")
    try:
        bindings.bind(a.corpus, col, str(folder))
        assert bindings.store_path(a.corpus) == str(named)
        assert json.load(open(named))[a.corpus.corpus_id][col]["root"] == os.path.realpath(folder)
        assert not os.path.exists(a.corpus.root + bindings.SUFFIX)
        assert bindings.legacy_entries(a.corpus) == {}              # an environment's own choice
    finally:
        _close(a)


def test_legacy_bindings_are_reported_not_used_and_adopted_only_when_asked(tmp_path, home):
    a, col, folder = _instance(tmp_path, "a")
    try:
        legacy = bindings.legacy_path()
        os.makedirs(os.path.dirname(legacy))
        entry = {"root": os.path.realpath(folder), "binding": "bnd-legacy00001",
                 "bound_at": 1.0, "bound_by": "earlier"}
        with open(legacy, "w") as fh:
            json.dump({a.corpus.corpus_id: {col: entry}, "someone-else": {"x": {"root": "/y"}}}, fh)
        before = open(legacy, "rb").read()
        # not silently used, not silently discarded: reported
        assert bindings.binding(a.corpus, col) is None
        assert set(bindings.legacy_entries(a.corpus)) == {col}
        out = bindings.adopt_legacy(a.corpus, adopted_by="owner")
        assert out["adopted"] == [col] and out["already_bound"] == []
        got = bindings.binding(a.corpus, col)
        assert got["binding"] == "bnd-legacy00001" and got["root"] == entry["root"]
        assert got["adopted_from"] == legacy
        assert open(legacy, "rb").read() == before                  # the legacy file is untouched
        assert bindings.legacy_entries(a.corpus) == {}              # own file exists now
        again = bindings.adopt_legacy(a.corpus)                     # idempotent, keeps own
        assert again["adopted"] == [] and again["already_bound"] == [col]
    finally:
        _close(a)


def test_unbinding_writes_only_this_instances_file(tmp_path, home):
    a, col_a, folder_a = _instance(tmp_path, "a")
    b, col_b, folder_b = _instance(tmp_path, "b")
    try:
        bindings.bind(a.corpus, col_a, str(folder_a))
        bindings.bind(b.corpus, col_b, str(folder_b))
        bindings.unbind(a.corpus, col_a, written_by="t")
        assert bindings.binding(a.corpus, col_a) is None
        assert bindings.unbound(a.corpus, col_a)["unbound_by"] == "t"
        assert bindings.binding(b.corpus, col_b)["root"] == os.path.realpath(folder_b)
        assert bindings.unbound(b.corpus, col_b) is None
    finally:
        _close(a, b)


def test_the_mirror_cache_is_the_instances_too(tmp_path, home):
    a, _, _ = _instance(tmp_path, "a")
    b, _, _ = _instance(tmp_path, "b")
    try:
        assert src_git.source_cache(a.corpus) == a.corpus.root + ".source-cache"
        assert src_git.source_cache(a.corpus) != src_git.source_cache(b.corpus)
    finally:
        _close(a, b)


def test_status_and_adopt_from_the_command_line(tmp_path, home, capsys):
    a, col, folder = _instance(tmp_path, "a")
    root = a.corpus.root
    legacy = bindings.legacy_path()
    os.makedirs(os.path.dirname(legacy))
    with open(legacy, "w") as fh:
        json.dump({a.corpus.corpus_id: {col: {"root": os.path.realpath(folder),
                                              "binding": "bnd-x"}}}, fh)
    _close(a)
    assert bindings.main(["status", "--brain", root]) == 0
    s = json.loads(capsys.readouterr().out)
    assert s["file"] == root + bindings.SUFFIX and s["legacy_not_adopted"] == [col] and s["bound"] == []
    assert bindings.main(["adopt-legacy", "--brain", root]) == 0
    assert json.loads(capsys.readouterr().out)["adopted"] == [col]
