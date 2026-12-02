#!/usr/bin/env python3
"""Python's Perspective reconcile over a Rust-written record, writing nothing.

Python reconciles in full from the record as it is and, where the outcome is word for word a
receipt the intent already carries, answers that receipt without writing. Run after Rust's
reconcile, it must answer Rust's receipt: any difference in the reconciled data (the grant, what
`artifacts.available` offers, the closure, the errors) would make Python hold a new one, which
this refuses, printing the data it would have held instead."""
import json
import os
import sys

os.environ.setdefault("MENTIS_TEST_OWNER_TOKEN", "perspective-seed")

from mentis.conversation.owner import _owner
from mentis.magnet import perspectives as P
from mentis.magnet import perspectives_work as W
from mentis.web import _State

state = _State(sys.argv[1])
mid, topic, body = sys.argv[2], sys.argv[3], json.loads(sys.argv[4])


def no_hold(st, magnet, value, by, name=None):
    print(json.dumps({"would_hold": value}, sort_keys=True, default=str))
    raise SystemExit(0)


P.hold = no_hold
answer = W.reconcile(state, mid, topic, body, _owner(state.cv), "unattributed-local-request")
print(json.dumps(answer, sort_keys=True))
