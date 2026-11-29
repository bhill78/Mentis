#!/usr/bin/env python3
"""Deterministic optional Source host for Rust acceptance tests."""
import base64
import hashlib
import json
import sys

request = json.load(sys.stdin)
assert request["version"] == 1 and request["capability"] in {
    "source-web-survey", "source-local-survey"}
local = request["capability"] == "source-local-survey"
data = b"optional local source\n" if local else b"optional web source\n"


def observation(name, payload, native):
    return {
        "object": name, "state": "present", "retention": "held",
        "digest": hashlib.sha256(payload).hexdigest(), "size": len(payload),
        "payload_type": "application/json" if request["connector"] == "sqlite" else "text/plain",
        "encoding": {"bom": None, "utf8_strict": True, "nul": False, "text": True},
        "relations": [], "native": native,
        "data_base64": base64.b64encode(payload).decode("ascii"),
    }


if local and request["connector"] == "sqlite":
    observations = [
        observation("items/schema", b'{"columns":["id","name"]}', {"kind": "schema"}),
        observation("items/row/1", b'{"fields":{"id":1,"name":"one"}}',
                    {"kind": "row", "withheld_fields": [],
                     "field_digests": {"id": "id-one", "name": "name-one"}}),
        observation("items/snapshot", b'{"rows":[{"id":2},{"id":3}]}',
                    {"kind": "snapshot", "withheld_fields": []}),
    ]
    metadata = {
        "coverage": {"items": "complete"}, "source_keys": {},
        "sensitive_columns": [], "sensitive_decisions": {},
        "partial_confirmed": False, "can_confirm": True,
        "capture_semantics": "a deterministic SQLite test capture",
    }
else:
    observations = [observation(
        "note.txt" if local else "example/one", data,
        ({"blob": "abc", "ref": "main", "commit": "def"}
         if local else {"label": "Example", "link": "https://e.example/"}),
    )]
    metadata = ({"head": "def", "ref": "main", "coverage": {"status": "complete"},
                 "evidence_withheld": {}, "evidence_counts": {}} if local else {})
answer = {
    "version": 1, "capability": request["capability"], "state": "available",
    "connector": request["connector"], "outcome": "survey", "scope": request["scope"],
    "requirements": {
        "runtime": "test Python", "installation": "test fixture",
        "dependencies": {}, "licenses": {},
    },
    "survey": {
        "observations": observations,
        "withheld": {}, "visible": [], "refused": [], "unexamined": [],
        "read": [{"url": "https://e.example/", "status": "read"}],
        "spent": {"fetches": 1, "bytes": len(data)}, "pages": 1,
        "metadata": metadata,
    },
}
if local:
    answer["root"] = request["root"]
json.dump(answer, sys.stdout, sort_keys=True, separators=(",", ":"))
