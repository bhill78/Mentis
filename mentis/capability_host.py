"""Optional, isolated capabilities used by the Rust core.

This is not a second Mentis server and it owns no Brain.  One process reads
one JSON request from stdin, writes one JSON answer to stdout, and exits.  A
package may omit this module (and Python itself); the Rust caller then reports
only the requested capability unavailable.

Protocol version 1 currently has one capability, ``pdf-text``.  Its output is
the existing pinned Sources extractor's exact representation and origin map.
The host never chooses an extractor, writes derived state, or reads a path
named by the request.
"""
from __future__ import annotations

import base64
import json
import sys

VERSION = 1
PDF_BYTES_MOST = 25 * 1024 * 1024       # mentis.spine.held.MAX_BYTES


def _answer(**fields) -> dict:
    return {"version": VERSION, **fields}


def _unavailable(capability, why) -> dict:
    return _answer(capability=capability, state="unavailable", why=str(why)[:1000])


def _pdf_available(extractor, *, text, spans, status) -> dict:
    return _answer(
        capability="pdf-text", state="available", extractor_id=extractor.id,
        name=extractor.name, extractor_version=extractor.version,
        options=extractor.options, deps=extractor.all_deps,
        locator_scheme=extractor.locator_scheme, status=status,
        text=text, map=spans,
    )


def run(request) -> dict:
    """Answer one decoded request.  Every caller error is a protocol error;
    absence or mismatch of the optional library is clean unavailability."""
    if not isinstance(request, dict) or request.get("version") != VERSION:
        return _answer(capability=None, state="protocol-error",
                       why="a request is a version 1 JSON object")
    capability = request.get("capability")
    if capability != "pdf-text":
        return _unavailable(capability, "this optional host does not provide that capability")
    if set(request) != {"version", "capability", "data_base64"}:
        return _answer(capability=capability, state="protocol-error",
                       why="pdf-text takes exactly data_base64")
    encoded = request.get("data_base64")
    if not isinstance(encoded, str) or len(encoded) > ((PDF_BYTES_MOST + 2) // 3) * 4:
        return _answer(capability=capability, state="protocol-error",
                       why=f"PDF input is at most {PDF_BYTES_MOST} bytes")
    try:
        data = base64.b64decode(encoded, validate=True)
    except (ValueError, TypeError) as exc:
        return _answer(capability=capability, state="protocol-error",
                       why=f"data_base64 is not canonical base64: {exc}")
    if len(data) > PDF_BYTES_MOST:
        return _answer(capability=capability, state="protocol-error",
                       why=f"PDF input is at most {PDF_BYTES_MOST} bytes")

    try:
        from mentis.sources import extract as X
        from mentis.sources.extract.pdf import PDF_TEXT
    except (ImportError, OSError) as exc:
        return _unavailable(capability, f"{type(exc).__name__}: {exc}")
    why = X.runnable(PDF_TEXT)
    if why:
        return _unavailable(capability, why)
    try:
        text, spans, status = PDF_TEXT.extract(data, PDF_TEXT.options_copy())
        scheme = X.scheme(PDF_TEXT.locator_scheme)
        bad = X.check(text, spans, status, scheme) if scheme is not None else "locator scheme missing"
        if bad:
            text, spans, status = "", [], f"failed: invalid output: {bad}"
        return _pdf_available(PDF_TEXT, text=text, spans=spans, status=status)
    except X.TRANSIENT as exc:
        return _unavailable(capability, f"{type(exc).__name__}: {exc}")
    except Exception as exc:  # deterministic failure of these bytes
        return _pdf_available(PDF_TEXT, text="", spans=[], status=
                              f"failed: {type(exc).__name__}: {str(exc)[:300]}")


def main() -> int:
    try:
        raw = sys.stdin.buffer.read(40 * 1024 * 1024 + 1)
        if len(raw) > 40 * 1024 * 1024:
            result = _answer(capability=None, state="protocol-error", why="request is too large")
        else:
            try:
                request = json.loads(raw)
            except (UnicodeDecodeError, ValueError) as exc:
                result = _answer(capability=None, state="protocol-error",
                                 why=f"request is not JSON: {exc}")
            else:
                result = run(request)
        sys.stdout.write(json.dumps(result, ensure_ascii=False, sort_keys=True,
                                    separators=(",", ":")))
        return 0
    except BrokenPipeError:
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
