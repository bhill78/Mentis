# M5 checkpoint: suitability proposals in Rust

`propose_suitability` is served on the M2 writer behind
`MENTIS_RUST_WRITES=ladder_writes`. Worker, organising and hand-started-session grants are served.
The grant supplies Participant, execution, runtime, Conversation and carried request; caller values
cannot override that provenance.

The writer transaction validates Python's complete statement shape (`pattern`, `reasoning_max`,
optional runtimes, booleans, basis, evidence and optional predecessor), verifies every evidence id
by indexed operational/entry primary-key lookup, and appends `suitability-proposed` plus the operation
key atomically. The returned proposal never stands and changes no current suitability. Owner
establishment, decline and supersession remain on the owner governance surface.

Evidence on devbox:

- `cargo test -p mentis-server --test turns`: 11 passed. The 185-step Python/Rust oracle includes a
  worker proposal with act and entry evidence, a hand-started-session proposal, spoofed provenance,
  ignored establishment input and validation refusals; every response and SQLite row is equal.
- The focused tenfold guard adds 2,000 unrelated Turns, preserves the exact answer and measures
  best-of-five 4.83 ms before and 4.92 ms after.
- The `sql-trace` door guard plans all 109 distinct statements through approved indexes.
