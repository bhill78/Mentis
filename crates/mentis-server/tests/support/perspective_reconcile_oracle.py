#!/usr/bin/env python3
"""Python's own answer to one Perspective reconcile over the seeded record: the oracle
the Rust write door's reconcile is compared with. argv: root magnet perspective body-json.

A Brain's instance key is a fingerprint of its folder, so the caller runs this on the seeded folder
and puts an untouched copy back in the same folder for the Rust side."""
import json
import os
import sys

os.environ.setdefault("MENTIS_TEST_OWNER_TOKEN", "perspective-seed")

from mentis.magnet import perspectives as P
from mentis.web import _State

root, mid, topic, body = sys.argv[1], sys.argv[2], sys.argv[3], json.loads(sys.argv[4])
state = _State(root)
out = P.command(state, mid, topic, "reconcile", body, written_by="unattributed-local-request")
print(json.dumps(out, sort_keys=True, default=str))
