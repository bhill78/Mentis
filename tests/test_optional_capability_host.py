import base64
import io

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
