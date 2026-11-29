#!/usr/bin/env python3
"""Read a Rust-written Perspective through the Python oracle."""
import json
import sys

from mentis.fluid.inspect import brain_key
from mentis.magnet import perspectives as P
from mentis.magnet import perspectives_work as W
from mentis.magnet import perspectives_evidence as E
from mentis.web import _State

state = _State(sys.argv[1])
mid, topic = sys.argv[2:4]
common = {"magnet": mid, "selected": P.selected(state, mid),
          "brain": brain_key(state.corpus), "disclosure": P.DISCLOSURE,
          "grounded_answers": P.GROUNDED_ANSWERS_ENABLED,
          "standing": P.standing(state, mid)}
answer = {
    "listing": P.listing(state, mid),
    "detail": {**common, **P.state(state, mid, topic, detail=True)},
    "history": P.history(state, mid, topic),
}
answered = next((event for event in reversed(answer["history"]["events"])
                 if event["event"] == "answered"), None)
if answered:
    graph = E.Closure(state, mid)
    graph.add(answered["snapshot"]["ref"], answered["snapshot"])
    answer["latest_answer"] = graph.objects[answered["snapshot"]["ref"]]
if len(sys.argv) > 4:
    answer["intent"] = W.intent_read(state, mid, topic, sys.argv[4])
    prepared = answer["intent"]["prepared"]
    if prepared.get("summary_context"):
        graph = E.Closure(state, mid)
        graph.add(prepared["manifest"]["ref"], prepared["manifest"])
        answer["summary_context"] = graph.objects[prepared["summary_context"]["ref"]]
print(json.dumps(answer, sort_keys=True))
