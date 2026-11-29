# M5 checkpoint: common material recording in Rust

`record_material` is served on the M2 writer behind
`MENTIS_RUST_WRITES=ladder_writes`. The owned form is a current Kind declaring
`knowing: that|how`, either a body containing exactly one non-blank `text` field or the declared
contextual outcome body (`text`, `result`, boolean `attempted`), and plain held basis references.
Contextual outcomes additionally require a held `outcome_of` and an `in_context` Turn or
Conversation. It writes the material entry, `derived-from` or
`extracted-from` grounds, `material-recorded`, and the optional `produced` edge
inside the same op-key transaction. Worker and hand-started-session grants are
both served.

`propose_material`, the compatibility alias, is also served for the same common body/grounds form
when the Kind is not adoptable. It records the evidence exactly once and reports why no owner
adoption request was opened. An adoptable Kind still forwards before writing until
`request_adoption` and its posted owner question are native in the same transaction.

Persona is record provenance, so this checkpoint adds `persona` to the grant
mirror's identity. Older pushes remain readable because the Rust field defaults
to null. Authority is unchanged: identity routes and attributes the write; it
does not decide permission.

The following still forward before a write: a carried run's contextual-outcome placement, other
richer Kind bodies, artifact byte-range citations, `regarding`, missing or inert basis
diagnostics, and old Brains without the ladder relations. Python continues to
word those validation boundaries.

Evidence on devbox:

- `tests/turns.rs`: Python/Rust steps with equal status/body and every SQLite
  row; owned material forms include replay/conflict, a Persona, two grounds, and a session;
  the session path also owns a contextual outcome and its two context links; richer/cited and
  placement-sensitive forms forward and leave the database unchanged.
- `tests/artifacts.rs`: 2 passed after teaching its all-table comparator to
  encode the FTS shadow tables' binary cells.
- `tests/door_query_plans.rs`: every registered statement remains indexed.
- `front::grants::tests`: 27 passed; the two changed Python mirror shape tests
  pass with Persona absent and present.

This is a write-only checkpoint. It adds no history-dependent read and therefore
no tenfold corpus-size latency path; every validation read is a keyed entry,
definition, expectation, or relation lookup covered by the query-plan guard.
