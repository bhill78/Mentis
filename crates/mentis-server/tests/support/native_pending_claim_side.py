"""Python's side of `native_managed.rs`'s pending-claim parity: `completion.pending_claim` for each
named expectation, printed as `{expectation: claim id or null}`."""

from __future__ import annotations

import json
import sys

from mentis.api import brain, open_corpus
from mentis.operational import completion


corpus = open_corpus(sys.argv[1])
cv = brain(corpus).conversations
out = {}
for expectation in sys.argv[2:]:
    claim = completion.pending_claim(cv, expectation)
    out[expectation] = claim["id"] if claim else None
corpus.close()
print(json.dumps(out, sort_keys=True))
