# M3 remaining agent operations at `602e2216`

> **Note (2026-12-11).** Run consent, Permission Mode, compiled permission rules and Mentis's
> answering of runtime permission requests, where this record describes them, were retired on
> 2026-12-10 and removed from the code on 2026-12-11. Those parts are history, not current
> architecture or implementation guidance. Current: [`docs/execution.md`](../execution.md).

This is the inventory taken before completing M3, after native M4 dispatch reached
`test/integration`.  The source of truth is the 54 names in
`mentis.worker.ALL_TOOLS`, the `/api/worker/session` bootstrap used by
`tools/mcp_bridge.py`, and the Rust door's explicit route lists.  Unknown names are
still forwarded at this baseline; an operation is not counted as Rust-owned merely
because a related Fluid HTTP route is native.

Status has three meanings:

- **Rust-owned**: `/api/worker` admits, authorizes and answers the operation in Rust.
  A named write family is opt-in through `MENTIS_RUST_WRITES`.  The older families
  still have documented compatibility cases that forward before writing; those
  cases must be closed before Python is retired.
- **Rust read only**: Rust answers the operation without a writer-family switch.
- **Still Python**: the Rust worker door does not yet claim the tool name, even if
  reusable native M4, M5 or M6 primitives now exist behind another route.

## Complete operation inventory

| Operation | Baseline status | Rust family or route / remaining ownership work |
|---|---|---|
| `orient` | Rust-owned | `orient.rs`, with a Conversation and for the whole Brain. |
| `recall` | Rust read only | `object_worker_reads::MOVED`; scoped native recall. |
| `work_overview` | Rust-owned where the kept model words it (m3ops S6); Python otherwise | Its answer is Python's kept `CurrentWork` model (`operational/current_work.py`, `work_overview.project`, `work.trunk_status`, `stage.stage_of`). The Rust model is `mentis_ops::current_work` with `mentis-server::work_items::KeptItems`: obligations, trunks, items (stage and git included), the op, `GET /api/owed` and `GET /api/work` are native (S1-S7). Forwarded: a model not yet built or not current, an item Python words. See "`work_overview`: what it needs" below. |
| `resolve` | Rust read only | `worker_reads::MOVED`; held artifacts, acquired observations and Anchors too (2026-12-01). A response set too (2026-12-01, `set_view`: `fill::state`/`accounting` on one reader scope). A Turn's `fillable` too (2026-12-01, `fillable.rs`: ops marks a Turn that may hold a block or a response set, the door computes blocks, saveability, fields and the sets standing on it). An anchored Turn too (2026-12-01: ops marks the first anchor part, the door says `anchored` from `annotations::anchor_view`). Forwarded: a deleted Turn holding an anchor part, an observation of a PDF whose current extraction isn't stored. |
| `history` | Rust read only | `worker_reads::MOVED`. A Conversation's posts view (the default for a Conversation alone) is native since 2026-12-01 (`mentis_ops::history_posts`). |
| `find` | Rust read only | `object_worker_reads::MOVED`; native FTS5 route. |
| `kinds` | Rust read only | `worker_reads::MOVED`. |
| `check_rendering` | Rust read only | `object_worker_reads::MOVED`. |
| `governed` | Rust read only | `worker_reads::MOVED`. |
| `owner_decisions` | Rust read only | `worker_reads::MOVED`. |
| `capabilities` | Rust read only | `worker_reads::MOVED`. |
| `brief` | Still Python | Native composition over indexed context; no Python condensation/cache dependency. |
| `sources` | Rust read only | `source_reads::MOVED`; collections and one collection's objects. Forwards values Python would coerce or raise on. |
| `source_history` | Rust read only | `source_reads::MOVED`. |
| `source_links` | Rust read only | `source_reads::MOVED`; latest and capture-time projections, same-content. Forwards a scope pattern holding `[`. |
| `read_source` | Rust read only | `source_reads::MOVED`; bytes, text pages and extraction windows. An unstored `pdf-text` key is made by the optional capability host ("not reproducible here" when absent). Forwards a corrupt stored key, and an unstored `pdf-text` identity asked of bytes it doesn't take. |
| `search_sources` | Rust read only | `source_reads::MOVED`; bounded slices, signed continuations, text and `pdf-text` representations (the optional host makes a missing key; absent = counted "unavailable"). Forwards a continuation this process didn't sign and text holding characters newer than Python's Unicode. |
| `write_source` | Rust-owned | Family `write_source` (`source_write.rs` over `source_service/web.rs`): all five actions, sessions' included, keyed (resends fetch nothing; one key runs once at a time). The optional host checks options (`source-web-check`) and fetches (`source-web-survey`); without it the call answers that the capability is unavailable. `acquire` and `sweep` record what was previewed (the held bytes), as M6's native sweeps do, where Python fetches again and refuses a change. The owner's routes use the same steps for public-web drafts, proposed scopes and revisions. |
| `record_request` | Rust-owned | `record_request`; `turns` / `session_work`. |
| `claim_resource` | Rust-owned | `leases`; sessions native. Still forwarded: a Windows path `realpath` would change, a session's lease with no grant known here. |
| `release_resource` | Rust-owned | `leases`; as `claim_resource`. |
| `resources` | Rust-owned | `leases` read through the worker route. |
| `take_up` | Rust-owned | `take_up`; `turns` / `session_work`. |
| `record_outcome` | Rust-owned | `record_outcome`; `turns` / `outcomes`: every result, approval, held claim and learning evaluation. |
| `request_decision` | Rust-owned | `decisions`; `turns` / `decisions`. |
| `request_input` | Rust-owned | `request_input`; `turns` / `inputs`. |
| `timer` | Rust-owned | `fills`; `turns` / `fills`. Reads a timer (`timer_state`, IANA zones via `jiff`) and time spent (`time_spent`); marks the owner's timer on the owner's direction (`timers.mark`, `_directed` R1a-d). Nothing is stored but the marks and nothing wakes on them (Python's own semantics: no timer expectation exists to continue). Still forwarded: the inner conversation key `op`, an `about` that isn't text. |
| `answer` | Rust-owned | `fills`; `turns` / `fills`. Opens the block's shared set and answers in one transaction; on a block addressed to the owner, and for `row`/`new_field`, records P2b's interpretation (`_propose_on_owner_form`, passage edges by UAX #29). An answer marks nothing ready and wakes nobody (Python's semantics); the wait it can end is `request_input`'s, read by the existing resumption. Still forwarded: the inner conversation key `op`, argument shapes Python's `str()`/`list()` read their own way. |
| `arm_detached` | Rust-owned | `detached`; arms the helper on the M2 writer, token answered once and only its digest recorded. The helper's `POST /api/detached/{op}/report` (a route, not a worker op) is still Python. |
| `await_work` | Rust-owned | `waits`; the awaited work's state (met, handed back, stopped, withdrawn, still moving) is read natively (`resumption::awaited_now`), and its end resumes the waiter natively. |
| `record_discovered_work` | Rust-owned | `discovered_work`; close the documented `regarding` and unusual-value forwards. |
| `change_workflow` | Rust-owned | `workflow_writes`; changes the Workflow governing an active request on the M2 writer. |
| `propose_suitability` | Rust-owned | `ladder_writes`. |
| `record_verdict` | Rust-owned | `review_evidence`; M4 review/evidence family over native completion state. |
| `return_artifact` | Rust-owned | `artifacts`; close the documented reach/encoding compatibility forwards. |
| `workspace_objects` | Rust-owned (2026-11-30) | `workspace_objects.rs`, behind `artifacts`: a writer job that writes nothing, under the artifact door's reach rules. Forwards an `op_key`, a scope other than `worker` / `organising`, withdrawn authority, and a manifest `pyjson` can't hold or that is a link. The keys inside a curated reference are written in the manifest's declared order (Python's order differs between its own processes). Parity `--test workspace_objects`. |
| `read_artifact` | Rust-owned | `artifacts`; close the documented reach/encoding compatibility forwards. |
| `open_topic` | Rust-owned | `conversation_writes`. |
| `open_conversation` | Rust-owned | `conversation_writes`. |
| `summon_participant` | Rust-owned | `summon_participant`; native participant minting and membership link. |
| `delegate` | Rust-owned for the common shape | `delegation`; a new child handed to an agent Participant, by Workflow activity or not, with its step's Persona and Disciplines, governed material, references, stated requirements and routing, in one keyed transaction; the door starts the child. Still forwarded: see the delegation note below. |
| `propose_material` | Rust-owned | `ladder_writes`. |
| `propose_revision` | Rust-owned | `ladder_writes`. |
| `anchor` | Rust-owned | `conversation_interactions`; version and text-range anchor writer with grapheme boundary checks. |
| `react` | Rust-owned | `conversation_interactions`; anchor reaction writer with change tracing and ownership enforcement. |
| `deep_dive` | Rust-owned | `conversation_interactions`; child conversation opener linked to anchor with opening turn and causal acts. |
| `attach_follow_up` | Rust-owned | `follow_ups`; hands follow-up requests to open work and claims its resumption natively (`resumption::claim`); the door starts the resumed work. A follow-up carrying a Permission Mode still forwards (`consent._after_set`). |
| `resume_intake` | Rust-owned | `resume_intake`; a coordinating run carries requests intake could not assign (one, or `"all"`), as themselves: the resumption, the requester's assignment naming it, the request's authority, and its dispatch for the door. A hand-started session resumes under a request it recorded (`under`), with `coordinate` on its grant (2026-12-01). A routed or Magnet request is accepted natively (`message_context`, 2026-12-01); see its note for what forwards. |
| `respond` | Rust-owned | `respond`; claims and written choices are native (2026-11-30). `results` are kept with a claim. Several text parts, an anchored answer, a held artifact as a file or image part and a cited Turn are native (2026-12-01). Work presented for approval with its claim is native (2026-12-01). Close object references and other reference parts. |
| `record_material` | Rust-owned | `ladder_writes`; close `regarding`/outcome placement compatibility forwards. |
| `request_adoption` | Rust-owned | `ladder_writes`; close uncommon revision/evidence compatibility forwards. |
| `challenge` | Rust-owned | `ladder_writes`; close `regarding` compatibility forwards. |
| `withdraw_challenge` | Rust-owned | `ladder_writes`. |
| `contribute` | Rust-owned | `contribute`; `turns` / native contribution writer. |

Totals at the inventory commit: **9 Rust read-only**, **22 Rust-owned names behind
writer families**, and **23 still-Python names**.  The 22 writer names are not the
retirement claim yet: their explicitly forwarded compatibility shapes remain part of
the work.

Progress after the inventory commit:
- `record_verdict` is Rust-owned by the `review_evidence` family. Its M2-writer transaction
  includes native review-pass completion reconciliation, and its keyed parity fixture
  compares the answer and every database byte with the Python oracle.
- `summon_participant` is Rust-owned by the `summon_participant` family. It mints durable
  participants when new, preserves existing alias spelling, enforces coordination under
  recorded requests for sessions, joins participants to conversations, and records causal
  summon acts in one keyed M2 transaction.
- `attach_follow_up` is Rust-owned by the `follow_ups` family. It attaches follow-up
  requests to open work, verifies request lineage and caller boundaries, performs
  native continuation and recovery reconciliation when target work is waiting, and
  records the follow-up act and links in one keyed M2 transaction.
- `change_workflow` is Rust-owned by the `workflow_writes` family. It changes the Workflow
  governing an active request, verifies caller boundaries and dynamic authority
  (`authority_in_force`), enforces standing workflow validity and project repository
  admission, and records the expectation-assigned act with authority snapshot in one
  keyed M2 transaction.
- `anchor`, `react` and `deep_dive` are Rust-owned by the `conversation_interactions` family. They provide
  place/version anchoring (both full-version and text-range grapheme boundary validation
  with UTF-16 offset support), short token reactions (with change history and caller
  ownership enforcement), and deep dive child conversation creation (with opening turn,
  links, and causal acts), executing keyed writes inside the M2 writer transaction with
  byte-for-byte parity against the Python oracle.

- `arm_detached` is Rust-owned by the `detached` family. The run's current carrier arms a
  helper from its own promise post within the thread of the request armed. The thread
  placement rule (`threads.placement_refusal`, its refusal listing included) is native in
  `thread_placement.rs` for any other writer that needs it. The answer returns the one-time
  report token; the record holds only its SHA-256 and the operation key keeps the answer
  without it. The report address is the front's own (`--answers-at` parity). Oracle cases pin
  the token, clock and address on both sides.

  The helper's report route and the resumption it claims are native too (both below).

- Compatibility closures (2026-11-30): `respond` and `record_outcome` refuse a placement
  other than the request's own post natively, with Python's thread listing. Two boundary
  gaps in the Rust door were closed on the way: `record_material` / `propose_material` of an
  `outcome` now refuse posts outside the carried work's thread and Conversations it does not
  run in (`_outcome_misplaced`; Rust had recorded them), and `under` is refused for every
  Turn op where Python's preamble refuses it (Rust had ignored it on several).

- `regarding` is native for `record_discovered_work`, `record_material` /
  `propose_material`, `challenge` and `contribute` (`regarding.rs`: `check_regarding`,
  `link_regarding`, the `regards` Relation defined on first use).

- A session's `contribute` under a request it carries (`_session_carries`) is native; a
  contributed finding or problem is caused by that request, as Python records it.

- `request_decision` with `on` is native: the post must be a Turn in a Conversation, within
  the carried work's thread and where the execution may act; a deleted post still forwards.

- `respond` attaches the run's waiting decision forms to its answer post natively
  (`attach_pending_forms`), and a later `request_decision` of the same run joins its waiting
  form (`_pending_form_of_run`). Still forwarded: a reply that claims an outcome or could hold
  a written choice, and a waiting form a question of which has a later word.

- `await_work` is Rust-owned by the `waits` family: every validation refusal, the ancestor and
  circular-wait refusals, a repeated declaration, the wait on work still moving, and the
  refusals of work claimed met, handed back, stopped or withdrawn (`awaited_state`).

- **Native resumption (2026-11-30).** `Conversations.claim_resumption` and
  `dispatch.resume_if_ready` are native in `resumption.rs`: `waiting_on` (children, decisions,
  inputs, awaited work, decision forms, a child's forms, detached reports), `_child_state`,
  `awaited_state` with the stop walk, continuations, the owner's follow-ups, and the recovery and
  interruption holds. The `work-resumed` act is the guard, appended in the claim's own writer
  transaction. Native dispatch asks it at the end of every run (`front/dispatch.rs`), after
  reconciling held claims, and starts each resumed work with that act as its hand-off. This
  closes the M4 gap in which a native run's end resumed nothing.

  Callers now native: a run's end; `attach_follow_up` (the owner's word resumes ended work);
  `await_work` reads the awaited state. Still Python's callers of the same claim, each handing
  the native dispatcher its `resumed_from`: an answered decision form (`posting`), an input
  marked ready (`web/inputs.py`), a detached helper's report (`POST /api/detached/{op}/report`).

  What the native claim does not read, and says so (nothing written by the claim; a
  `problem-noticed` act under the work at a run's end, or a forward at the door): an input whose
  response set holds a pending interpretation about a field of its form, whose state is read from
  the form's block (own words and every other interpretation are handed over); a request with no
  Turn, whose replies Python reads from the whole record (on TEST the 241 such requests are
  decision-form questions, none with a run or a request under it); a form of several questions
  one of which was closed with no time, which Python cannot compare either. Awaited decision-form
  questions and one-question forms closed by a reply in words are read since 2026-11-30. Walks of
  any length (stop walk, continuation line, run-end cascade, lineage, version line, wait cycle) are
  native since 2026-12-02 (m3walks; `tests/long_walks.rs`, seeded past every former cap).

  Not ported at a run's end (Python's `_dispatch_to_its_end` also does them):
  `learning.after_run`, `reconsider_after` (the trunk's findings offer), and
  `compiled_runs.restart_if_asked`.

- **`delegate` (2026-11-30), the `delegation` family.** Built on three native pieces, each with
  its own oracle: `requirements.rs` (`core/requirements.py`: the stated fields, what work requires
  given what it continues, the need), `work_routing.rs` (`dispatch.work_requirements` and
  `dispatch.routing_inputs`: what work continues, what it inherits, the owner approvals an
  `implements` may name, the routing a request records) and `delegate.rs` (the op).

  Native: who may be delegated to (a Participant by reference, not a name, not a CLI-session
  Participant, not the owner or the person who asked); the `requires` vocabulary and what the
  brief itself says it needs (`inferred_requires`); the activity label against what the run was
  delivered, and what its step supplies (Persona and Disciplines at their current standing
  versions, with what was withheld said); the Persona and governed-material checks; references
  and the owner's follow-up posts; `reach`, `difficulty`, `advisory_tier`,
  `authority_sensitive`; requirements and routing; the default-tier warning; and the write --
  the Participant's place in the Conversation, the Turn, the child request and the
  `work-delegated` act -- with the render check answered after the key, as Python answers it.
  The door takes the child's dispatch out of the answer and starts it natively as child work of
  the run that made it.

  Also native: a `repository` for the child (a named absolute directory, normalized as Python
  normalizes it on the platform it runs on -- `pypath.rs`, `ntpath` and `posixpath` of 3.12 --
  or `true` for the directory the work itself declared); `review_of` and review work, with the
  readiness warnings over work that returned incomplete (`review_readiness`); and the
  reassessment of work that revises, continues or overrides work whose latest attempt failed
  substantively (`_reassessment`, over the native `mentis_ops::evidence::substantive_failure`):
  refused until the call states the solution and the reasoning itself, then recorded with what
  the failed attempt had.

  And `artifacts` handed on with the work: only what this execution may read itself
  (`artifacts::handed_part`: reach, held, then the part's kind from the bytes), as ordinary
  parts of the Turn that asks for it.

  And: the Conversation's reach passed on only by work that has it; a `restricted` child
  (`artifacts::restrict`); and a delegation into a Conversation this run opened itself under its
  request (`_where`, with its structured place refusal).

  Forwarded, decided before anything is written: a hand-started session; picked-up discovered
  work (`expectation`); `execution_mode`; a named `runtime`, `model` or `effort` and their
  bases; a Topic of another Conversation; a parent that is a finding; a renamed Participant; a Participant with a declared runtime
  default (the MARS catalogue judges it); an unseen follow-up of the owner's whose request Fluid routed;
  governing material or a referenced post that is deleted or inert (Python's refusal words). On
  TEST's last 400 delegations 89 name a runtime: that is the next shape to port, and it needs
  the MARS catalogue in the job (`_named_runtime_lacks`, the judge, `_default_tier_words`).

- **`resume_intake` (2026-11-30).** Native in `resume_intake.rs` over the native intake
  designation (`agent_post_intake::designated`): every refusal `_resume_refusal` gives (not a
  request, not one intake left unassigned, already assigned, claimed met, replied to, a run
  live), then one keyed transaction -- `work-resumed` by the resuming Participant citing the
  `assignment-unresolved` act, the carrier's place in the Conversation, `expectation-assigned`
  by the requester naming the resumption, and `authority-granted` (nothing where the owner
  declined coordination). The door starts the request.

  With it, a defect in native admission is fixed (`mars/admission.rs`): a request resumed from
  intake could never start under native dispatch, because its `work-resumed` act was read as a
  continuation hand-off that the dispatch (which carries no `resumed_from`) did not match. Only
  a resumption `claim_resumption` recorded is a continuation now; an intake resumption is a
  first run, as Python's dispatcher ran it.

  A hand-started session (2026-12-01) resumes only under a request it recorded (`under`, else
  Python's ownership or coordination refusal) and only with `coordinate` on its grant
  (`may_coordinate`; a session minted with no operations is refused); its acts carry the
  session's annotations and `under` is named on the resumption. Forwarded: a request whose
  Turn was deleted.

- **`respond` with a claim (2026-11-30).** A reply that claims an outcome is native: `outcome`
  / `fulfils`, or an outcome block ending the reply (read by `mars::outcome::inspect`, replaced
  by its attributed line, with `said_span`/`appended` on the `turn-said`). It writes the
  `outcome-claimed` act (`completion.claim`: the continuation a partly claim has, from the one
  waiting model) and what the record makes of it (`completion.reconcile`). The run is still
  going, so a claim of met is `outcome-pending` -- its run has not ended, and beside that the
  pieces it has out, what it waits on, a review its Workflow requires, an effectiveness verdict
  not recorded -- and is reconciled again by the native run end; `expectation-met` is never
  written here. Before anything is written: an unseen follow-up of the owner's is shown
  instead, once, and work waiting on a decision or an input it asked for is refused.

  `_rules` is `outcomes::claim_reasons`: `resumption::claim_holds` (rules 1 to 3, over the same
  `waiting_on` reading resumption uses) and rules 4 and 5 beside it, in Python's order. The
  verdict read (`review_passed`) is made only where a rule asks it. The native run end reads a
  claim by the same rules (`native_reasons` asks them first; its older reading stands in only
  for a shape the waiting model leaves unread), so a pending act lists its reasons as Python
  does: `a_run_s_end_reads_a_claim_by_python_s_rules_in_python_s_order` compares ten ended
  claims with `completion._rules`.

  Fixed with it, in the parser the native run end already used (`mars/outcome.rs`): a block
  naming a result this does not understand said `got "x"` (Rust's quoting) where Python says
  `got 'x'`.

  Forwarded: a `because`/`result_kind` that is not text, a result that
  is deleted or not held material, and a claim made after its run's end.

- **Outcome blocks read by Python's rules (2026-12-01), a parity fix in native dispatch.**
  `mars::outcome::inspect` split lines, spaces and letters its own way: it read `outcomes` as an
  outcome fence, `not  met` as no result, a key beginning with a non-ASCII letter as a key,
  missed items after a tab, missed Python's other line breaks, and kept zero-width characters in
  a claim's words. It now follows `completion.inspect` (generated replies,
  `mars::outcome::tests::generated_replies_are_inspected_as_python_inspects_them`), so `respond`
  no longer forwards a block beside characters Python's tables clip.

- **Unknown claim keys under `extra` (2026-12-01).** An `outcome` argument's are native in
  Python's insertion order (a key met again in `outcome.extra` keeps its place, lists joined, keys
  cut to 40, the first ten; a value `str()` would spell forwards). A block's were forwarded when
  several, and the native run end wrote them sorted, a key's list items reduced to the last, an
  empty one dropped: `mars::outcome` now keeps `_parse_body`'s dict as Python does (insertion
  order, text or list values, a summary continued only while it is text, a list `result` naming
  none), held to `completion.inspect` by `inspection_matches_the_python_dispatcher_oracle`.

- **`respond` with several text parts (2026-12-01).** A reply of several plain text parts is
  native: written as given; each text checked for rendering on its own
  (`render_report::of_posted_texts`, `render_check.check_parts`: counts summed, each problem and
  `about` row saying its part, the first text not checked answered as it is); a claim's block read
  from the last part only, replaced there with the part's other keys kept where they stand, and
  `said_span`/`appended` naming that part (a single part's other keys were dropped before: fixed);
  a written choice in any part asked as one form, and the leave asked by the last
  (`with_choices_of_parts`, `texts_of_turn`'s index only where there are several). A part that is
  not plain text (an artifact or Turn reference, an object reference) still forwards.

  **An anchored answer** (one `anchor` part naming a passage of the request's own Turn, as the tool
  description offers) is native too: `anchors.check_parts` in Python's order and words (at most one
  anchor part; the record holds no such anchor; it replies to the Turn its anchor is in), the part
  written as given, the rendering of a reply with no text checked and empty, and a claim read only
  where the last part is text. Forwarded with nothing written: an anchor part naming what is not
  an anchor (a link reads as no anchor there), a Turn included in the Conversation rather than
  written in it, and anything `inert_refusal` might refuse (the Turn, the anchor or the version
  it selects deleted).

  **A held artifact** carried as a `file` or `image` part is native: only what this execution may
  read itself (`artifacts.reachable`, the same reach `read_artifact` is held to), refused in
  Python's words otherwise, then written as given. **A cited Turn** (a `turn` part) is native
  where it is usable material; one `inert_refusal` might refuse forwards. Still forwarded: an
  object reference (`objectref.refusal`), other reference parts, and an artifact named by another
  part type.

- **Replies with lists stay native (2026-11-30).** `respond` (and `check_rendering` of a draft)
  forwarded every text with two lines that could start list items, because a list can be a
  written choice (`conversation.choices.find`, which `prose_decisions` raises as a decision
  form). On TEST that was 196 of the last 600 replies; Python's detector finds a choice in 2 of
  them. `render_report::could_hold_a_choice` now also needs what `choices.find` needs: the
  list's own lead-in asking for a choice (`CUE`, in whole words, read generously wherever a
  letter outside ASCII could decide), the question right after it (`TRAIL`), two items named
  as options, or a `checklist` block. It stays a superset by construction and by test
  (`mentis-ops/tests/choices_superset.rs` compares it with `choices.find` over 83,762 texts:
  never false where Python finds one). By a Python emulation of the same rules over those 600
  replies, about 11 are still forwarded. `check_rendering` of a draft with a plain list is
  answered natively too, and compared with Python (`object_reads`, "a list that asks nothing").

  Closed with it, a gap `respond` had: a reply that ENDS asking leave ("Should I merge it
  now?") is raised by Python as a decision form for the owner (`prose_decisions.leave_asked`);
  the native path answered it without one. `render_report::could_end_asking_leave` forwards
  those, by the same kind of superset and test.

- **The detached report route (2026-11-30), the `detached_report` family.** `POST
  /api/detached/{op}/report` is native where this front dispatches (`front/detached_door.rs`,
  `detached::report`): the token's digest, the spent token, the report Turn,
  `detached-reported` and the resumption it claims in one writer job; the resumed work starts
  natively. Forwarded with nothing written: a request Python would refuse before its route
  (Host, Origin, no `X-Mentis-Client`, a worker grant, another Brain named, a body that is no
  JSON object) and a shape the claim leaves unread. Parity: the `report` steps of
  `tests/resumption.rs`; end to end `tests/native_detached_report.rs`.

- **Two defects in native dispatch, found by `tests/native_respond_end.rs` and fixed
  (2026-11-30).** (1) The door compared a request's `corpus` with a native grant's `corpus` (the
  Brain's identity), while `mentis-mcp` sends the Brain's path: every Mentis tool call of a
  natively dispatched run was forwarded to Python, which holds no native grant. (2) The native
  reconciler passed over ends whose `response_owner` is not `dispatch-completion`, so a claim
  made through `respond` was never met: a native run's end now does
  `dispatch._reconcile_at_end` (`review_writes::reconcile_at_end`).

- **A resumed run that cannot start says so (2026-11-30)**
  (`mars::failure::unstarted_resumption`), and a before-start failure uses up the hand-off it
  failed, so a later retry is not refused for naming none (`mars/admission.rs`).

- **The bridge for what Python still answers (coordinator, 2026-11-30).** A native run's call
  to an operation Rust does not answer (the still-Python names above, and every forwarded shape,
  such as `delegate` naming a runtime) is forwarded with the grant the front admitted it by, in
  one header beside the boot secret (`X-Mentis-Native-Grant`, `NativeGrants::handover`). Any
  such header a caller sent is taken out of every forwarded request. Python believes it only
  with the secret, only at `/api/worker`, only for the token it names and only when it is
  exactly a grant, and holds it for that call: it is never stored or mirrored, so a run's end
  revokes it with no second step (`web._handed_grant`). Retire it with the last forwarded
  operation. Tests: `tests/test_native_grant_handover.py`,
  `crates/mentis-server/tests/native_grant_handover.rs`. A child delegated by a forwarded call is started by Python's hand-off (`/private/dispatch`),
  which names no parent: while the server drains, the front reads from the record what makes it
  child work, as `_necessary_while_draining` does (`mars::drain::handed_over_children`), so an
  agent's child of a carried run starts and the owner's own request is still held.

- **`record_outcome` offers a finished trunk's findings (2026-11-30).** The outcome that
  finishes work with findings left writes the offer to the owner in its own job
  (`reconsider::offer`, the run end's) and answers with the `reconsideration-offered` act, as
  `reconsider_after` does; a completion already offered is answered with that offer. On TEST's
  front log this was 161 forwards. The larger one left there (258) is `record_outcome` while any
  challenge stands open: `learning._contested` reads the governing material of the work's brief,
  which is composition's (M5).

- **`resume_intake("all")` is native (2026-11-30):** every request intake left unassigned that
  nobody has since carried or answered, oldest first, each as one alone, in one transaction.
  One that `message_context` cannot word forwards the whole call.

- **Work presented for approval (2026-12-01).** `decision_approval.normalize` / `bind` are one
  port in `decisions.rs` (`normalize_approval`, `bind_approval`), shared by `respond` (an
  `outcome.approval` or an outcome block's) and a native run's end:
  an existing form's exact questions, or new ones on the checked result post, joined to the run's
  open form, an earlier claim of the same reply reused; a refusal kept beside the claim
  (`outcome_unclaimed` with its problems), a bad descriptor in `respond`'s argument answered 400
  `InvalidDecision`. The native run end's earlier port always opened a new form, asked on a post
  nothing showed this execution wrote, worded refusals differently and digested non-ASCII
  descriptors differently. Parity `--test turns approvals`. Forwarded: several unknown descriptor
  keys (Python lists them in a set's order).

- **A session's outcome held, short of met, or presenting work (2026-12-01).** `record_outcome`
  reconciles its claim with the rules a dispatched run's claim has (`outcomes::claim_reasons`,
  `resumption::continuation`): a claim of met a run, an open question, handed work, a required
  review or a missing effectiveness verdict holds is written `outcome-pending`; a claim short of
  met is recorded with what can continue a partial one, or said to be stopped; an `approval` is
  normalized and bound as `respond`'s is, refused strictly (400 `InvalidDecision`). A refusal
  found when binding, after the outcome's writes, rolls the whole job back
  (`leases::refused_unwritten`), so nothing is written and the key is unspent. The learning hook
  opens its evaluation natively (M4). Forwarded still: a value Python would spell with `str()`
  and a record shape those readings can't take. Parity `--test turns an_outcome_held`.

- **`resolve` of a held artifact (2026-12-01).** `mentis_ops::resolve` answers its common facts
  (`Shape::Artifact`) and the door reads what stands behind it beside the record
  (`window::objects::held_artifact`, `artifacts::sniffed`, `artifacts::deleted_marking`), at the
  agent door and `/api/references`. No new file read: the sniff is `artifacts::head_of`'s. Parity
  `--test worker_reads`, `--test object_reads`.

- **`resolve` of an acquired observation and of an Anchor (2026-12-01).** An acquired observation
  (`Shape::Observation`) is said by `source_reads::provenance` (`reading.provenance`): its collection
  and declared name, connector label and `live` (a table of `registry.REGISTRY`), label, nature, the
  sweep that produced it (`produced` link, `source-swept` act), which version of how many, the latest,
  and each observation of the object; then `artifact` (what stands behind its bytes, as for a held
  artifact) and `name`. One that is no Bulk Source acquisition is said as `an Admission` with `why_not`.
  `extractions` are read where the extraction store says them: a current `pdf-text` key is listed
  from the store, as is any other identity stored for the bytes. A PDF whose current key isn't stored
  has a state only the Python process knows (pending, transient, unavailable, missing), so that forwards;
  everything else is native. The head of the held file is read through `read_source`'s file door
  (`held_head`; `FILE_DOORS` counts it). An Anchor (`Shape::Anchor`) is `anchors.view` and
  `anchors.interactions`, read by the reader `anchored.of_post` already uses
  (`annotations::anchor_resolved`). `find` of any of the three forwards, because Python's row adds what
  only the door reads (a deleted marking, a label, an Anchor's Conversation). Parity
  `--test source_reads` (every Admission of the Source world), `--test worker_reads`,
  `mentis-ops --test agent_reads`.

- **A managed request's acceptance (2026-12-01), `message_context.rs`** (`MC.accepted`,
  `request_words`). `resume_intake` asks it of a Fluid-routed or Magnet request (alone: the
  refusal answered and audited as `magnet-context-execution`; among `"all"`: left out), and a
  routed follow-up shown by `delegate`/`respond`, and a continuation's request words, are read
  through it. Parity `--test turns managed`. Forwarded, before anything is written: a selected
  saved question (Python reads it with the Magnet's definition), a selected collected record, an
  asking post edited or deleted (its refusal names a version), a selected post or handover
  `inert_refusal` might refuse, numbers the canonical form refuses; and the words of a managed
  request that may not be carried (Python raises its refusal).

- **Hand-started sessions' leases (2026-11-30), the `leases` family.** `claim_resource`,
  `release_resource` and `resources` from a `manual-session` grant were forwarded whole, and so was
  any lease call that met a session's lease. Both are native: a session's claim names no run and
  says `session`; a session's lease holds while the record holds no `manual-session-ended` for it
  and the server holds its grant, and a conflicting claim ends one that stopped counting
  (`superseded-not-live`), as Python does. The front judges "holds its grant" from its mirror of
  Python's grant table (`front::grants::State::session_held`), current by the same fences a read is
  served under. That copy can say a grant is held, never that none is (an added grant whose push
  failed isn't fenced), so a session with no recorded end and no grant known here still forwards:
  after a server restart, until each session asks again or its leases expire. Tests:
  `tests/leases.rs` (parity), `tests/session_leases_front.rs` (a real front and Python server).

- **A hand-started session's `record_discovered_work` (2026-11-30).** Native under a request the
  session carries (`under`: `session_work::carried`), which supplies parent and Conversation, with
  the session's annotations on every act; refused natively in Python's words otherwise. TEST's
  record showed 335 of these in ten days.

- **`record_outcome` beside an open challenge (2026-11-30).** It forwarded while any challenge
  stood open anywhere (`learning._contested` composes the brief's governance). Only material whose
  Kind declares it directs work (`knowing == "how"`, any version) can ever be among what governs,
  so a challenge to anything else is now ruled natively; one to such material still forwards (M5).
  TEST's two open challenges were both to posts; its front log showed 258 such forwards.

- **`orient` of a named Conversation (2026-11-30), `orient.rs`.** Native for any admitted worker
  grant: the refusals in Python's words, the shared foundation `brief` composes from under the
  grant's read scope, and `cache` saying it was computed. Forwarded: `orient` without a
  Conversation (the whole-Brain listing, Kinds, standing governance and `you_may`) and any
  foundation shape the composer does not read. Its parity test found that the foundation
  summarised an edited recent Turn by its first words (so did native `brief`); M5 has since made
  the foundation read such a Turn as it now reads (2026-11-30), and it no longer forwards.

- **`respond` asks a written choice natively (2026-11-30).** A reply that writes a choice for the
  owner, or ends asking leave, was forwarded whole. It raises the decision form on itself after the
  reply and its claim, where the run has asked no decision of its own, with the reader and form
  writer M4 ported for a run's end (`mentis_ops::choices`, `mars::run_reply::write_form`); the
  answer names it (`asked_as_decision_form`) and the rendering says so, or warns of a choice not
  asked. Only a text the native reader cannot read forwards. `check_rendering` of a draft that
  asks is still forwarded.

- **A Magnet-scoped grant is Python's at the door (2026-11-30, authority defect).** Python's
  mirror never carries a `magnet:` / `magnet-synthesis:` grant, because what such a run may name
  is judged per target (`worker._magnet_confined`). Native dispatch mints these grants itself,
  and the Rust door answered `orient`, `resolve`, `history`, `kinds`, `capabilities`,
  `check_rendering` and the lease ops for them under the operation set alone: a natively
  dispatched Magnet run could read any record. The door now forwards every call of such a grant,
  handed over with it. Test: `tests/magnet_native_door.rs`. **Open:** the confinement is not
  ported, so with no Python a Magnet run's tool calls are unavailable.

  **Since ported (2026-12-01):** `magnet_scope::decide` is `scope.why_not`, held to it case for case
  (`tests/magnet_scope.rs`). The door refuses an op outside the narrowed set natively; it confines
  and answers `orient` of the Magnet's Conversation, `resolve`, `history`, `kinds`,
  `capabilities`, `check_rendering`, the lease ops and `read_artifact` (`magnet_own_reach`); the
  exchange writes `respond`, `request_decision`, `request_input`, `anchor`, `react` (an anchor's
  Turn must be in the Magnet's Conversation, `_anchor_in_scope`), `record_discovered_work`
  (`turns::MAGNET_SERVED`) and `return_artifact` (`artifacts::MAGNET_SERVED`) are confined inside
  their op key, so a resend replays and a refusal records nothing (`tests/magnet_writes.rs`).
  **Complete (2026-12-01):** the Source reads (`why_not`'s outside reads, the owner's per-exchange
  authorization and its `magnet-outside-source-read` note), acquired objects, an exchange asked on
  a decision form, a purged artifact's origin and `answer` are native too, so every operation a
  Magnet run may call is confined and answered here. What still forwards is a shape the ordinary
  door forwards for any grant. Parity `--test magnet_scope` (every case decided natively, the notes
  row for row) and `--test magnet_writes`. Fixed with it: the reason recorded on the supply act of
  a Magnet's own material carried a run of stray spaces.

- **Acquired objects through the artifact rules (2026-12-01).** `artifacts.acquired_reach` is
  native (`artifacts::acquired_reach`): an acquired image is any grant's to read (the supply act
  says `acquired-source`, the answer names its collection and key), anything else acquired is
  refused with a pointer to `read_source`, an offered list leaves those out, a Quick Ask the same,
  and `workspace_objects` tells a run an acquired reference as Python does. Nothing forwards for
  being acquired (`respond`, `delegate`'s handed artifacts and `read_artifact` included).

- **`orient` of the whole Brain (2026-11-30).** Native for any admitted worker grant: every
  Conversation as it now reads with its Turn count, the Participant count, the Kinds in brief
  (over the native `kinds`), the standing Brain-wide governance and `you_may` under the authority
  in force, a hand-started session's split by `under`. The authority in force of a dispatched
  run is read through the writer in a job that writes nothing. Costs what Python's does (it lists
  every Conversation and counts every Kind); nothing is kept between calls, so `cache` says
  computed, and no tenfold guard applies to an answer whose size is the Brain's. Parity:
  `tests/orient_whole.rs`. Fixed with it: native `content_of` left out a field holding `False`
  or `0`, which Python says.

- **`check_rendering` of a draft that writes a choice (2026-11-30).** It forwarded; the draft
  is now checked and the run warned of each choice it has written and not asked
  (`render_check.with_choices`, the dry run's wording), read by the native reader. Forwarded:
  odd arguments, a NUL, and a draft whose choices only Python reads. `syntax` without a draft
  forwarded too until 2026-12-01; it is native (`mentis_ops::renderer_syntax`).

- **A `kinds` read under pressure is no longer forwarded (2026-11-30).** The op turned every
  record failure into "Python answers", a read out of time or a busy pool included, so a slow
  `kinds` (and whole-Brain `orient`, which composes it) was handed to Python. Pressure now stays
  pressure: waited out, then answered busy (owner, 2026-11-29). Other failures forward as before.

- **The six Source ops (2026-12-01).** The five reads (`source_reads.rs`) need no write family.
  `write_source` is the `write_source` family (`source_write.rs`): three steps, so that no fetch sits
  inside the writer -- an admission job that writes nothing (authority in force, a session's
  annotation, the op key, so a resend fetches nothing), the optional host's check or survey outside
  the writer, then one keyed job that asks again and records. It adds no SQL statement of its own
  (`door_query_plans.rs` already plans the Source, session and op-key reads it runs). Parity
  `--test source_write` (one script against Python's door, every answer and every row), and
  `--test source_write_front` (a front with no Python behind it). Differences from Python, all in
  how a preview is held, which is M6's design: `acquire` and `sweep` record the previewed bytes
  and do not fetch again; plan and draft identities are Rust's own, so a refusal naming a stale
  plan is worded differently; a newer plan of a collection supersedes the older one; a plan made
  before a front restart must be made again. A Quick Ask's, a Magnet's and an unauthorized call
  are refused natively.

The remaining baseline count is therefore **11 still-Python names** (`orient` is now Rust-owned
in both forms; `delegate` keeps the forwarded shapes above).

## M4 blockers that are now removed

M3 originally left any operation that could start, continue, wait for, review, or
attach evidence to a run in Python because Rust did not own dispatch and completion.
Commit `602e2216` makes native dispatch production and removes that sequencing block:

| Former M4 dependency | Worker operations now unblocked |
|---|---|
| Delegation and native start | `delegate`, `summon_participant`, `deep_dive` |
| Continuation and detached completion | `resume_intake`, `arm_detached`, the dispatching variants of `respond` and `record_outcome` |
| Follow-ups and recovery | `attach_follow_up` |
| Wait / wake and owner answers | `await_work`, `timer`, `answer`, and the continuation side of `request_input` |
| Review and completion reconciliation | `record_verdict` |
| Managed-context and result evidence | `workspace_objects`, evidence-bearing outcome and response variants |

These operations must call the native M4 seams; they must not recreate dispatch,
polling, recovery, or live-state ownership in the worker door.

## MCP/bootstrap inventory

- Dispatched and hand-started sessions already execute the Rust `mentis-mcp` binary.
  It owns MCP stdio framing, `tools/list`, `tools/call`, file bytes, write-key
  derivation and the activity-bound outbox.  Its parity oracle is
  `mentis.worker.serve` in `tests/mcp_bridge.rs`.
- `tools/mcp_bridge.py` is currently a Python launcher/discovery shim.  It locates the
  serving release and starts `mentis-mcp`; it is not itself an operation handler.
- `POST /api/worker/session` is Rust-owned behind
  `MENTIS_RUST_WRITES=session_grant`, but the baseline still adopts the resulting
  grant into Python's temporary mirror/table.  Final M3 removes that Python adoption
  and makes the Rust grant registry the sole core path.
- `mentis/worker.py` remains the behavioural oracle until every row above is owned by
  Rust.  Retirement means removing its runtime per-op dispatch and bridge entry point,
  while retaining renamed oracle fixtures/tests and their byte-for-byte expectations.

## Required proof for each remaining family

Every newly claimed family is admitted by the Rust authority and consent boundary,
executes keyed writes inside the M2 writer transaction, and returns a committed replay
for a lost response without repeating any record mutation.  Its differential fixture
compares status, response bytes and all affected record rows with Python.  Every query
is listed in the EXPLAIN-plan test, and a tenfold increase in unrelated history must
not materially increase the scoped operation's work or latency.

## `work_overview`: what it needs (m3ops, 2026-11-30)

`worker.Surface.work_overview` words nothing itself: it filters Python's one maintained read model and adds
`threads.owner_replied_later` per shown item. There is no Rust counterpart to compose from.

| Part | Python | Holds |
|---|---|---|
| Kept model | `operational/current_work.py` (1,222 lines) | one projection of every trunk, updated from a cursor by what each item read; rebuild, git and time windows; `standing` |
| One item | `operational/work_overview.py` (1,404) `project`, `_trunks`, `_title` | group, state words, origin link and number, agents, executions, follow-up, generation, claims |
| State | `operational/work.py` `trunk_status`, `is_trunk` | carrier, children, owed, awaited work, run ends, live observation |
| Stage | `operational/stage.py` (1,053) | commits, reviews, deployment; **runs `git`** |
| Runs | `operational/runs.py` `run_state` | recorded end, then what MARS holds now |
| Beside them | `completion` claim views, `result_destinations.structural`, `detached.operations`, `conversation.owner` | |

Native pieces already there: `work_title`, `working_views` (scoped incremental views),
`resumption::awaited_now`. The same model answers `/api/work`, `/api/owed`, Home's Work and `brief`'s outstanding
work (`routes.md`, R6), so it is one design and not a worker op. A native answer per call is excluded: unscoped it
reads all history, which is what the model was built to stop (2026-10-31, M0).

**Being built (coordinator's decision, 2026-12-01; lane m3ops).** `mentis_ops::current_work` keeps it in Rust: built
from the record at a start, brought up from the record's tail (`tail`, Python's `Store.since`) by a keeper thread with
Python's bounds (a reader's ask, else every 5 s), read through `CurrentWork::current` (a reader waits at most 2 s for
it to catch up with the record as it stood when asked). Steps, each READY on its own:

| Step | What | State |
|---|---|---|
| S1 | every expectation's state (`obligations`, placed by the ids each read), the trunks (`trunks`), `GET /api/owed` (`work.owed_by`), title text (`text`) | native; parity tests `tests/current_work.rs`, `tests/current_work_text.rs` |
| S2 | an item's base fields: title, origin link and number, replies, follow-up, generation, claim, later findings, proposed work | native (`work_items`) |
| S3 | `trunk_status` as an item reads it, over `resumption::Reading` (`artifacts::Rec` reads through a `Source`: the writer's `Txn` or a read scope) | native; `tests/work_status.rs` (every trunk, 24 transitions, real-Brain spread 308/308) |
| S4 | the whole item (`work_overview.project`): executions, agents, decisions, group, words, `_seen_open`, `_motion`, `_continued`, detached | native; every item byte for byte Python's per transition; real Brain 299 same, 9 forwarded (git) |
| S5 | `stage_of` | native, git included: `git_read` reads refs, loose objects and packs with no git process (S5b); what it can't be sure git answers the same (revision expressions, shallow/grafted/replaced history, alternates, an unreadable object) forwards; `tests/git_read.rs`, `tests/work_stage_text.rs` |
| S6 | items kept in `CurrentWork` (`work_items::KeptItems`, per-item reads placed from the tail, re-projected as the front's run observation moves); the `work_overview` op at the door | op native (`work_overview_op`), forwarding a model not current and an item Python words; `tests/kept_work.rs` (kept == fresh after every transition, op == Python's) |
| S7a | each item's result index (`result_destinations.structural`: `_result_index`, `update_turns`), pick-ups and carried completions kept in the model | native; items byte for byte with the index (`tests/work_status.rs`, real Brain 308/308) |
| S7b | `GET /api/work` for the owner (`work_overview.overview(kept=...)` + `result_destinations.overview`: groups, ledger `active_since`, limit, cursors, fingerprint, Admissions described) -- Home's Work and Quiet/Fluid's per-Conversation reads | native (route `work`); forwards another viewer, a since/limit read differently, a purged file; `tests/kept_work.rs` asks it every 3rd step against Python's route logic |
| S7c | Fluid's `inspect._Resolver` (pages citing records) | native (`inspect.rs`); `/api/work` no longer forwards a page citing a record |
| -- | `GET /api/work/<id>` (`work_overview.detail`, `WorkDetail`: the drawer, Workflow history and `changeable`, `result_destinations.detail` with its cursors and 409s) | **Python**: projected per request, not from the kept model; not in this lane's decided scope. Needs `workflow_change.history`/`changeable` and `trunk_status`'s Workflow progress natively |
