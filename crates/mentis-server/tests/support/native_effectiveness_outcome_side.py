"""Record one verdict for a native effectiveness reconciliation test.

`established` (the default) creates and establishes it, as an owner would. `recorded` writes it as
an agent's `record_material` does: an `outcome` nobody established, which never stands (the Kind
is not standing-apt) -- the verdict every production evaluation actually leaves.
"""

from __future__ import annotations

import sys

from mentis.api import open_corpus


corpus = open_corpus(sys.argv[1])
mode = sys.argv[4] if len(sys.argv) > 4 else "established"
body = {"text": "The native gate worked.", "result": "worked", "attempted": True}
if mode == "recorded":
    outcome = corpus.write(kind="outcome", body=body, attributed_to=sys.argv[3])
    assert not corpus.stands(outcome)["stands"], "a recorded outcome must not stand"
else:
    outcome = corpus.create_and_establish(kind="outcome", body=body, attributed_to=sys.argv[3])
corpus.write(
    body={},
    attributed_to=sys.argv[3],
    link={"from": outcome, "to": sys.argv[2], "relation": "outcome-of"},
)
corpus.close()
