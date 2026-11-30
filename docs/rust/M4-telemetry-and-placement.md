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

## Accepted differences (by design)

| Path | Why |
| --- | --- |
| `end.detail.timing.loop_entered`, `.connected`, `.perform_called` | instants of Python's own event loop; the native dispatcher has no such loop or queue |
| `end.detail.reasoning_items` | Python records null under MARS; native has counted `agent_thought_chunk` updates since M4's first end act |
| `start.detail.selection`, `.selection_inputs`, `.selection_because`, `.dispatch_admission` | native selection is node first, then runtime, and records that decision in its own shape |
| `start.detail.timing.steps`, `end.detail.timing.steps` | each dispatcher names its own steps there (native: `offers_read`, `admission_read`); the named instants beside them are compared |

## Open differences (parity defects M4 still owes)

The test lists each (`OPEN` in the side script) so that everything else is pinned.

| Path | What is missing natively |
| --- | --- |
| `start.detail.timing.started_recorded`, `end.detail.timing.started_recorded` | the native start is appended later than it is composed, and no instant is kept for it |
| `end.detail.timing.session_opened` | `NativeOutcome` keeps no instant for the session's opening |
| `start.detail.field_binding`, `start.detail.field_sources`, `end.detail.field_sources` | `dispatch.field_provenance` is not ported; without it `failure_classification` (`option_failure`) can never be derived for a tier-chosen option |
| `start.detail.routing`, `end.detail.routing` | Python records its tier routing; native records only what the request carried |
| `end.detail.runtime_evidence.tooling` | native keeps MARS's raw `mars/tooling`; Python records Mentis's tooling record (`execution.tooling`: cwd, consent, execution_mode, mcp_servers, shell, sandbox, ...) |
| `end.detail.rendering` | the reply's render check (`web.render_check`) is not ported |
| `end.detail.runtime_session.consent`, `.context`, `.workflow` | the native continuity basis signs these differently (native runs continue each other; a session Python opened is not continued natively) |
| `start.because`, `start.detail.continuity` | wording; Python says `["started fresh"]` on a first run |
| `magnet-context-execution` count | not telemetry: the managed delivery audit has one fewer stage natively |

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
