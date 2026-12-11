# M4: execution telemetry parity and explicit placement

> **Note (2026-12-11).** Run consent, Permission Mode, compiled permission rules and Mentis's
> answering of runtime permission requests, where this record describes them, were retired on
> 2026-12-10 and removed from the code on 2026-12-11. Those parts are history, not current
> architecture or implementation guidance. Current: [`docs/execution.md`](../execution.md).

What the native dispatcher records at a run's start and end, measured against the retained Python
dispatcher, how a request names where it runs, what a dispatch's caller says of it, and what is
left of each runtime. State on branch `rust-m4-telem`, 2026-12-01.

## The oracle

`crates/mentis-server/tests/native_telemetry.rs` dispatches ONE scripted MARS transcript twice, from
the same seeded Brain at the same path:

- through Python: `mentis.web.dispatch.dispatch` with the real `MarsExecution`
  (`tests/support/native_telemetry_e2e_side.py dispatch`);
- through Rust: the launch-selected native dispatch behind the front (`MENTIS_DISPATCH=rust`).

Both talk ACP to `tests/fakes/mars_telemetry_stand_in.py`, which reports everything an end act keeps:
session `_meta` (`mars/timing`, `mars/resume`, `mars/tooling`), thought and message chunks, tool calls
with `mars/tool` parent and worker facts and a credential to redact, a context reading, and the turn's
`mars/usage` (tokens, tokens_cover, per-model rows, cost, context). Nine endings: `returned`,
`rate_limited`, `backend_exited`, `auth_required`, `option_rejected`, `permission_denied`,
`turn_timeout`, `cancelled` (the turn stopped with a call still running) and `interrupted` (the node
holding the run went away).

Beyond the endings, over the same transcript: a request that records what it needs (`@need`), one
recorded with tier inputs and no requirements, selected by tier (`@tiers`), a run told of an
unconfirmed capability and one told of its last reply's rendering (`@unconfirmed`, `@owed`), two
refusals before anything starts (`@quota`, `@capability`), and a CONTINUATION end to end
(`returned@resumed`, `cancelled@resumed`): a first run that leaves its work open, the owner's reply
handed to that work as production hands it, and the run that resumption starts, asked to continue the
runtime session and told so (`continuity`, the continuation prompt).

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

For every ending, natively and in Python alike: `terminal`, `error`, `exit_code`, `timed_out`,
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

Open: nothing. `OPEN` is empty; the prompt and its digests are compared in every case.

Closed since: Mentis's tooling record (`runtime_evidence.tooling`, 20 fields), the session's
Workflow-line signature (see "A changed Workflow"), the managed delivery audit (the grant as
recorded, the reservation without a phase, what acknowledged a send and when, a send acknowledged
before its turn failed read as `supplied`, a refused one as `failed` with why), the prompt (the
governance composer, `mentis_ops::compose`), Python's selection candidate account (`selection.need`,
`selection.candidates`, `selection_inputs.*`, tier routing and the `unconfirmed` account;
`tests/native_selection_parity.rs`), the delivery record, and the scenarios above that the review of
2026-11-30 asked for.

Defects those scenarios found, fixed (2026-12-01): a turn that ended with a stop reason other than
`end_turn` and no error (cancelled by the runtime, out of tokens, refused) was recorded natively as
`result-returned`/`reported_done` with its partial words posted as the reply -- it is `delivery-failed`
with that terminal, as in Python (`evidence::reported_done`); and a start of tier-routed work without
recorded requirements did not record the `requirements` selection read.

Not covered by the transcript yet: `audit` (compiled permission rules), `terminated_by` with a matching
process name, a respond-owned end (`final_text`, `exit_outcome_unapplied`), `incomplete`
(`mars/background`, `mars/workspace`), `consent_applied`, a reported `mars/mcp`. The native code for
each exists (`mars/evidence.rs`) and is unit-tested against hand-written expectations only.

## What a run is told

`mars/prompt.rs` composes the prompt in Python's order and words: the task, a restored account of the
earlier run, the notes (governing material, the Magnet context, follow-up permission, consent and web
research), the reply format and the closing claim block; a resumed session is sent Python's
continuation. `mars/tooling.rs` adds the tooling section once the session has opened, before the
closing block. Fixed texts are generated from the Python constants.

A resumed run is told Python's resumption words and its start says why
(`resumption/words.rs`, `resume_dispatch`; `tests/resumption.rs` compares every resumption it
records and a hand-built set of every branch; a shape not read is told as the record's detail, and
said). Under the task, the post the request replies to; for delegated work, the posts it answers to;
after its consent, other live work's leases inside its workspace on its node (a hand-started
session's lease is told as held).

Governing material is composed natively (`mentis_ops::compose`: Persona, Workflow step, placements,
orientation, delivery levels, "Done when", why material holds). Also told as Python tells them: a
capability the work requires that nothing says the chosen runtime has or lacks (`handoff.rs`), and
what this participant's last reply in the Conversation will not render, once (`mars/owed.rs`).

Still not Python's: the objects a request references (`objectref.context_lines`) are not told
natively (reading one needs the UI's extraction engine at the hand-off); the knowledge channel is
absent where the ranking does not read a shape (`Composition.knowledge_unread`, said on stderr).

## What the caller of a dispatch says

`handoff::CallerSaid`: `because` (why the start says it was dispatched), `work` (the words the run is
told as its task) and `question` (what material is matched against). It travels with every hand-off:
`/private/dispatch` (Python's callers send all three, `_native_dispatch_soon`), posting and intake
resumption, delegation recovery ("recovered by ..."), and a start held for a deployment (kept on
`dispatch-held`, released with "; released by ... held for a deployment in ..."). None of it changes
placement, authority, workspace or mode. The words stand for the request's post on a first run only:
a resumed or restarted run is told the record's words, a managed exchange its own question.

A new request is told what the same person already has being carried in the Conversation
(`posting.already_carried` = `mentis_ops::compose::already_carried`), so a follow-up about that work
is handed to it. A post that sends no `text` is asked in its parts' words (Python would ask in none).

Selection is told of review work as Python's dispatcher says it: whose run is reviewed and on which
runtime, a Participant's default that yields to independent review (a fresh default only if it could
have bound), and a fixed runtime that is the author's, disclosed.

## What is left of each runtime

`GET /api/capacity` is answered by the front from its own MARS (`mars/capacity_view.rs`,
`front/capacity.rs`): the local node's available runtimes, each with its plan, why nothing is
established, the windows still in their reset period (whatever MARS reports, a five-hour window
included), model groups and a local server's resources; one reading shared for a minute, behind the
route's door. `tests/native_capacity.rs` compares it with the Python route over the same reports; the
members of `model_groups` and `local` come out in sorted order (the link holds MARS's objects so).

`mars/managed.rs` writes canonical JSON as `message_context.canonical` does, every character as itself.
It escaped non-ASCII before, so a managed request containing any was refused natively.

## The answer post of an ended run

`mars/run_reply.rs`, as `dispatch`'s completion path: decision forms the run asked with no post go on
its answer post, however the run ended after answering (`pending_forms_unattached` on the end act
where one could not); for the reply the boundary itself wrote, its Markdown is checked with the UI's
engine (`rendering` on `result-returned`, "not built" said as Python says it), a choice for the owner
written into it instead of asked is asked as one decision form on it (`from_prose`), and the check
says so. `mentis-ops/src/choices.rs` is `conversation/choices.py` and the readings of
`web/prose_decisions.py` (`tests/choices_superset.rs` compares 157,000 texts);
`tests/native_run_reply.rs` compares every record written, with the check built and not built. One
difference: an engine failure is worded natively (Python names its own exception). Each step is its
own transaction, as in Python the post stands whatever its check says. The run's end is built on a
blocking thread. `respond` still forwards a reply that could hold a choice (M3).

## The learning evaluation at a run's end

`learning.after_run` is native (`learning::after_run`): the front reads the five questions once,
after what resumes is claimed, however a run ended (not for a held start or a halted or restarted
run), and dispatches the evaluation it opens. Adopted material a short ending's words touch is
ranked by `mentis_ops::recall::considered`; the brief's governance comes from the native composer.
The bridge `POST /private/learning` is retired. A record shape the reading can't read as Python does
leaves that one question `unread` (said in the server's log, as Python lists a question that
raised); where writing the evaluation meets one, nothing is written and the log says why.
`record_outcome`'s reading (hook B) still forwards its whole write in those cases. Tests:
`tests/native_learning.rs` (answers and every record written, compared with Python's),
`tests/native_dispatch.rs`, `tests/test_learning_bridge.py`.

## Consent a runtime enforces (retired 2026-12-10; history)

- **Options sent to MARS** (`permissions.runtime_options`), decided by the runtime's declared
  contract: the exact secret-file read deny, the sandbox escalation review route, the pre-turn shell
  rule. None is sent under unrestricted host execution.
- **A narrowed consent** (`mars/stale.rs`, `web/compiled_runs.py`): a run whose applied compiled rules
  allow more than Mentis's own tools is watched while it runs (after each writer commit, and at most
  every half second; the watch ends with the run). When the consent in force no longer allows what they
  did, the run is cancelled, `execution-restart-asked` recorded, and once it has ended the request is
  dispatched again, fresh, with `work-restarted` (at most three an hour, then `restart-held`). A halted
  or held ending resumes nothing. Differences from Python, both stricter: a narrowing between the
  rules being compiled and the session opening halts and restarts where Python recompiles; and the
  watch is not told of requests, so a permission request arriving in the same instant is decided by the
  consent then in force rather than refused outright.
- **The secret-file deny on another node.** The server cannot list a linked node's files. It asks on
  `session/new` (`_meta["mentis/secret_deny"]`: the option and the roots); the node walks its own
  directories with the same bounded walk, adds the paths to `mars/options`, removes the request and
  answers on the result what it applied. The server sends no prompt without that answer, and the run is
  told, and records, what the node refused. A node says it can do this in its hello (`secret_deny`);
  for a node that does not, a run that needs the deny is refused before it starts, with the reason
  recorded. An already-linked node must run a build with this before such a runtime is used on it.

## A changed Workflow

`mars/workflow.rs` ports `conversation/workflow_change.py`: a run of a request whose Workflow changed is
refused before selection (`delivery-failed`, stage `workflow-authority`) when it would be allowed more
than the work could do at the first change since the owner last said what it may do; it is told the
change and what it did not authorise, in the prompt and in the resumed session's authority; the
session's continuity signs that line, as Python's does; and while a carrier's change is pending the
run's implicit allowance to edit in its own workspace does not apply (`mars/permissions.rs`; an
unreadable record counts as pending). `change_workflow` records the same authority snapshot dispatch
compares with (its earlier native copy read consent without narrowing, follow-ups or research words).
`tests/native_workflow.rs` compares all four readings with Python over nine cases. Not carried: the
sentence Python adds to the owner's permission question saying why the edit is asked.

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
