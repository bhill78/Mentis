#!/usr/bin/env python3
"""Read a Rust-written Perspective through the Python oracle."""
import json
import sys

from mentis.fluid.inspect import brain_key
from mentis.magnet import perspectives as P
from mentis.web import _State

state = _State(sys.argv[1])
mid, topic = sys.argv[2:4]
common = {"magnet": mid, "selected": P.selected(state, mid),
          "brain": brain_key(state.corpus), "disclosure": P.DISCLOSURE,
          "grounded_answers": P.GROUNDED_ANSWERS_ENABLED,
          "standing": P.standing(state, mid)}
print(json.dumps({
    "listing": P.listing(state, mid),
    "detail": {**common, **P.state(state, mid, topic, detail=True)},
    "history": P.history(state, mid, topic),
}, sort_keys=True))
