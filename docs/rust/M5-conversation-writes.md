# M5 checkpoint: opening Conversations and Topics in Rust

`open_conversation` is served by the M2 writer behind
`MENTIS_RUST_WRITES=conversation_writes`. In one keyed transaction it creates and establishes the
Conversation, joins the caller through `participates-in`, and records `conversation-opened` in the
new Conversation while preserving the carried request and the originating Conversation as its
causal boundary.

`open_topic` is served by the same family. A carried organiser opens it in the grant's current
Conversation. A hand-started session may name only a Conversation that the same execution opened;
that placement is proven from the indexed act record rather than trusted from the request. The
writer creates and establishes the Topic, files it with `topic-of`, and records `topic-opened`
atomically.

Both carried organising grants and hand-started sessions are native. Organising permission is read
from the record inside the writer transaction, including the owner's later widening or narrowing;
the mirror is not authority. Name/body shapes that need Python's compatibility diagnostics forward
before the first row is appended.

Evidence on devbox:

- `cargo test -p mentis-server --test turns`: 14 passed. The 197-step Python/Rust oracle covers
  carried organisers and sessions for both doors, comparing response and every SQLite row.
- The Topic-placement tenfold guard adds 2,000 unrelated Turns, requires the exact same answer,
  and measured 12.53 ms before versus 30.25 ms after. The Conversation-authority guard remains.
- The door-wide `sql-trace` EXPLAIN guard passes. Current authority is reached through indexed
  expectation/child/actor reads; the write adds no unscoped statement.

Other Conversation posting/governance writers remain explicit M5 work.
