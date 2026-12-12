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

## Native coordination: dependency release, routing, liveness pass, bounded continuation

Owner directions 2026-12-03 14:35 (dependency-driven suspension and release) and 15:00
(dependency-aware coordination; the liveness supervisor (c) and bounded continuation (d) authorized
as designed in the lane's `DESIGN-c-d.md`). This section states their bounds and the tests of
those bounds.

Nothing here reasons about work. Each mechanism reads the record, writes at most a few acts that
say what it did and why, and either starts a run through the one native dispatch door or puts one
question to a Participant who can decide. Every act is in the record; every count below is read
from the record, so a server restart does not reset it.

### 1. Dependency release (no polling)

A dependency is a `work-awaited` act (`await_work`, or `coordinate_work` action `hold`).
Work that waits on something outstanding is **suspended**: no mechanism starts it, and no run is
spent rediscovering that it still waits.

- **What releases it**: an event on the dependency's own record, never a timer --
  - a run of the dependency ending (`resumption::after_run`, unchanged);
  - a claim of met on the dependency reconciled after its run ended -- by a review verdict, the
    owner's answer, or the reconciliation every commit already triggers
    (`resumption::after_change`, `Change::ClaimReconciled`);
  - the owner stopping the dependency (`after_change`, `Change::OwnerStopped`). Awaited work the
    owner stopped, with no run of it going, holds nobody (`Reading::stopped_awaited`), even with a
    question of its own still open (which keeps it from reading as ended as Python reads it); the
    waiter is told the change `owner-stopped`, and it may be restarted. Found by the e2e on TEST
    (S2b, 2026-12-03): before this, such a waiter stayed suspended for good.
    The owner's stop holds the stopped request and all work under it, and every one of them is a
    changed dependency: the route asks after each (`OwnerStopped::held`), so a waiter on a child of
    the stopped work is released too, while a waiter under the stopped work stays held (rev2, F1).
- **Bound**: one claim per (waiting work, changed request) through the existing `claim` guard: the
  `work-resumed` act is written at most once, whoever else asks; a waiter that still waits on
  something else is not resumed and nothing is written for it. Each event asks once; nothing
  retries. `context: invalidated` on the hold makes the released run start in a fresh runtime
  session (`mars::continuity`), composed from the record as it then is.
- **Tests**: `tests/resumption.rs`
  `a_dependency_changing_outside_a_run_resumes_what_waited_once`,
  `the_owner_stopping_awaited_work_resumes_what_waited_once`,
  `work_waiting_only_on_stopped_work_may_be_restarted`.

### 2. Routing a suspension to the coordinator (once per wait)

- **What starts it**: a run's end (`front/dispatch.rs` `coordinate_after`, after resumption).
- **What it does**: if the ended run's work now waits on a dependency declared since the last
  routing, and its Work has a recorded coordinator who neither carries the work nor declared the
  wait, it puts one request to the coordinator (a post addressed to them and an expectation of
  them, raised under the work) and records `dependency-routed`. An agent coordinator's request is
  dispatched; a person's is carried by them (Needs You). No coordinator: nothing (the owner's
  views show the suspension, and delegated work already resumes its delegator at its run's end).
- **Bound**: at most one request per run end, and each `work-awaited` act is routed at most once
  ever (`dependency-routed.detail.waits`).
- **Tests**: `tests/turns.rs` `coordinate_work_holds_restarts_and_routes_only_as_the_record_allows`.

### 3. (c) The liveness pass (`supervision.rs`)

- **What starts it**: a server starting to serve a Brain with native dispatch: once, after held
  starts are released, delegations recovered and pending claims reconciled; then once every
  `PASS_EVERY_S` = **900 s** on one thread that ends with the process. The owner may ask for one
  pass now (`POST /api/supervision` `{}`), with the same bounds.
- **When it stops**: with the process. The owner turns it off and on with
  `POST /api/supervision` `{"enabled": false|true, "because": "..."}` (`supervision-set`); off, a
  pass reads that one act and nothing else. A pass that errors writes nothing more and waits for
  the next pass: no retry within a pass, no queue, no backoff.
- **What it reads**: first, every start in this process's bounded active-run registry, by its unique
  indexed id and then its request id; then the newest `READ_MOST` = **200** requests recorded within
  `WINDOW_S` = **72 h** (one `LIMIT 200` read on the act index), in chunks of 20 per writer
  transaction so the writer is never held long. The 200/72 h bounds limit ordinary recovery, not
  the liveness check of a run the process still claims to hold.
- **What it acts on**: a request that is not met, withdrawn, owner-stopped, suspended on a
  dependency or waiting on a question, and is stalled: its run is **abandoned** (the record says
  it is going, this process does not hold it, and it began before this process did -- the process
  start is taken before the startup release, recovery and reconciliation dispatch anything, so a
  run they start is never called abandoned); or its last
  run ended `interrupted` or on capacity more than `QUIET_S` = **1800 s** ago with nothing since;
  or it was resumed more than 1800 s ago and nothing started; or a bounded continuation
  (`work-continued`, part (d)) was recorded more than its pause + 1800 s ago and nothing started
  (its start was lost to a server restart). A stall already acted on (same basis) is passed over
  without counting against the pass's bound.
- **Stale process-owned runs**: process ownership is not liveness by itself. The front supplies
  each owned start with its latest MARS event time (or its open time before the first event). With
  no runtime event for `HELD_STALE_S` = **1800 s**, the pass records the stall as Activity / Needs
  You and then asks the front to cancel that exact run. A learning evaluation is a small bounded
  reading and uses `LEARNING_STALE_S` = **300 s**. This check comes before the durable Work-state
  exclusions above because a stale live-registry entry can outlast a claim or other recorded state;
  it must not count as live forever or hold a deployment drain.
- **What it may do, per pass at most `ACT_MOST` = 5 requests, one decision each**: record an
  abandoned run's end (`delivery-failed`, `terminal: interrupted`, cause `environment`), and
  continue the work through the native dispatch door, at most `RELAUNCH_ATTEMPTS` = **2** times per
  request over all passes and restarts (`work-supervised` acts with `action: relaunch`). The
  relaunched run is told so first (`admission::restarted`): the liveness pass continued it, why,
  and that it checks the record for what earlier runs did before repeating a step (S5 on TEST:
  without it the agent began its interrupted 1500 s step again). It is told a run was interrupted
  only when the basis is an abandoned start or a failed end; a lost bounded continuation is told
  its continuation was recorded but no run of it started. After
  that, one question per stall (`work-supervised` `action: asked`, never twice for one basis): to
  the Work's coordinator, else the owner. A stale process-owned run is cancelled only after this
  durable report commits.
- **What it may not do**: decide scope, change a Workflow, grants or coordination,
  override an owner's Stop, touch met, withdrawn, suspended or asking work, or act outside the
  window except to report/cancel a stale process-owned run. It never writes governance.
- **Work somebody already went on with** (`succession.rs`, roadmap E13): before continuing stopped
  work by itself the pass reads what the owner, or whoever asked for it, recorded as continuing it
  or the work it was handed out under, since it stopped. Taken over -- continued
  to the Participant who carries it and handed back there, or continued by name (a delegation's
  `relation: continues`) and met: recorded `action: left` with `continued_by`, not run again. Still
  going: nothing is recorded, and the next pass reads it again (asked before it leaves the window).
  Ended without the record saying whether this work was done there -- put to another Participant, or
  its carrier given some piece under a continuation of the work above: asked once, not run twice.
  A continuation with nothing for its carrier does not concern it. No Work is closed by any of it, and anybody may still continue the work by hand.
- **Questions whose premise ended**: a pass first lapses (`expectation-met`, `lapsed.reason:
  premise-ended`) the system's own open questions -- stopped work, an ended contract, a suspension --
  when the work was met, withdrawn, stopped by the owner, ran again, returned, was taken over, or no
  longer waits. It reads the work asked about by the newest 200 acts of each kind. A run's end does
  the same for the work above it (`dependency::after_end`), so a question closes then rather than at
  the next pass. Questions agents or the owner asked are never touched.
- **Tests**: `tests/supervision.rs` (`the_liveness_pass_keeps_to_its_bounds`: one pass acts on at
  most 5, a stall is acted on once, no request is continued more than twice over ten passes, off
  means nothing is read or written; `a_run_this_process_holds_or_began_is_never_abandoned`;
  `a_pass_is_never_sooner_than_its_cadence`; `a_held_run_with_no_runtime_event_is_reported_stale_and_cancelled`;
  `a_stale_held_run_is_checked_after_its_request_leaves_the_newest_200`;
  `a_stale_held_run_is_checked_after_its_request_leaves_the_72_hour_window`;
  `an_idle_learning_evaluation_does_not_linger_as_a_running_run`); `door_query_plans` plans both reads.

### 4. (d) Bounded continuation of a long-running assignment (`dependency.rs`)

- **What starts it**: an explicit `assignment-bounded` act on a request, by the owner
  (`POST /api/work/<request>/coordinate` `{"action": "bound", ...}`) or by its Work's coordinator
  holding `coordinate` (`coordinate_work`). Nothing is inferred from wording.
- **Bound (stated, refused past it)**: `deadline_s` <= **72 h** after the act, `runs_most` <=
  **20** continuations (so at most 21 runs with the first), `pause_s` >= **60 s** between runs. It has no timer of its own: it acts only at the end of
  a run of that request, at most once per end, and the pause is held by that run end's own task.
- **When it continues**: the run ended, the work is open, no run of it is going or about to start,
  it waits on nothing and asks nothing, the deadline has not passed and fewer than `runs_most`
  continuations were made under the contract: one `work-continued` act, then one dispatch after
  the pause.
- **When it stops**: met, withdrawn, owner-stopped, `runs_most` reached, deadline passed, two
  consecutive failed ends for the same reason, or `unbound`/a newer contract. It records one
  `assignment-ended` with the reason and, unless the work is done or stopped, puts one question to
  the coordinator (else the owner). A restart of the server during a pause loses that one start;
  the `work-continued` act stays in the record unstarted, and the liveness pass continues it once
  it is older than its pause + `QUIET_S` (within the pass's own bounds:
  `a_lost_continuation_is_seen_by_the_pass`).
- **Tests**: `tests/supervision.rs` `a_continuation_contract_keeps_to_its_bound`; `tests/turns.rs`
  (a contract never continues work that waits on something; refused past its ceilings).

### Causes

Acts these mechanisms write carry `detail.causes` in the outcomecause shape
(`[{kind, certainty, recorded_by, evidence}]`): a dependency hold, restart or routing is
`coordination`, never a model's failure; an abandoned run is `environment`. Each cause is a
`certainty: "finding"` with ONE evidence record id; an act with several evidence records carries one
cause per record (the shape outcomecause owns and its readers keep).
