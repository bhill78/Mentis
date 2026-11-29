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
answer = {
    "version": 1, "capability": request["capability"], "state": "available",
    "connector": request["connector"], "outcome": "survey", "scope": request["scope"],
    "requirements": {
        "runtime": "test Python", "installation": "test fixture",
        "dependencies": {}, "licenses": {},
    },
    "survey": {
        "observations": [{
            "object": "note.txt" if local else "example/one", "state": "present", "retention": "held",
            "digest": hashlib.sha256(data).hexdigest(), "size": len(data),
            "payload_type": "text/plain",
            "encoding": {"bom": None, "utf8_strict": True, "nul": False, "text": True},
            "relations": [], "native": ({"blob": "abc", "ref": "main", "commit": "def"}
                                        if local else {"label": "Example", "link": "https://e.example/"}),
            "data_base64": base64.b64encode(data).decode("ascii"),
        }],
        "withheld": {}, "visible": [], "refused": [], "unexamined": [],
        "read": [{"url": "https://e.example/", "status": "read"}],
        "spent": {"fetches": 1, "bytes": len(data)}, "pages": 1,
        "metadata": ({"head": "def", "ref": "main", "coverage": {"status": "complete"},
                      "evidence_withheld": {}, "evidence_counts": {}}
                     if local else {}),
    },
}
if local:
    answer["root"] = request["root"]
json.dump(answer, sys.stdout, sort_keys=True, separators=(",", ":"))
