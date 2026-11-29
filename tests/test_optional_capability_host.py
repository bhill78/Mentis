import base64
import io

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
