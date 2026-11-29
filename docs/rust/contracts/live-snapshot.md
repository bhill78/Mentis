# Contract: live run state (the poller of `GET /private/live` is removed)

Code: `crates/mentis-server/src/front/snapshot.rs` (what a read and a pulse are told),
`crates/mentis-server/src/mars/runs.rs` (what is held), `crates/mentis-server/src/live.rs` (the
pulse's words). Governed by section 3.3 of `adm-56082aa297b0`.

**It is never used for authority or a write decision.**

## Where live state comes from (M1, 2026-11-28)

**The front is MARS's parent and holds run state itself** (`mars::runs::Runs`): what MARS reports,
observed from the ACP the front relays, and what the dispatcher decided, told by Python on the relay
as one `_mentis/live` notification whenever it changes (`MentisService.live_dispatch`, interim until
M4). **Nothing asks Python for live state.**

**The poller is removed (done, 2026-11-28).** `--mars` is required of every front, so no launch path
leaves Python as MARS's parent behind a front. The front's poll loop and its timings, the snapshot
envelope it decoded, the stale and unavailable states it derived, and Python's `_LiveSnapshots`, its
byte cap on the added fields and its `/private/live` route are all deleted. Python alone still says
its own pulse token (`web._live_hash`), which only a client of Python alone compares.

## Freshness and the pulse token

`"<durable>/<live>"`, built by `pulse_token`. The durable half is the front's own read and is never
held up. **The live half is always fresh:** the twelve hex digits of the SHA-256 of the front's
stable encoding of what it holds (`mentis-live/1`: instances, each run's marks sorted by run, live
executions), **not Python's `repr`**, since a token is only ever compared with one from the same
server. A fresh answer has Python's shape exactly: no `live` member is added.

So a reader rereads once per live change and never for Python: Python stalled, suspended or slow
changes nothing; Python killed takes what its dispatcher said with its relay connection, which is at
most one change of hash. Tests: `tests/front/test_live_snapshot.py` (row K under M1),
`crates/mentis-server/tests/front.rs`, `front::snapshot`'s own.

**Reads never forward for their live half (M0, kept under M1).** The front hands each route that
shows live state a tolerant overlay (`Snapshots::for_read`, `Overlay::tolerant`): where a strict
overlay would forward -- no marker, a marker before the read's position, or a field the read needs
missing -- it answers from what is held and the route adds `live: {state: "stale", age_ms}`. A
coherent answer is still Python's bytes, with no `live`. With the front holding MARS, live state is
never stale by age and never unavailable for Python's sake, so that mark is the only one left. A read
that meets a full foreground pool, or runs out of its scope's time, is tried again on Rust's own
record within its lane's read patience (8 s for the screen) and is then answered busy, never
forwarded (`route-table.md`, "Forwards, by class"). Tests: `live_seam.rs`
`r4_2_routes_answer_a_markerless_overlay_and_mark_only_what_it_changed`,
`held_live_state_is_answered_from_and_marked_never_forwarded`,
`a_busy_record_is_waited_on_and_answered_within_the_budget_not_forwarded`; the measurement
`forwards_under_a_slow_python`.

## Coherence with a durable read

Live state is always fresh here, and that alone does not make an overlay coherent with a newer durable read. Each time a read is given an overlay (`Snapshots::overlay()`), the front samples the durable position first and copies the live rows from `Runs` after, and the sample is that overlay's marker. `Position` is three independent maxima and has no total ordering, so the read is "after" the overlay (and the overlay is "before" the read) when **any** component of the read's position is greater than the matching component of the marker. A record that can't be read gives the overlay no marker. If an overlay entry would change a Rust read's answer and the overlay has no marker or is before the durable position used by the read, the route forwards to Python. An overlay that makes no difference may be ignored; the durable answer does not forward merely because the record advanced. A durable change landing between the sample and the copy is after the marker, so the read it changes forwards.

This rule covers `/api/conversations`' live count, entries `_live` adds that the durable Fluid conversation rows do not cover, expectation `live_execution`, `/api/activity`, and the `RUNNING` lines in full `/api/brain` and brain-scope `/api/context`. R4.1 owns the comparable overlay-position/read-position seam. **Below, "poll" is the overlay a read was given, and its marker is the position sampled before that overlay's rows were copied**: the words are R4.1's, from when the rows came from a poll of Python, and the rules are unchanged.

`mentis_ops::overlay` holds this rule against ordinary safe route code, within the
limits below. `Snapshots::overlay()` always gives an `Overlay`. A route cannot read the rows it carries except
through the operations below: `Runs` and `Snapshots` neither print, serialize nor compare them, and
`front::snapshot` projects them only into a redacted `Overlay`.

Coherence is bound to the durable read, not to a public `Position`. Inside
`mentis-ops`, an op mints an opaque `ReadToken<'scope>` from the `ReadScope` it was handed.
The constructor and token fields are crate-private, the token has no `Deserialize`, and its
lifetime borrows that scope. Server code cannot build one from `ReadAnswer::as_of`, construct one
directly, or keep one after the scope. `Overlay::coherent_with` is private. `LiveSnapshotRead` is
the executable seam proof: public `run` gives it a real scope, it performs any durable query first,
then calls the real crate-private `read_token` and applies one fixed projection.

| The read | The call inside its op | Forwards (`OpError::NotOwned`) when |
|---|---|---|
| Shows the lists, such as `/api/activity` and the `RUNNING` lines | `overlay.active_executions(&read)?`, `overlay.run_observations(&read)?` | The field is absent, or the poll has no marker or is before the token's real read |
| `/api/conversations` live counts | `overlay.conversation_counts(&read, durable_counts)?` | The field is absent; or a changed count comes from a markerless or behind poll |
| Fluid `_live` compare-first step | `overlay.live_workers_changed(&read, &open_runs, &durable_workers)?`; only `true` then reads both lists with the first row's calls | Either field is absent; or a changed worker map comes from a markerless or behind poll |
| Expectation `live_execution` | `overlay.live_execution(&state, &read)?`, then `.as_bool()?` or `.refs()?` | The field is absent; or the poll is markerless or behind and only the overlay changes the requested boolean/list |

These are the only comparisons. There is no general callback: `work_out`, `Unsettled`,
`Durable`, `Absent`, and the panic catcher do not exist. Therefore no public signature runs
caller code while lending it an unchecked list, and neither the static-exfiltration nor panic-hook
consumer has a method to call. Compile-fail doctests cover both old consumer names, passing a
`Position` where a token is required, the known name `ReadToken::new`, `LiveSnapshot`
serialization/comparison, and `Overlay`/`LiveExecution` comparison. They do **not** prove that no
unknown public minter exists. A compile-time function-pointer assertion checks that the real
crate-private `read_token` returns the lifetime it borrows, and a compile-fail doctest checks that
the token's marker is invariant in that lifetime.
`Overlay` and `LiveExecution` keep redacted `Debug` and no `PartialEq`.

`LiveProjection::ActiveRows` and `LiveProjection::RunRows` are new R4.1 seam-test
projections. The first returns the whole decoded `active_executions` row vector and the second
returns the whole decoded `run_observations` map. No production route calls either one yet; later
route operations may call them only through `LiveSnapshotRead` and `mentis_ops::run`, so their
durable scope mints the coherence token. They are public because Cargo integration tests are
separate crates, not as a second route API.

**What is still not enforced:**

- **Deliberate forgery.** A deliberately lying `ReadScope` or `RecordReader`, a forged marker via
  the explicitly named cross-crate decoder hook, or a real older scope gets past the guard. The
  token trusts `scope.position()`. `State`, `Polled`, and `State::apply` are module-private, so
  ordinary external code cannot inject `Polled::Good(snapshot, Some(position))` and ask that state
  for an overlay. Because `ActiveRows` and `RunRows` are fixed public projections, a forged marker
  can return the whole decoded `active_executions` rows or `run_observations` map through
  `mentis_ops::run`, not merely a count or comparison bit. These remaining cases are outside the
  honest-route threat model.
- **`unsafe`.** `mentis-ops` forbids unsafe code, but unsafe code anywhere else, including
  `mentis-server`, can manufacture a token or violate its memory boundary.
- **The outcome reveals one required bit.** Forward versus answer says whether the fixed comparison
  changed the durable answer. The rule requires that distinction so a truly unchanged answer can
  return unchanged.
- **`live_execution` trusts its `ExpectationState` input.** An op could supply a made-up state to
  probe that one required bit. The method still never yields its references from an incoherent poll.
- **The durable value is the op's word.** The guard does not validate a supplied durable count,
  open-run list, worker map or expectation state. It only decides whether the fixed comparison's
  live contribution may be used. Those arguments cannot carry either decoded live list into the
  call because the comparisons are implemented inside `overlay`.
- **Repeated calls are an oracle.** Calls to `conversation_counts`, `live_workers_changed` and
  `live_execution` can be repeated with chosen durable inputs to recover more than one bit. The
  caller need not be inside `mentis-ops`: ordinary safe server code holding an `Overlay` and a
  `RecordReader` can repeatedly call public `mentis_ops::run` with public `LiveSnapshotRead`, which
  mints each token internally. It still gets only the fixed projection's answer or a forward.
- **An overlay is for one read.** It must be obtained immediately before that read and dropped
  afterwards. A held `Overlay` keeps answering after the front snapshot's freshness has ended;
  the type does not carry a clock and does not enforce this lifetime.
- **A row from a coherent poll is an ordinary row.** `ActiveExecution` and `RunObservation` keep
  their `Debug`, `Clone`, and serialization for reads whose answers show them.

Globals, files, threads, output, and panic hooks are no longer a separate accidental safe-code exception:
there is no caller callback receiving an unchecked list. Route access to the decode fields is also
closed through ordinary field access and representation traits. The state-application path is
module-private; deliberate unsafe access and the public cross-crate decoder hook remain stated
limits above.

Acceptance tests both directions through live state held as a front holds it, real Python producers, public
`mentis_ops::run`, and `LiveSnapshotRead` (`tests/live_seam.rs`): a durable end landing after an overlay was given forwards
when the old overlay changes the answer, while a moved record whose overlay makes no difference
does not. They also test the deliberate window after `end_execution` and before its durable end,
the correcting reread, exact active rows and each run's dispatched members from the real
dispatcher's word (including order, permissions, tooling, `ended_at` and `consent_applied`; what
MARS reports of a run is `mars_relay.rs`'s and `feed_parity.rs`'s), markerless forwarding through all eight fixed paths, behind-poll forwarding for both whole-row
projections, and the raw two-reference, overlay-only and
durable-only unions plus their booleans. The hand-built
matrix remains additional guard coverage, not the parity proof. The review did not trace the
`record_delivery` exception path far enough to verify that a durable end follows when
`record_delivery` raises; that exception remains unverified.

## When the front restarts

What is held is the front's memory, so it starts with nothing held, which is fresh and empty, and
MARS's runs end with the front (`contracts/launcher.md`, M1). The dispatcher tells the new front its
state when its relay reaches it again.
