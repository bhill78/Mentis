"""Optional, isolated capabilities used by the Rust core.

This is not a second Mentis server and it owns no Brain.  One process reads
one JSON request from stdin, writes one JSON answer to stdout, and exits.  A
package may omit this module (and Python itself); the Rust caller then reports
only the requested capability unavailable.

Protocol version 1 provides ``pdf-text``, ``source-web-check`` (a public-web
scope's options checked without a fetch) and the public-network
``source-web-survey``. The latter reuses the existing bounded web/feed/search
connectors, receives their complete scope explicitly, and returns custody
bytes with each observation. It owns no Brain, binding, declaration, plan or
write decision.
"""
from __future__ import annotations

import base64
import json
import pathlib
import sys
import tempfile
import types

VERSION = 1
PDF_BYTES_MOST = 25 * 1024 * 1024       # mentis.spine.held.MAX_BYTES
WEB_SURVEY_CONNECTORS = {"web", "rss-atom", "web-search"}
LOCAL_SURVEY_CONNECTORS = {"git", "sqlite"}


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


def _source_web_survey(request) -> dict:
    capability = "source-web-survey"
    if set(request) != {"version", "capability", "connector", "scope"}:
        return _answer(capability=capability, state="protocol-error",
                       why="source-web-survey takes exactly connector and scope")
    connector = request.get("connector")
    scope = request.get("scope")
    if connector not in WEB_SURVEY_CONNECTORS:
        return _unavailable(capability,
                            f"the optional host does not provide {connector!r}")
    if not isinstance(scope, dict) or set(scope) != {"include", "exclude", "options"}:
        return _answer(capability=capability, state="protocol-error",
                       why="scope is exactly include, exclude and options")
    try:
        from mentis.sources.lifecycle import _patterns
        if connector == "web":
            from mentis.sources import webpages as implementation
        else:
            from mentis.sources import feeds
            implementation = feeds.RSS if connector == "rss-atom" else feeds.SEARCH
        checked = {
            "include": _patterns(scope.get("include"), ["*"]),
            "exclude": _patterns(scope.get("exclude"), []),
            "options": implementation.checked_options(scope.get("options")),
        }
        survey = implementation._survey(None, checked, keep=False, capture=True)
    except (ImportError, OSError) as exc:
        return _unavailable(capability, f"{type(exc).__name__}: {exc}")
    except Exception as exc:
        # A checked Source refusal is an available capability's deterministic
        # answer. The Rust caller may show it, but must not mistake it for host
        # absence and must never record a partial survey.
        from mentis.sources import Refused
        if isinstance(exc, Refused):
            return _answer(capability=capability, state="available",
                           connector=connector, outcome="refused",
                           why=str(exc)[:4000])
        return _unavailable(capability, f"{type(exc).__name__}: {str(exc)[:1000]}")
    result = {key: survey[key] for key in
              ("observations", "withheld", "visible", "refused", "unexamined", "read", "spent")}
    if "pages" in survey:
        result["pages"] = survey["pages"]
    return _answer(
        capability=capability, state="available", connector=connector,
        outcome="survey", scope=checked, survey=result,
        requirements={
            "runtime": "Python 3.12 optional capability host",
            "installation": "install the matching optional Mentis capability-host package",
            "dependencies": {"python": ">=3.12", "mentis": "same release"},
            "licenses": {"python": "PSF-2.0",
                         "mentis": "same terms as the installed Mentis release"},
            "network": "bounded public HTTPS; no credentials",
        })


def _source_web_check(request) -> dict:
    """Check one public-web scope's options without fetching anything.

    The same two checks the registry's `write_source` path makes, in its order:
    the descriptor's field names and types, then (with `connector_check`) the
    connector's own `checked_options` over `base`, the options in force.  A
    refusal says which of the two made it, so the caller keeps their order
    around its own pattern checks.
    """
    capability = "source-web-check"
    allowed = {"version", "capability", "connector", "options", "base",
               "connector_check"}
    if set(request) != allowed:
        return _answer(capability=capability, state="protocol-error",
                       why="source-web-check takes connector, options, base and connector_check")
    connector = request.get("connector")
    options = request.get("options")
    base = request.get("base")
    connector_check = request.get("connector_check")
    if connector not in WEB_SURVEY_CONNECTORS:
        return _unavailable(capability,
                            f"the optional host does not provide {connector!r}")
    if not isinstance(connector_check, bool)             or not (base is None or isinstance(base, dict)):
        return _answer(capability=capability, state="protocol-error",
                       why="base is an object or null and connector_check a boolean")
    stage = "fields"
    try:
        from mentis.sources import registry
        if options is not None:
            registry._options(connector, options)
        stage = "connector"
        checked = None
        if connector_check:
            if connector == "web":
                from mentis.sources import webpages as implementation
            else:
                from mentis.sources import feeds
                implementation = feeds.RSS if connector == "rss-atom" else feeds.SEARCH
            checked = implementation.checked_options(options, base=base)
    except (ImportError, OSError) as exc:
        return _unavailable(capability, f"{type(exc).__name__}: {exc}")
    except Exception as exc:
        from mentis.sources import Refused
        if isinstance(exc, Refused):
            return _answer(capability=capability, state="available",
                           connector=connector, outcome="refused", stage=stage,
                           why=str(exc)[:4000])
        return _unavailable(capability, f"{type(exc).__name__}: {str(exc)[:1000]}")
    return _answer(capability=capability, state="available",
                   connector=connector, outcome="checked", options=checked)


def _source_local_survey(request) -> dict:
    """Acquire one checked machine-local Source without opening a Brain.

    Rust owns the per-instance binding and passes only its current path plus
    the complete scope.  The host may read that path; it receives no corpus
    path, binding token, declaration, prior record, authority or write
    decision.
    """
    capability = "source-local-survey"
    allowed = {"version", "capability", "connector", "root", "scope",
               "remote", "sensitive_decisions", "partial_confirmed"}
    if set(request) - allowed or not {"version", "capability", "connector",
                                     "root", "scope"}.issubset(request):
        return _answer(capability=capability, state="protocol-error",
                       why="source-local-survey takes connector, root, scope and bounded decisions")
    connector = request.get("connector")
    root = request.get("root")
    scope = request.get("scope")
    decisions = request.get("sensitive_decisions") or {}
    partial = request.get("partial_confirmed", False)
    if connector not in LOCAL_SURVEY_CONNECTORS:
        return _unavailable(capability,
                            f"the optional host does not provide {connector!r}")
    if not isinstance(root, str) or not pathlib.Path(root).is_absolute():
        return _answer(capability=capability, state="protocol-error",
                       why="root is an absolute machine-local path")
    if not isinstance(scope, dict) or set(scope) != {"include", "exclude", "options"}:
        return _answer(capability=capability, state="protocol-error",
                       why="scope is exactly include, exclude and options")
    if not isinstance(decisions, dict) or any(v not in ("include", "exclude")
                                               for v in decisions.values()) \
            or not isinstance(partial, bool):
        return _answer(capability=capability, state="protocol-error",
                       why="Source decisions are bounded include/exclude facts")
    try:
        from mentis.sources.lifecycle import _patterns
        if connector == "git":
            from mentis.sources import git as implementation
            checked = {"include": _patterns(scope.get("include"), ["*"]),
                       "exclude": _patterns(scope.get("exclude"), []),
                       "options": implementation.checked_options(scope.get("options"), root=root)}
            remote = request.get("remote")
            if remote is not None:
                remote = implementation.canonical_remote(remote)
                implementation._fetch(root, remote, checked["options"]["ref"],
                                      int(checked["options"].get("commits") or 0))
            custody = {}
            survey = implementation._survey(
                None, checked, root, keep=False, capture=custody,
                missing=(implementation.NOT_FETCHED if remote else implementation.NOT_LOCAL))
            metadata = {key: survey[key] for key in
                        ("head", "ref", "coverage", "evidence_withheld", "evidence_counts")}
            requirements = {
                "runtime": "Python 3.12 optional capability host",
                "installation": "install the matching optional Mentis capability-host package and Git",
                "dependencies": {"python": ">=3.12", "mentis": "same release", "git": ">=2"},
                "licenses": {"python": "PSF-2.0", "git": "GPL-2.0-only",
                             "mentis": "same terms as the installed Mentis release"},
            }
        else:
            from mentis.sources import sqlite as implementation
            checked = {"include": implementation._patterns(scope.get("include"), ["*"]),
                       "exclude": implementation._patterns(scope.get("exclude"), []),
                       "options": implementation.checked_options(scope.get("options"))}
            with tempfile.TemporaryDirectory(prefix="mentis-source-host-") as temporary:
                stage = pathlib.Path(temporary) / "stage"
                brainless = pathlib.Path(temporary) / "held-root"
                stage.mkdir()
                brainless.mkdir()
                corpus = types.SimpleNamespace(root=str(brainless))
                survey = implementation._survey(
                    corpus, checked, root, stage_dir=stage,
                    budget={"room": 64 * 1024 * 1024, "memory": 0},
                    decisions=decisions, partial=partial)
                custody = dict(survey["in_memory"])
                for digest in survey["staged"]:
                    if digest not in custody:
                        custody[digest] = (stage / digest).read_bytes()
                metadata = {key: survey[key] for key in
                            ("capture_semantics", "coverage", "sensitive_columns",
                             "sensitive_decisions", "partial_confirmed", "can_confirm",
                             "source_keys", "snapshot")}
                metadata["snapshot"] = survey["snapshot"][1]
                metadata["source_keys"] = {
                    table: sorted(value.hex() for value in keys)
                    for table, keys in survey["source_keys"].items()
                }
            requirements = {
                "runtime": "Python 3.12 optional capability host",
                "installation": "install the matching optional Mentis capability-host package",
                "dependencies": {"python": ">=3.12", "sqlite": "Python standard library",
                                 "mentis": "same release"},
                "licenses": {"python": "PSF-2.0", "sqlite": "public-domain",
                             "mentis": "same terms as the installed Mentis release"},
            }
    except (ImportError, OSError) as exc:
        return _unavailable(capability, f"{type(exc).__name__}: {exc}")
    except Exception as exc:
        from mentis.sources import Refused
        if isinstance(exc, Refused):
            return _answer(capability=capability, state="available",
                           connector=connector, outcome="refused", why=str(exc)[:4000])
        return _unavailable(capability, f"{type(exc).__name__}: {str(exc)[:1000]}")
    observations = []
    for observation in survey["observations"]:
        data = custody.get(observation.get("digest"))
        if data is None:
            return _unavailable(capability, "the connector did not return custody bytes")
        observations.append({**observation,
                             "data_base64": base64.b64encode(data).decode("ascii")})
    return _answer(
        capability=capability, state="available", connector=connector,
        outcome="survey", root=root, scope=checked,
        survey={"observations": observations, "withheld": survey["withheld"],
                "visible": survey["visible"], "refused": survey["refused"],
                "unexamined": survey["unexamined"], "metadata": metadata},
        requirements=requirements)


def _source_git_check(request) -> dict:
    capability = "source-git-check"
    if set(request) != {"version", "capability", "root"} \
            or not isinstance(request.get("root"), str) \
            or not pathlib.Path(request["root"]).is_absolute():
        return _answer(capability=capability, state="protocol-error",
                       why="source-git-check takes one absolute root")
    try:
        from mentis.sources import git
        git._gate(str(pathlib.Path(request["root"]).resolve()))
    except (ImportError, OSError) as exc:
        return _unavailable(capability, f"{type(exc).__name__}: {exc}")
    except Exception as exc:
        from mentis.sources import Refused
        if isinstance(exc, Refused):
            return _answer(capability=capability, state="available",
                           outcome="refused", why=str(exc)[:4000])
        return _unavailable(capability, f"{type(exc).__name__}: {str(exc)[:1000]}")
    return _answer(
        capability=capability, state="available", outcome="checked",
        root=str(pathlib.Path(request["root"]).resolve()),
        requirements={
            "runtime": "Python 3.12 optional capability host",
            "installation": "install the matching optional Mentis capability-host package and Git",
            "dependencies": {"python": ">=3.12", "mentis": "same release", "git": ">=2"},
            "licenses": {"python": "PSF-2.0", "git": "GPL-2.0-only",
                         "mentis": "same terms as the installed Mentis release"},
        })


def run(request) -> dict:
    """Answer one decoded request.  Every caller error is a protocol error;
    absence or mismatch of the optional library is clean unavailability."""
    if not isinstance(request, dict) or request.get("version") != VERSION:
        return _answer(capability=None, state="protocol-error",
                       why="a request is a version 1 JSON object")
    capability = request.get("capability")
    if capability == "source-web-survey":
        return _source_web_survey(request)
    if capability == "source-web-check":
        return _source_web_check(request)
    if capability == "source-local-survey":
        return _source_local_survey(request)
    if capability == "source-git-check":
        return _source_git_check(request)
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
