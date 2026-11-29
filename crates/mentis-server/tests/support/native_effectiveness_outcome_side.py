"""Record one standing verdict for a native effectiveness reconciliation test."""

from __future__ import annotations

import sys

from mentis.api import open_corpus


corpus = open_corpus(sys.argv[1])
outcome = corpus.create_and_establish(
    kind="outcome",
    body={"text": "The native gate worked.", "result": "worked", "attempted": True},
    attributed_to=sys.argv[3],
)
corpus.write(
    body={},
    attributed_to=sys.argv[3],
    link={"from": outcome, "to": sys.argv[2], "relation": "outcome-of"},
)
corpus.close()
