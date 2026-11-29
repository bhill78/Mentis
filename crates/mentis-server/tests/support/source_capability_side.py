#!/usr/bin/env python3
"""Deterministic optional Source host for Rust acceptance tests."""
import base64
import hashlib
import json
import sys

request = json.load(sys.stdin)
assert request["version"] == 1 and request["capability"] == "source-web-survey"
data = b"optional web source\n"
answer = {
    "version": 1, "capability": "source-web-survey", "state": "available",
    "connector": request["connector"], "outcome": "survey", "scope": request["scope"],
    "requirements": {
        "runtime": "test Python", "installation": "test fixture",
        "dependencies": {}, "licenses": {},
    },
    "survey": {
        "observations": [{
            "object": "example/one", "state": "present", "retention": "held",
            "digest": hashlib.sha256(data).hexdigest(), "size": len(data),
            "payload_type": "text/plain",
            "encoding": {"bom": None, "utf8_strict": True, "nul": False, "text": True},
            "relations": [], "native": {"label": "Example", "link": "https://e.example/"},
            "data_base64": base64.b64encode(data).decode("ascii"),
        }],
        "withheld": {}, "visible": [], "refused": [], "unexamined": [],
        "read": [{"url": "https://e.example/", "status": "read"}],
        "spent": {"fetches": 1, "bytes": len(data)}, "pages": 1,
    },
}
json.dump(answer, sys.stdout, sort_keys=True, separators=(",", ":"))
