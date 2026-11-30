# M4: execution telemetry parity and explicit placement

What the native dispatcher records at a run's start and end, measured against the retained Python
dispatcher, and how a request names where it runs. State on branch `rust-m4-select`, 2026-11-30.

## The oracle

`crates/mentis-server/tests/native_telemetry.rs` dispatches ONE scripted MARS transcript twice, from
the same seeded Brain at the same path:

- through Python: `mentis.web.dispatch.dispatch` with the real `MarsExecution`
  (`tests/support/native_telemetry_e2e_side.py dispatch`);
- through Rust: the launch-selected native dispatch behind the front (`MENTIS_DISPATCH=rust`).

Both talk ACP to `tests/fakes/mars_telemetry_stand_in.py`, which reports everything an end act keeps:
session `_meta` (`mars/timing`, `mars/resume`, `mars/tooling`), thought and message chunks, tool calls
with `mars/tool` parent and worker facts and a credential to redact, a context reading, and the turn's
`mars/usage` (tokens, tokens_cover, per-model rows, cost, context). Seven endings: `returned`,
`rate_limited`, `backend_exited`, `auth_required`, `option_rejected`, `permission_denied`,
`turn_timeout`.

The run's `execution-started` act and its `result-returned` / `delivery-failed` act are then read out
of each Brain and compared field by field: act, actor, Conversation, Turn, execution, runtime, cause,
`because` and the whole `detail`. Only what cannot be equal is named first: record ids (by role), wall-clock
instants, and the stand-in's process id. Key order is not a parity matter: the record stores every
detail with sorted keys, whichever language wrote it. The acts recorded after the start are compared
in order as well.

The readers are compared too, each over the Brain as it was recorded: `mentis.evidence.per_execution`,
`report` and `failure_class`, and `operational.runs.recorded_end`. For all seven endings a native run
reads exactly as the Python one does, except `recorded_end.runtime_evidence.tooling` (the open
tooling-record difference below).

Nothing of the dispatcher is copied into the test. (An earlier unit "oracle" re-assembled the detail
in Python by hand and fed both sides a hand-built start act; it agreed with itself while the
production path differed, and was removed.)

## What matches

For all seven endings, natively and in Python alike: `terminal`, `error`, `exit_code`, `timed_out`,
`because`, `notes`, `selected`, `requested_*`, `collected_text*`, `reply_turn`, `response_owner`,
`returned_artifacts`, `tool_calls` (id, title redacted, kind, status, locations, name, `parent`,
`worker`, `worker_done`, `open_at_end`), `tool_calls_observable`, `native_workers` (with `calls_seen`),
`tokens`, `tokens_cover`, `tokens_by_model`, `cost`, `context_used`, `context_size`, the usage scalars
(`used`, `size`), `observed_model` / `_how` / `_why_not`, `observed_effort` / `_why_not`,
`observed_provider` / `_how`, `session_ref`, `runtime_session` (token, backend, supported and the
basis members other than the three below), `timing.triggered_at` / `dispatch_began` /
`selection_started` / `selection_done` / `ended` / `prompt_sent` / `first_event` / `last_event` /
`mars` (the same instants named the same way; their values are each run's own clock), and in `runtime_evidence`: `stop_reason`, `error_kind`, `error`,
`backend_exit_code`, `stderr_tail` (redacted), `session_id`, `started_at`, `finished_at`,
`retry_after_s`, `resets_at`, `option`, `offered`, `denied`, `runtime_session`, `mcp`.

## Accepted and open differences

The authoritative lists are `ACCEPTED` and `OPEN` in
`crates/mentis-server/tests/support/native_telemetry_e2e_side.py`, by EXACT path, each with its reason.
The oracle is exhaustive (review of 2026-11-30 08:25): no prefix masks another path; ids are named
by their role in each Brain (act name and ordinal, entry definition and ordinal, execution and its
eight-character prefix), so a reference to the wrong record differs; the ORDER of every two
instants both sides record is compared; every act after the start, the reply Turn and the prompt
each run received are compared; a listed path no case shows any more fails the test.

Accepted, in short: Python's event-loop instant (`timing.loop_entered`); `reasoning_items` (native
counts `agent_thought_chunk` updates, Python null); the native admission projection and selection
words; the step NAMES of each dispatcher's reads before selection (Python times each read, native
reads them in one admission transaction), `condensed` (no separate pass natively) and
`start_committed` (native commits the start at the first-send gate); the native node-then-runtime
selection record kept beside Python's.

Closed on 2026-11-30: `started_recorded`, `session_opened`, `perform_called`, `connected` (native
boundary instants, `mars::OutcomeClock`); the start's instant after selection; composition steps on
the end act; field provenance (`mars/provenance.rs`); tier routing (`routing_now`); the session
context's managed digest; the reply's `said_span`/`appended`, claim line by alias and `written_by`;
`expectation-met`'s shape; the managed audit's `prepared` stage.

Open, in short: the PROMPT (native `mars/prompt.rs` is far shorter than Python's payload), Mentis's
tooling record, the reply's render check, the session's Workflow-line signature (native has no
Workflow-change handling), the managed audit's details, and Python's selection candidate account.

Not covered by the transcript yet: `audit` (compiled permission rules), `terminated_by` with a matching
process name, `continuity` on a resumed run, a respond-owned end (`final_text`,
`exit_outcome_unapplied`), `incomplete` (`mars/background`, `mars/workspace`), `consent_applied`, a
reported `mars/mcp`. The native code for each exists (`mars/evidence.rs`) and is unit-tested against
hand-written expectations only.

## Naming where a request runs

A request names its runtime, and now its execution node, in its recorded `constraints`
(`constraints.node`, with `field_sources.node = "named"`), written identically by the native post
(`agent_post.rs`, spec member `node`) and by Python's `constraint_of`. Native admission reads it,
the hand-off gives it to `selection::Request.node`, and the start records `requested_node`.

- The name is a node id, `local`, or the label a linked node gave (its host name). One label on two
  linked nodes is refused: name one by id.
- A named node is that node or a refusal, recorded before any run starts (`delivery-failed`,
  `stage: selection-or-summon`, `requested.node`): not linked (saying what is), or it offers no
  eligible runtime of the name asked.
- A named runtime is that runtime or a refusal; it is never replaced.
- Authentication that cannot be known before a prompt: MARS's actual failure is recorded
  (`runtime_evidence.error_kind: auth_required`) and holds that (node, runtime). While held it is not
  eligible, named or not; the refusal says so. The hold ends with a later run there that reports done,
  with its cooldown, or when the runtime reports itself signed in (`authenticated: true`).

Tests: `mars::selection` unit tests (by id and by label, a runtime the node lacks, unlinked,
ambiguous label, held when named, a hold lifted by the runtime's own report),
`tests/native_named_node.rs` (record to selection through the production hand-off), and two posts in
the `agent_post` oracle (Python and Rust record the same `constraints`).
