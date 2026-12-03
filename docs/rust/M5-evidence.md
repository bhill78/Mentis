# M5: Model Evidence Report in Rust

## Endpoint and Scope

- **Route:** `GET /api/evidence/models`
- **Native Implementation:**
  - Logic & query engine: `crates/mentis-ops/src/evidence.rs` (`ModelEvidence`, `report`, `per_execution`, `_attempts`, `classify`, `failure_class`, `substantive_failure`, `STATEMENTS`)
  - Server handler: `crates/mentis-server/src/handlers/evidence.rs` (`evidence::ROUTE`)
  - Server registration: `crates/mentis-server/src/handlers/mod.rs`, `crates/mentis-server/src/lib.rs` (`"model-evidence"`), and route tables (`route-table.default.json`, `route-table.no-python.json`, `tools/release_modernize/route-table.json`)
- **Authority / Access Control:**
  - Owner authentication enforced at the front connection (`crates/mentis-server/src/front/connection.rs`): `shared.owner_write.admits_write(&head)`.
  - Anonymous requests without owner credentials receive `401 OwnerAuthRequired`.
  - Worker grants (`X-Mentis-Grant`) receive `403 PermissionError` ("a worker grant authorises the four reads at /api/worker and nothing else").

## Epistemic Guarantees & Constraints

- **D1 Preservation:** Counts observed operational facts per `(runtime, model, requirement_profile)` tuple ("no scores"). Never establishes, alters, or computes suitability standing.
- **D4 Compatibility:** Exact compatibility with the delegation reassessment gate (`mentis/worker.py: _reassessment`), returning identical evidence structures and classifications.
- **Outcome Causes:** Attempt rows preserve multiple append-only analytical causes from verdicts and known terminals. Each cause records its open vocabulary term, finding/hypothesis certainty, recorder, and evidence reference. This is evidence only: it does not establish suitability or add an approval mechanism.
- **No-claim endings:** An ended attempt without a claim is reported as the explicit `no_claim` level (and failure class when no stronger terminal class exists), with the recorded unclaimed diagnostic or `kind: missing`.
- **Oracle Parity:** Verified byte-for-byte against the Python reference implementation across all query parameter combinations (`runtime`, `model`, `expectation`, `limit`, and default unfiltered report).

## Performance & Scaling Guards

- **Indexed Query Plans:** All 10 SQL statements used by `ModelEvidence` are registered in `STATEMENTS` and verified in `crates/mentis-server/tests/door_query_plans.rs` (`every_statement_the_rust_door_runs_is_scoped_by_an_index`), ensuring no unapproved table scans.
- **Tenfold History Invariance:** Verified by `model_evidence_cost_is_independent_of_unrelated_history` in `crates/mentis-server/tests/object_reads.rs`. Addition of 2,000 unrelated Turns produced an identical byte-for-byte answer with unaffected latency (~2 ms).
