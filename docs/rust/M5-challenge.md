# M5 checkpoint: material challenges in Rust

`challenge` is served on the M2 writer behind the existing
`MENTIS_RUST_WRITES=ladder_writes` family. Worker and hand-started-session grants own the common
form: a held target, a nonblank reason, and an optional list of plain held evidence references.

The keyed writer transaction creates and establishes the objection note, records the `disputes`
link with its reason and deduplicated evidence, appends `material-disputed`, and returns the target's
standing after the new link. A challenge changes no standing and revokes nothing. Session host and
authorization provenance continue through the existing act annotation.

`withdraw_challenge` owns the corresponding common close: the dispute must still be open and must
be attributed to the caller. It creates and establishes the withdrawal note, adds the `withdraws`
link naming the dispute, records `challenge-withdrawn`, and returns the target's standing in the
same keyed transaction. A withdrawal by somebody else or of a challenge already withdrawn or set
aside forwards before a write so Python keeps its exact refusal.

Rust deliberately forwards before writing when the challenge carries `regarding`, a target or
evidence reference is missing/inert, the values need Python's diagnostics, or the Brain renamed or
lacks the expected ladder/substrate vocabulary.

The post-write read is `standing_many` for the challenged entry. Withdrawal adds point lookup of the
dispute and an indexed scan of `withdraws`/`supports` links to that target. Their cost is independent
of unrelated history. The standing recursive reach
starts from that one id and follows indexed incoming links; its cost is independent of unrelated
history. The door-wide SQL-plan test proves the virtual statements select approved indexes.

Devbox evidence:

- `cargo test -p mentis-server --test turns`: 10 passed. The Python/Rust oracle compares response
  bodies and every SQLite row, including FTS shadow rows; it covers worker/session challenges,
  evidence deduplication, keyed replay/conflict, withdrawal, and forwards that leave the record
  unchanged.
- `cargo test -p mentis-server -F mentis-record/sql-trace --test door_query_plans
  every_statement_the_rust_door_runs_is_scoped_by_an_index -- --exact`: passed.
