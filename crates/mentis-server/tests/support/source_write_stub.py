"""The public network, canned: `fetch.get` answered from the JSON file `MENTIS_STUB_PAGES`
names (`{address: body | {"status": n}}`, read again on every call, so a test can move a feed),
for the Python oracle and for the optional capability host alike. Every other bound and rule of
the connectors is Mentis's own. `MENTIS_STUB_ASKED`, if set, gets one line per fetch."""

from __future__ import annotations

import json
import os

from mentis.sources import fetch


def _get(url, *, accept=None, budget=None, max_bytes=None):
    url = fetch.canonical_url(url)
    asked = os.environ.get("MENTIS_STUB_ASKED")
    if asked:
        with open(asked, "a", encoding="utf-8") as out:
            out.write(url + "\n")
    with open(os.environ["MENTIS_STUB_PAGES"], encoding="utf-8") as pages_file:
        pages = json.load(pages_file)
    if budget is not None:
        budget.fetch(url)
    got = pages.get(url)
    if got is None:
        raise fetch.Unreachable(f"{url} answered HTTP 404", status=404)
    if isinstance(got, dict):
        raise fetch.Unreachable(f"{url} answered HTTP {got['status']}",
                                status=got["status"])
    body = got.encode("utf-8")
    if budget is not None:
        budget.spend(len(body))
    media = "text/html" if got.lstrip().startswith("<html") else "application/rss+xml"
    return fetch.Response(url=url, final_url=url, status=200, media_type=media,
                          charset="utf-8", body=body)


def install() -> None:
    fetch.get = _get
