"""Oracle side for `tests/brain_overview_reads.rs`: seeds comprehensive logical and
physical Brain state for `GET /api/brain/overview`, and runs Python's real `web._routes`."""
from __future__ import annotations

import hashlib
import json
import os
import pathlib
import sys
import types
import urllib.parse

from mentis import api, web
from mentis.conversation import erasure, versions
from mentis.spine import held


def _put_blob(root: str, data: bytes) -> tuple[str, int]:
    digest = hashlib.sha256(data).hexdigest()
    p = held.path(root, digest)
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_bytes(data)
    return digest, len(data)


def seed_more(root: str, mode: str) -> dict:
    corpus = api.open_corpus(root, access="write")
    cv = api.conversations(corpus)
    parts = cv.all_participants()
    owner = parts[0]["id"]

    # 1. Conversations: active, archived, trashed, and permanently erased.
    c_arch = cv.open_conversation("Archived room", about="old", attributed_to=owner)
    cv.say(c_arch, owner, [{"type": "text", "text": "post in archived room"}])
    cv.change_conversation_state(c_arch, "archive", by=owner)

    c_trash = cv.open_conversation("Trashed room", about="trash", attributed_to=owner)
    cv.say(c_trash, owner, [{"type": "text", "text": "post in trashed room"}])
    cv.change_conversation_state(c_trash, "trash", by=owner)

    c_del = cv.open_conversation("Erased room", about="gone", attributed_to=owner)
    cv.say(c_del, owner, [{"type": "text", "text": "NEVER SHOW THIS ERASED POST"}])
    cv.change_conversation_state(c_del, "trash", by=owner)
    erasure.delete(cv, c_del, by=owner, token=erasure.impact(cv, c_del)["token"])

    # 2. Knowledge & governing records across statuses: adopted, adoption_requested, recorded,
    #    declined, superseded, deleted.
    lesson_adopted = corpus.create_and_establish(
        kind="lesson", body={"text": "adopted lesson"}, attributed_to=owner, written_by="human"
    )
    lesson_req = corpus.write(
        kind="lesson", body={"text": "requested lesson"}, attributed_to=owner
    )
    corpus.write(
        body={}, attributed_to=owner,
        link={"from": owner, "to": lesson_req, "relation": "proposes"},
    )

    lesson_dec = corpus.write(
        kind="lesson", body={"text": "declined lesson"}, attributed_to=owner
    )
    prop = corpus.write(
        body={}, attributed_to=owner,
        link={"from": owner, "to": lesson_dec, "relation": "proposes"},
    )
    corpus.write(
        body={"request": prop}, attributed_to=owner,
        link={"from": owner, "to": lesson_dec, "relation": "declines"},
    )

    lesson_sup1 = corpus.create_and_establish(
        kind="lesson", body={"text": "superseded lesson"}, attributed_to=owner, written_by="human"
    )
    lesson_sup2 = corpus.create_and_establish(
        kind="lesson", body={"text": "replacement lesson"}, attributed_to=owner, written_by="human"
    )
    corpus.write(
        body={"reason": "replacement"}, attributed_to=owner,
        link={"from": lesson_sup2, "to": lesson_sup1,
              "relation": corpus.superseding_relation()},
    )

    lesson_del = corpus.write(
        kind="lesson", body={"text": "deleted lesson"}, attributed_to=owner
    )
    versions.delete(cv, lesson_del, by=owner, because="obsolete")

    rule_adopted = corpus.create_and_establish(
        kind="rule", body={"text": "governing rule"}, attributed_to=owner, written_by="human"
    )
    rule_prop = corpus.write(
        kind="rule", body={"text": "proposed rule"}, attributed_to=owner
    )
    corpus.write(
        body={}, attributed_to=owner,
        link={"from": owner, "to": rule_prop, "relation": "proposes"},
    )

    # 3. Held files: attached (2 refs to 1 blob), returned, source (filesystem), other,
    #    unsized, missing on disk, purged-only on disk, unnamed on disk, stray file.
    d_att, sz_att = _put_blob(root, b"attached file payload bytes")
    corpus.admit(source="submission:ui", locator=f"sha256:{d_att}", observed_at=1.0,
                 payload=None, envelope={"size": sz_att, "media_type": "text/plain"},
                 content="held", attributed_to=owner)
    corpus.admit(source="submission:ui", locator=f"sha256:{d_att}", observed_at=1.0,
                 payload=None, envelope={"size": sz_att, "media_type": "text/plain"},
                 content="held", attributed_to=owner)

    d_ret, sz_ret = _put_blob(root, b"returned artifact bytes from agent")
    corpus.admit(source="execution:run-1", locator=f"sha256:{d_ret}", observed_at=1.0,
                 payload=None, envelope={"size": sz_ret, "media_type": "text/plain"},
                 content="held", attributed_to=owner)

    d_src, sz_src = _put_blob(root, b"source filesystem acquired bytes")
    corpus.admit(source="filesystem:col-docs", locator=f"sha256:{d_src}", observed_at=1.0,
                 payload=None, envelope={"size": sz_src, "media_type": "text/plain"},
                 content="held", attributed_to=owner)

    d_oth, sz_oth = _put_blob(root, b"custom origin bytes")
    corpus.admit(source="custom-tool:x", locator=f"sha256:{d_oth}", observed_at=1.0,
                 payload=None, envelope={"size": sz_oth, "media_type": "text/plain"},
                 content="held", attributed_to=owner)

    # Unsized + missing on disk
    d_miss, _ = _put_blob(root, b"removed after its admission")
    corpus.admit(source="submission:missing", locator=f"sha256:{d_miss}", observed_at=1.0,
                 payload=None, envelope={"media_type": "text/plain"}, content="held",
                 attributed_to=owner)
    held.path(root, d_miss).unlink()

    # Purged-only file present on disk
    d_purged, sz_purged = _put_blob(root, b"purged blob still on disk")
    adm_purged = corpus.admit(source="submission:old", locator=f"sha256:{d_purged}",
                              observed_at=1.0, payload=None,
                              envelope={"size": sz_purged}, content="held", attributed_to=owner)
    corpus.write(body={}, attributed_to=owner,
                 link={"from": owner, "to": adm_purged, "relation": "purged"})

    # Unnamed blob on disk (not referenced by any admission)
    _put_blob(root, b"orphan blob on disk")

    # Stray file under artifacts/
    stray_path = pathlib.Path(root) / "artifacts" / "stray.tmp"
    stray_path.parent.mkdir(parents=True, exist_ok=True)
    stray_path.write_bytes(b"stray bytes")

    # 4. Folder items: known portable & non-portable, unknown "other", skipped files.
    (pathlib.Path(root) / "presentation").mkdir(exist_ok=True)
    (pathlib.Path(root) / "presentation" / "prefs.json").write_text("{\"theme\":\"dark\"}", encoding="utf-8")
    (pathlib.Path(root) / "instances").mkdir(exist_ok=True)
    (pathlib.Path(root) / "instances" / "note.txt").write_text("runtime note", encoding="utf-8")
    (pathlib.Path(root) / "derived").mkdir(exist_ok=True)
    (pathlib.Path(root) / "derived" / "cache.bin").write_bytes(b"12345678")
    (pathlib.Path(root) / "derived" / "skip-wal").write_bytes(b"ignored")
    (pathlib.Path(root) / "mcp-policy.json").write_text("{}", encoding="utf-8")
    (pathlib.Path(root) / "extra-folder").mkdir(exist_ok=True)
    (pathlib.Path(root) / "extra-folder" / "misc.txt").write_text("extra user file", encoding="utf-8")
    (pathlib.Path(root) / "__pycache__").mkdir(exist_ok=True)
    (pathlib.Path(root) / "__pycache__" / "ignored.pyc").write_bytes(b"pyc")

    # 5. Declared sources + machine-local bindings file.
    cv.record_act(act="source-collection-declared", actor=owner, about=[], detail={
        "collection": "col-docs", "name": "Local Docs", "connector": "filesystem",
    })
    cv.record_act(act="source-collection-declared", actor=owner, about=[], detail={
        "collection": "col-unbound", "name": "Unbound Repo", "connector": "git",
    })
    cv.record_act(act="source-collection-declared", actor=owner, about=[], detail={
        "collection": "col-web", "name": "Docs Site", "connector": "web",
    })
    if mode == "with-unavailable":
        cv.record_act(act="source-collection-declared", actor=owner, about=[], detail={
            "collection": "col-slack", "name": "Team Slack", "connector": "slack",
        })

    bindings_file = os.path.abspath(root).rstrip("\\/") + ".source-bindings.json"
    pathlib.Path(bindings_file).write_text(json.dumps({
        corpus.corpus_id: {
            "col-docs": {"binding": "bnd-test", "root": root, "bound_at": 1700000000.0},
        }
    }), encoding="utf-8")

    return {"owner": owner, "d_att": d_att}


def ask(root: str, query: str) -> dict:
    corpus = api.open_corpus(root, access="read")
    cv = api.conversations(corpus)
    brain = api.brain(corpus)
    st = types.SimpleNamespace(cv=cv, corpus=corpus, brain=brain)
    q = urllib.parse.parse_qs(query)
    try:
        ans = web._routes(st, "/api/brain/overview", q, None, "GET")
        return {"status": 200, "body": json.dumps(ans, default=str)}
    except Exception as exc:
        return {"status": 500, "body": json.dumps({"error": str(exc), "kind": type(exc).__name__})}


def main() -> None:
    cmd = sys.argv[1]
    root = sys.argv[2]
    if cmd == "seed":
        sys.stdout.write(json.dumps(seed_more(root, sys.argv[3])))
    elif cmd == "ask":
        sys.stdout.write(json.dumps(ask(root, sys.argv[3])))
    else:
        raise SystemExit(f"unknown cmd: {cmd}")


if __name__ == "__main__":
    main()
