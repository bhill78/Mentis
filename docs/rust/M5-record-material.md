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

`propose_material`, the compatibility alias, is also served for the same common body/grounds form.
For a non-adoptable Kind it records the evidence exactly once and reports why no owner adoption
request was opened. For an adoptable Kind, the material, established reason note, `proposes` link,
owner-addressed Turn, decision expectation and `adoption-requested` act now share the same keyed
transaction. The ordinary `request_adoption(entry=...)` door owns that same path for already-recorded
material, including the hand-started-session fallback Conversation. Its lookup is FTS-scoped to the
exact standing `Adoption requests` Conversation.

An explicit `replaces` list is native on both doors. References are held and deduplicated in their
first-given order; a dispatched run may name only material delivered to it. Missing
`proposes-to-supersede` links, the request carrying the same ordered predecessors, and the owner ask
commit together. This deliberately corrects Python's `propose_material` alias, which admits
`replaces` but drops it when calling the ladder request: Rust preserves the caller's explicit set.

A common text-bodied revision is native through `request_adoption(of=..., body=...)` and the
dispatched-only `propose_revision` alias. The predecessor must be held and, for a dispatched run,
delivered. The candidate rests on it through `derived-from`; `proposes-to-supersede`, the proposal
link carrying the whole revision in `wording`, and the owner-addressed decision ask commit in the
same keyed transaction. A richer revision body or non-empty `supports_with` stays with Python.

Persona is record provenance, so this checkpoint adds `persona` to the grant
mirror's identity. Older pushes remain readable because the Rust field defaults
to null. Authority is unchanged: identity routes and attributes the write; it
does not decide permission.

The following still forward before a write: a carried run's contextual-outcome placement, other
richer Kind bodies, artifact byte-range citations, `regarding`, missing or inert basis diagnostics,
richer revision adoption and revision evidence, inferred predecessors when no explicit `replaces`
set is given, and old Brains without the ladder relations. Python continues to word those validation
boundaries.

Evidence on devbox:

- `tests/turns.rs`: Python/Rust steps with equal status/body and every SQLite
  row; owned material forms include replay/conflict, a Persona, two grounds, and a session;
  the session path also owns a contextual outcome and its two context links; worker and session
  adoption cover both the ordinary door and the compatibility alias, including a worker confined to
  a delivered explicit predecessor; richer/cited, revision, inferred-predecessor and
  placement-sensitive forms forward and leave the database unchanged.
- `tests/artifacts.rs`: 2 passed after teaching its all-table comparator to
  encode the FTS shadow tables' binary cells.
- `tests/door_query_plans.rs`: every registered statement remains indexed.
- `front::grants::tests`: 27 passed; the two changed Python mirror shape tests
  pass with Persona absent and present.

The adoption-home lookup is an FTS5 query followed by exact current-standing validation. Its
tenfold guard adds 2,000 unrelated Turns, requires the same existing-request answer, and measured
6.32 ms before versus 6.26 ms after. Every other validation read is a keyed entry, definition,
expectation, or relation lookup covered by the query-plan guard.

The explicit-replacement guard performs the same request before and after 2,000 unrelated Turns;
its predecessor and existing proposal reads are keyed by entry or indexed outgoing links.

The revision guard records the same candidate and request before and after 2,000 unrelated Turns;
on the permitted Windows check it measured 14.66 ms before versus 44.19 ms after. Its predecessor,
definition, standing and proposal reads are point or indexed-link reads.
