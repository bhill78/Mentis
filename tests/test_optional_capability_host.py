import base64
import io
import sqlite3
import subprocess

import pytest

from mentis import capability_host as host


def request(data=b"%PDF-1.4\nnot really a PDF"):
    return {"version": 1, "capability": "pdf-text",
            "data_base64": base64.b64encode(data).decode("ascii")}


def test_unknown_capability_is_cleanly_unavailable():
    got = host.run({"version": 1, "capability": "ocr", "data_base64": ""})
    assert got["state"] == "unavailable" and got["capability"] == "ocr"


def test_pdf_request_shape_and_size_are_bounded_before_extraction():
    assert host.run({"version": 1, "capability": "pdf-text"})["state"] == "protocol-error"
    bad = request()
    bad["data_base64"] = "***"
    assert host.run(bad)["state"] == "protocol-error"


def test_the_host_uses_the_pinned_pdf_extractor_and_exact_map():
    from pypdf import PdfWriter
    out = io.BytesIO()
    writer = PdfWriter()
    writer.add_blank_page(width=72, height=72)
    writer.write(out)
    got = host.run(request(out.getvalue()))
    assert got["state"] == "available"
    assert got["name"] == "pdf-text" and got["locator_scheme"] == "pdf-page/1"
    assert got["status"] == "empty: no text layer"
    assert got["text"] == ""
    assert got["map"] == [{"start": 0, "end": 0,
                           "loc": {"page": 1, "char_start": 0, "char_end": 0}}]


@pytest.mark.parametrize("connector", ["web", "rss-atom", "web-search"])
def test_web_source_survey_protocol_is_strict_and_declares_requirements(connector,
                                                                         monkeypatch):
    if connector == "web":
        from mentis.sources import webpages as implementation
        options = {"urls": ["https://example.test/"]}
    else:
        from mentis.sources import feeds
        implementation = feeds.RSS if connector == "rss-atom" else feeds.SEARCH
        options = ({"feeds": ["https://example.test/feed"]}
                   if connector == "rss-atom" else {"queries": ["orchards"]})

    def survey(corpus, scope, *, keep, capture):
        assert corpus is None and keep is False and capture is True
        return {"observations": [], "withheld": {}, "visible": [],
                "refused": [], "unexamined": [], "read": [],
                "spent": {"fetches": 0, "bytes": 0}}

    monkeypatch.setattr(implementation, "_survey", survey)
    request = {"version": 1, "capability": "source-web-survey",
               "connector": connector,
               "scope": {"include": ["*"], "exclude": [],
                         "options": options}}
    got = host.run(request)
    assert got["state"] == "available" and got["outcome"] == "survey"
    assert got["connector"] == connector and got["survey"]["observations"] == []
    assert got["requirements"]["runtime"].startswith("Python 3.12")
    assert got["requirements"]["licenses"]
    malformed = dict(request, extra=True)
    assert host.run(malformed)["state"] == "protocol-error"


def test_web_source_check_checks_options_without_a_fetch(monkeypatch):
    from mentis.sources import fetch

    def unreachable(*args, **kwargs):
        raise AssertionError("a check fetched")

    monkeypatch.setattr(fetch, "get", unreachable)

    def check(options, base=None, connector_check=True, connector="rss-atom"):
        return host.run({"version": 1, "capability": "source-web-check",
                         "connector": connector, "options": options,
                         "base": base, "connector_check": connector_check})

    got = check({"feeds": ["https://example.test/feed"]})
    assert got["outcome"] == "checked"
    assert got["options"] == {"feeds": ["https://example.test/feed"],
                              "since": ""}
    merged = check({"since": "2026-11-15"}, base=got["options"])
    assert merged["options"]["since"] == "2026-11-15"
    assert merged["options"]["feeds"] == got["options"]["feeds"]
    assert check({"bogus": 1})["stage"] == "fields"
    assert check({"feeds": []})["stage"] == "connector"
    assert check({"feeds": []}, connector_check=False)["options"] is None
    assert check({}, connector="filesystem")["state"] == "unavailable"
    assert host.run({"version": 1, "capability": "source-web-check"})[
        "state"] == "protocol-error"


def test_local_git_survey_is_brainless_and_returns_exact_custody(tmp_path):
    repo = tmp_path / "repo"
    repo.mkdir()
    subprocess.run(["git", "init", "-q", "-b", "main", str(repo)], check=True)
    subprocess.run(["git", "-C", str(repo), "config", "user.name", "Fixture"], check=True)
    subprocess.run(["git", "-C", str(repo), "config", "user.email", "fixture@example.test"], check=True)
    (repo / "note.txt").write_text("from git\n", encoding="utf-8")
    subprocess.run(["git", "-C", str(repo), "add", "note.txt"], check=True)
    subprocess.run(["git", "-C", str(repo), "commit", "-qm", "fixture"], check=True)
    got = host.run({
        "version": 1, "capability": "source-local-survey", "connector": "git",
        "root": str(repo),
        "scope": {"include": ["*"], "exclude": [],
                  "options": {"ref": "main", "commits": 0}},
    })
    assert got["state"] == "available" and got["outcome"] == "survey"
    note = next(o for o in got["survey"]["observations"] if o["object"] == "note.txt")
    assert base64.b64decode(note["data_base64"], validate=True) == b"from git\n"
    assert got["requirements"]["dependencies"]["git"]
    checked = host.run({"version": 1, "capability": "source-git-check",
                        "root": str(repo)})
    assert checked["state"] == "available" and checked["outcome"] == "checked"


def test_local_sqlite_survey_captures_rows_without_a_brain(tmp_path):
    path = tmp_path / "shop.sqlite"
    with sqlite3.connect(path) as db:
        db.execute("create table items(id integer primary key, name text)")
        db.execute("insert into items values(1, 'apple')")
    got = host.run({
        "version": 1, "capability": "source-local-survey", "connector": "sqlite",
        "root": str(path),
        "scope": {"include": ["*"], "exclude": [], "options": {"tables": {}}},
    })
    assert got["state"] == "available" and got["outcome"] == "survey"
    rows = got["survey"]["observations"]
    assert any(o["native"]["kind"] == "schema" for o in rows)
    row = next(o for o in rows if o["native"]["kind"] == "row")
    assert b'"apple"' in base64.b64decode(row["data_base64"], validate=True)
    assert got["survey"]["metadata"]["can_confirm"] is True
