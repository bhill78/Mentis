#!/usr/bin/env python3
"""Build one deterministic Perspective record for the Rust read-door acceptance."""
import json
import pathlib
import sys

from mentis.conversation.owner import _owner
from mentis.fluid.inspect import brain_key
from mentis.magnet import perspectives as P
from mentis.magnet import perspectives_evidence as E
from mentis.web import _State, fixture

root = pathlib.Path(sys.argv[1])
fixture.build(str(root))
state = _State(str(root))
mid = "mag-a1c7e2f09b3d4e68"
artifact = json.loads(pathlib.Path(
    "tests/fixtures/magnet-conformance/activation/artifacts/complete.bin"
).read_text(encoding="utf-8"))
path = root / "presentation" / "magnets" / f"{mid}.json"
path.parent.mkdir(parents=True, exist_ok=True)
definition = json.loads(artifact["definition"]["raw"])
definition["conversation"] = state.corpus.entries_of_kind("conversation")[0]["id"]
path.write_text(json.dumps(definition), encoding="utf-8")
brain = brain_key(state.corpus)
by = _owner(state.cv)
if len(sys.argv) > 2 and sys.argv[2] == "empty":
    print(json.dumps({"brain": brain, "magnet": mid}, sort_keys=True))
    raise SystemExit(0)


def command(verb, topic, op, **body):
    return P.command(state, mid, topic, verb, {"brain": brain, "op": op, **body},
                     written_by="unattributed-local-request")


standing = command("create", None, "standing-create", name=P.STANDING_NAME,
                   question=P.STANDING_QUESTION, standing=True)
ordinary = command("create", None, "ordinary-create", name="Inquiry",
                   question="What changed?")
command("rename", ordinary["perspective"], "ordinary-rename", name="Changes")
command("selected", None, "ordinary-selected", perspective=ordinary["perspective"])
basis = E.summary_basis(state, mid)
P.event(state, mid, standing["perspective"], "answered",
        {"basis": {"summary_context": basis}}, by,
        written_by="unattributed-local-request")
ordinary_id, standing_id = ordinary["perspective"], standing["perspective"]
common = {"magnet": mid, "selected": P.selected(state, mid), "brain": brain,
          "disclosure": P.DISCLOSURE, "grounded_answers": P.GROUNDED_ANSWERS_ENABLED,
          "standing": P.standing(state, mid)}
expected = {
    "listing": P.listing(state, mid, limit="1"),
    "ordinary": {**common, **P.state(state, mid, ordinary_id, detail=True)},
    "standing": {**common, **P.state(state, mid, standing_id, detail=True)},
    "history": P.history(state, mid, ordinary_id, limit="2"),
}
print(json.dumps({"brain": brain, "magnet": mid,
                  "standing": standing_id, "ordinary": ordinary_id,
                  "expected": expected}, sort_keys=True))
