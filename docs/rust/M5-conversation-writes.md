# M5 checkpoint: opening Conversations in Rust

`open_conversation` is served by the M2 writer behind
`MENTIS_RUST_WRITES=conversation_writes`. In one keyed transaction it creates and establishes the
Conversation, joins the caller through `participates-in`, and records `conversation-opened` in the
new Conversation while preserving the carried request and the originating Conversation as its
causal boundary.

Both carried organising grants and hand-started sessions are native. Organising permission is read
from the record inside the writer transaction, including the owner's later widening or narrowing;
the mirror is not authority. Name/body shapes that need Python's compatibility diagnostics forward
before the first row is appended.

Evidence on devbox:

- `cargo test -p mentis-server --test turns`: 13 passed. The 195-step Python/Rust oracle covers a
  carried organiser and a session, comparing response and every SQLite row.
- The tenfold guard adds 2,000 unrelated Turns, requires the exact same answer, and measured
  19.96 ms before versus 36.77 ms after.
- The door-wide `sql-trace` EXPLAIN guard passes. Current authority is reached through indexed
  expectation/child/actor reads; the write adds no unscoped statement.

`open_topic` and other Conversation posting/governance writers remain explicit M5 work.
