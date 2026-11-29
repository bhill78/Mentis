#!/usr/bin/env python3
"""Run the mature deterministic Perspective answer as a semantic oracle."""
import json
import sys

from mentis.fluid.inspect import brain_key
from mentis.magnet import perspectives as P
from mentis.web import _State

state = _State(sys.argv[1])
mid, topic = sys.argv[2:4]
body = json.loads(sys.argv[4])
body["brain"] = brain_key(state.corpus)
print(json.dumps(P.command(state, mid, topic, "answer", body,
                           written_by="unattributed-local-request"), sort_keys=True))
