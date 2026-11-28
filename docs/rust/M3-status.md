# M3 status: what the agent door serves in Rust, and what still forwards

Branch `rust-m3-agent-door` (on `rust-m2-writer`). Frequencies are `observed` calls in 7 days from
`load-harness/tools/load/mix.json`.

## Served by Rust

| What | Where | Evidence |
|---|---|---|
| The MCP bridge of every dispatched run (tools shown, write keys, outbox, artifact bytes, wire words) | `crates/mentis-mcp`, started by `mcp_servers_for` when the release ships `bin/mentis-mcp` | `tests/mcp_bridge.rs` (byte parity with `worker.serve`), `test_dispatched_idempotency` and `test_delegate_opkey_crash` with `MENTIS_MCP_BRIDGE` set |
| `permitted` for every scope, Magnet confinement included | `mentis-rules::permitted` | `permitted_matrix.rs` / `test_permission_matrix.py`: 13 scopes x 133 grant shapes x 58 names, allow, refuse, words |
| Reads at the door: `resolve` (843), `find` titles (138), `history` (118), `owner_decisions` (29), `capabilities` (15), `check_rendering` (9), `kinds` (3), `governed` (2) | `worker_reads.rs`, `object_worker_reads.rs` (for mirrored grants) | `worker_reads.rs`, `object_reads.rs` byte parity; `door_query_plans.rs`: 41 of 41 statements planned, no unlisted scan |
| Op keys inside the writer transaction, no lock | `mentis-record::write::opkeys` (not yet called by the door) | `tests/opkeys.rs`: rows and hashes equal to Python's, 16 concurrent sends recorded once |

## Still forwarded to Python, by family, with removal point

"Unknown means forwarded" is unchanged: the door answers only `worker_reads::MOVED` and
`object_worker_reads::MOVED` and sends everything else on byte for byte. No new proxy.

| Family | Ops (7-day calls) | Why it forwards | Removal point |
|---|---|---|---|
| Leases | `claim_resource` (618), `release_resource` (233), `resources` (105) | needs the three blockers below, and a scoped lease view: Python's projection is built by an `act IN (...)` scan, and `operational.act` has no index | end of M3 |
| Artifacts | `read_artifact` (352), `return_artifact` (321) | `read_artifact` records a supply act; reach rules (`artifacts.reachable`) and held files are Python | end of M3 |
| Conversation writes | `record_discovered_work` (285), `record_material` (95), `respond` (52), `record_verdict` (43), `summon_participant` (21), `request_decision` (15), `answer`, `request_input`, `timer`, `anchor`, `react`, `propose_*`, `request_adoption`, `challenge`, `withdraw_challenge`, `change_workflow`, `open_topic`, `open_conversation` | post-time render check, Conversation write guard and memos are Python; blockers below | end of M3 (simple acts), M5 (posting, governance) |
| Work reads | `orient` (222), `work_overview` (55) | read CurrentWork and live run state, which Python holds | M4 (projections maintained on write) |
| Composition and retrieval | `brief` (11), `recall` (11) | composition, condensation, ContextCache are Python | M5 |
| Dispatch and coordination | `delegate` (158), `await_work` (19), `attach_follow_up` (5), `arm_detached` (2), `deep_dive`, `resume_intake`, `workspace_objects` | dispatch to MARS, reassessment, evidence | M4 |
| Sources | `sources`, `source_history`, `source_links`, `read_source`, `search_sources`, `write_source` | R5.2 unmerged; acquisition is Python | M6 |
| Hand-started sessions | `record_request`, `record_outcome`, `take_up`, `contribute`, and their bridge (`tools/mcp_bridge.py`: file outbox, session grant) | session grants live in Python's grant table | end of M3 |
| Grants the mirror does not hold | Quick Ask (`transient-read`) and Magnet scopes, for every op | `note_deleted_reads` and `_magnet_confined` (per-target reach) are Python | M3 end (Magnet reach), M5 (Quick Ask) |

## What blocks routing any write family to Rust

1. **Python's memos do not see a Rust commit.** `Conversations._recall` and its kind are keyed by
   `Corpus.writes`, an in-process count ("no use as a clock between processes"). A Rust commit
   would leave Python serving answers from before it. Needed first: `Corpus.writes` folds in the
   write connection's `PRAGMA data_version` (which moves on another connection's commit), or
   Python's writes go through the Rust writer (M2's write door). Lane A.
2. **The grant mirror holds only `corpus`, `scope`, `operations`.** A write needs the grant's
   `participant`, `instance`, `runtime`, `expectation` and `conversation`, and
   `_authority_now`'s narrowing by the owner's later word. The push and pull schema
   (`mentis/mirror.py`, `front/grants.rs`) must carry them, and the narrowing must be read from
   the record inside the writer's transaction (the plan: authority is never served from a view).
3. **No index on `operational.act`.** The plan's scoped-retrieval mechanism assumes one; schema
   0001/0002 has none. The lease view, `find`'s "any source declared" and every "acts of kind X"
   read scan without it. Needed: an `(act, seq)` index migration. Lane A.

`opkeys.keyed`'s per-(participant, op) lock in Python is left to M0 (its own increment); the Rust
side has none.
