# Background work in native coordination: what starts it, when it stops, how much

Owner directions 2026-12-03 14:35 (dependency-driven suspension and release) and 15:00
(dependency-aware coordination; the liveness supervisor (c) and bounded continuation (d) authorized
as designed in the lane's `DESIGN-c-d.md`). `AGENTS.md` "Background work" lists each mechanism
beside the earlier approved ones; this file states their bounds and the tests of those bounds.

Nothing here reasons about work. Each mechanism reads the record, writes at most a few acts that
say what it did and why, and either starts a run through the one native dispatch door or puts one
question to a Participant who can decide. Every act is in the record; every count below is read
from the record, so a server restart does not reset it.

## 1. Dependency release (no polling)

A dependency is a `work-awaited` act (`await_work`, or `coordinate_work` action `hold`).
Work that waits on something outstanding is **suspended**: no mechanism starts it, and no run is
spent rediscovering that it still waits.

- **What releases it**: an event on the dependency's own record, never a timer --
  - a run of the dependency ending (`resumption::after_run`, unchanged);
  - a claim of met on the dependency reconciled after its run ended -- by a review verdict, the
    owner's answer, or the reconciliation every commit already triggers
    (`resumption::after_change`, `Change::ClaimReconciled`);
  - the owner stopping the dependency (`after_change`, `Change::OwnerStopped`).
- **Bound**: one claim per (waiting work, changed request) through the existing `claim` guard: the
  `work-resumed` act is written at most once, whoever else asks; a waiter that still waits on
  something else is not resumed and nothing is written for it. Each event asks once; nothing
  retries. `context: invalidated` on the hold makes the released run start in a fresh runtime
  session (`mars::continuity`), composed from the record as it then is.
- **Tests**: `tests/resumption.rs`
  `a_dependency_changing_outside_a_run_resumes_what_waited_once`.

## 2. Routing a suspension to the coordinator (once per wait)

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

## 3. (c) The liveness pass (`supervision.rs`)

- **What starts it**: a server starting to serve a Brain with native dispatch: once, after held
  starts are released, delegations recovered and pending claims reconciled; then once every
  `PASS_EVERY_S` = **900 s** on one thread that ends with the process. The owner may ask for one
  pass now (`POST /api/supervision` `{}`), with the same bounds.
- **When it stops**: with the process. The owner turns it off and on with
  `POST /api/supervision` `{"enabled": false|true, "because": "..."}` (`supervision-set`); off, a
  pass reads that one act and nothing else. A pass that errors writes nothing more and waits for
  the next pass: no retry within a pass, no queue, no backoff.
- **What it reads**: the newest `READ_MOST` = **200** requests recorded within `WINDOW_S` =
  **72 h** (one `LIMIT 200` read on the act index), in chunks of 20 per writer transaction so the
  writer is never held long.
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
- **What it may do, per pass at most `ACT_MOST` = 5 requests, one decision each**: record an
  abandoned run's end (`delivery-failed`, `terminal: interrupted`, cause `environment`), and
  continue the work through the native dispatch door, at most `RELAUNCH_ATTEMPTS` = **2** times per
  request over all passes and restarts (`work-supervised` acts with `action: relaunch`). After
  that, one question per stall (`work-supervised` `action: asked`, never twice for one basis): to
  the Work's coordinator, else the owner.
- **What it may not do**: decide scope, change a Workflow, consent, grants or coordination,
  override an owner's Stop, touch met, withdrawn, suspended or asking work, or act outside the
  window. It never writes governance.
- **Tests**: `tests/supervision.rs` (`the_liveness_pass_keeps_to_its_bounds`: one pass acts on at
  most 5, a stall is acted on once, no request is continued more than twice over ten passes, off
  means nothing is read or written; `a_run_this_process_holds_or_began_is_never_abandoned`;
  `a_pass_is_never_sooner_than_its_cadence`); `door_query_plans` plans both reads.

## 4. (d) Bounded continuation of a long-running assignment (`dependency.rs`)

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

## Causes

Acts these mechanisms write carry `detail.causes` in the outcomecause shape
(`[{kind, certainty, recorded_by, evidence}]`): a dependency hold, restart or routing is
`coordination`, never a model's failure; an abandoned run is `environment`. Each cause is a
`certainty: "finding"` with ONE evidence record id; an act with several evidence records carries one
cause per record (the shape outcomecause owns and its readers keep).
