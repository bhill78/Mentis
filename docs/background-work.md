# Background work in Mentis: what runs without a request, and its bounds

Technical documentation, moved out of `AGENTS.md` on 2026-12-03 (lane govfiles). It describes
what each mechanism does, what starts it, when it stops and how it is bounded; the tests named
under each hold those bounds. It is not governance: what background behaviour Mentis may have
is the owner's to decide through the Brain (Decision "Authority lives in the Brain",
`ent-2e7f73340655`). The owner approved the first two mechanisms for the round-2 modernization
program (O7, 2026-11-10, `docs/modernization/ROUND2-PROGRAM.md` section 9, verbatim): "Approved:
activity-bound backend/capacity refresh and client-side outbox recovery, kept bounded — not
uncontrolled watchdogs, polling loops, or unnecessary background services. [...] Preserve correct
quota-aware runtime selection. An exhausted runtime, such as K3 when its quota is unavailable,
must be represented accurately rather than silently selected as available." That approval was
given for that program's work; it is quoted here as provenance, not as a standing rule.

Where each mechanism came from is given as provenance only.

## Activity-bound runtime maintenance

`mentis.core.service`: `keep_current`, `_backends`, `capacity_prime`. Introduced under O7.

The server keeps MARS's catalogue held so a dispatch never waits on it. It primes once at start.
After that it asks MARS again only while a dispatch happened within `ACTIVE_WINDOW_S`, every
`KEEP_BACKENDS_S`. An idle server asks MARS nothing. Capacity is never read to keep anything
warm: a dispatch starts one read when it begins. One keeper runs per service, and it ends when
the service closes. A failed refresh keeps what is held. It never marks an exhausted runtime as
available. An exhausted runtime (for example K3 without quota) stays reported as exhausted, and
quota-aware selection decides on what MARS reported.

Tests: `tests/test_execution_continuity.py::test_keep_current_*`, `tests/test_bounded_maintenance.py`.

## Client-side durable delivery

`mentis.outbox`, the bridge in `mentis.worker.serve`. Introduced under O7.

A hand-started session keeps each write in a local outbox file under its `op_key` until the
server answers. It resends kept writes only when the session itself acts: at the session's start
(writes from its own earlier, ended sessions) and before its next tool call. Resending stops at
the first answer that is lost again. A refused resend is acknowledged and told to the agent. It
is never tried again. A kept write is given up after `MAX_AGE_S` (7 days). The server records a
keyed write once, however often it arrives (`mentis.opkeys`). There is no timer, thread or
service behind any of this. A dispatched run's bridge follows the same rules with an in-memory
outbox that ends with its process, and keys a write that makes a record by (execution,
operation, arguments) (`worker.write_key`, round 4 C2).

## Delegation recovery at server start

`mentis.web.dispatch.recover_delegations`. Introduced in round 4 (C2, "owner decision 3",
`docs/modernization/CONTRACT.md`).

What starts it: a server starting to serve a Brain, once, after it binds its port and before it
serves a request. It reads only delegations recorded in the last `RECOVERY_WINDOW_S` (24 h) with
no run of the child started or failed since. It starts at most `RECOVERY_LIMIT` (20) per start,
and claims one delegation at most `RECOVERY_ATTEMPTS` (2) times over all starts. What it will not
start (owner Stop on the delegating run, withdrawn or met work, an unread follow-up, a
reassignment, over the limit) it resolves in the record, once.

Also once when the front holding MARS comes back (M1, commit `cb94657b`, 2026-11-28): MARS is
the front's child, so a front that stops ends every run in it. Each run Python held records its
end as `interrupted` (`terminal: "interrupted"`, its work stays open), and when Python's relay
reaches a front again, this pass and the release of held starts below run once, with every bound
unchanged (`web.after_front_restart`).

Tests: `tests/test_delegation_recovery.py`, `tests/test_front_restart_recovery.py`,
`crates/mentis-server/tests/mars_relay.rs` (a killed front).

## Release of starts held for a deployment

`mentis.web.dispatch.release_held`. Introduced with graceful draining (commit `e7a0a75f`,
2026-11-28).

While a server drains (`mentis.web.drain`), child work of the runs it carries starts, and every
other dispatch is recorded as held (`dispatch-held`). What starts a release: the drain ending in
that process (cleared, or past its bound), in the call that observes it, or a server starting to
serve the Brain, once, before it serves a request (before delegation recovery, which leaves held
delegations to it). It reads holds recorded in the last `HOLD_WINDOW_S` (24 h), starts at most
`HOLD_RELEASE_LIMIT` (50) per pass, claims one hold at most once per server process and
`HOLD_RELEASE_ATTEMPTS` (2) times over all, and ends instead (recorded, once) what the owner
stopped, withdrew or met, what was started since, and what is over a limit. No timer or thread.

Tests: `tests/test_graceful_drain.py`, `tests/test_server_drain.py`.

## Scheduled Magnet collection

`mentis.magnet.due`. Introduced for owner request #802 `ent-d8b83ce78ac2` and its correction
`ent-8a4357b5f7fc` (commit `04853f40`); the scheduled-activity credential with commit `ac94723a`
(2026-11-28).

A Magnet whose `collection.mode` is `scheduled` is collected when its already-stored cadence
says it is due. What starts it: a server starting to serve a Brain, once, after it binds its port
and before it serves a request. It stops when the server stops, and its thread never outlives the
process. One pass per `PASS_EVERY_S` (300 s), and a cadence shorter than `CADENCE_LEAST_S` (300 s)
is read as that, so no configuration can ask for a faster pass. Per pass: at most `MAGNETS_MOST`
(5) Magnets, at most `COLLECTIONS_MOST` (5) bound collections refreshed and
`REFRESH_PER_COLLECTION_MOST` (1) refresh of each, counted over all of the pass's due Magnets
together, so two Magnets naming one collection refresh it once between them -- one plan and the
sweep that confirms it, the fetch an owner's sweep already makes, through
`mentis.sources.registry`'s one door and no new acquisition path.

Exactly one recorded collection per cadence slot, which the append-only record enforces and not a
timer: the slot is the operation key (`activation.DUE_OP_PREFIX`), so a collection that is
recorded replays and records nothing a second time. An attempt that is refused or fails records
nothing, so the record cannot bound attempts and the module does: at most
`ATTEMPTS_PER_SLOT_MOST` (2) attempts at one Magnet's slot by one server process, at most one of
them per pass, counted in memory (`attempts_of`, `forget_attempts`) and never written -- after
that the slot is let alone until its cadence gives a new one, and nothing of it survives the
process.

It runs the collection through the one activation path there is (the public door, then preflight
and commit), with every check on that path unchanged. It mints and reads no grant, never touches
`/api/worker`, and presents no owner session: it carries the server's own scheduled-activity
credential (`owner_auth.SCHEDULED_ACTIVITY`), made in memory by the serving process and admitted
on the two private activation steps alone, for a due slot by the recorded author, so it works
with no browser session and a logout does not stop it. The owner revokes it explicitly
(`python -m mentis.owner_auth scheduled revoke`); revoked, nothing is fetched or asked. The author
is read out of the Magnet's own record (the Participant its latest `magnet-extracted` names), so
no Participant is introduced that the Magnet did not already carry. A failed pass changes
nothing: no queue, no backoff, and no second try within the pass. An idle server with no
scheduled Magnet reads the definition catalogue and does nothing else at all.

Tests: `tests/test_magnet_due_runner.py`, `tests/test_scheduled_activity_authority.py`.

## Restart after a consent change

Restarting an execution after a consent change (O2) is one decision per owner action, with a
restart limit. It never overrides an owner's Stop.
