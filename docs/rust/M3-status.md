# M3 status: what the agent door serves in Rust, and what still forwards

Branch `rust-m3-agent-door` (on `rust-m2-writer`). Frequencies are `observed` calls in 7 days from
`load-harness/tools/load/mix.json`.

## Served by Rust

| What | Where | Evidence |
|---|---|---|
| The MCP bridge of every dispatched run (tools shown, write keys, outbox, artifact bytes, wire words) | `crates/mentis-mcp`, started by `mcp_servers_for` when the release ships `bin/mentis-mcp` | `tests/mcp_bridge.rs` (byte parity with `worker.serve`), `test_dispatched_idempotency` and `test_delegate_opkey_crash` with `MENTIS_MCP_BRIDGE` set |
| `permitted` for every scope, Magnet confinement included | `mentis-rules::permitted` | `permitted_matrix.rs` / `test_permission_matrix.py`: 13 scopes x 133 grant shapes x 58 names, allow, refuse, words |
| Reads at the door: `resolve` (843), `find` titles (138), `history` (118), `owner_decisions` (29), `capabilities` (15), `check_rendering` (9), `kinds` (3), `governed` (2) | `worker_reads.rs`, `object_worker_reads.rs` (for mirrored grants) | `worker_reads.rs`, `object_reads.rs` byte parity; `door_query_plans.rs`: 41 of 41 statements planned, no unlisted scan |
| `read_artifact`, `return_artifact` (opt-in, `MENTIS_RUST_WRITES=artifacts`): reach read in the writer's transaction, the supply act, `held.put`, the Admission, its act and `produced` | `crates/mentis-server/src/artifacts.rs`, `front/door.rs` (`artifact_answer`) | `tests/artifacts.rs`: 47 steps on two copies of one seeded Brain, status and body equal, every row of every table and every file under `artifacts/` byte for byte; all nine reach reasons exercised; one supply act per served read; 9 forwarded cases write nothing. `door_query_plans.rs`: its 10 statements planned, no scan |
| The Turn-writing core (`turns.rs`) and `record_discovered_work` on it (opt-in, `MENTIS_RUST_WRITES=discovered_work`): the Turn, its `in-conversation` link, Topic filing from the request's Turn, the expectation and act, `version_refusal`, the erasure guard, `pursuit_permitted` read in the job, and `render_check.of_turn` in the keyed transaction with the front's `Window` | `crates/mentis-server/src/turns.rs`, `front/door.rs` (`turn_answer`), `mentis-ops::render_report::of_posted_text` | `tests/turns.rs`: 21 steps on two copies of one seeded Brain, status and body equal (the rendering included, problems found and clean), every row of every table equal; a resend Python answers of what Rust wrote and the reverse; 16 concurrent sends of one key recorded once; 8 forwarded cases write nothing. `door_query_plans.rs`: its 3 statements planned, no scan |
| `POST /api/worker/session` (opt-in, `MENTIS_RUST_WRITES=session_grant`): a hand-started session's grant and its renewal, for an existing, bindable default Participant; the session's act in the writer's job, the grant handed to Python's table inside it | `crates/mentis-server/src/session_grant.rs`, `front/session_door.rs`, `web._adopt_session_privately` | `tests/session_grant.rs`: 13 steps on two copies of one seeded Brain, status and body equal, every row of every table equal, chains intact; 14 forwarded cases write nothing; 16 concurrent grants each granted once; a reference index behind the record isn't believed. `door_query_plans.rs`: its 13 statements planned, no scan |
| Op keys inside the writer transaction, no lock | `mentis-record::write::opkeys` (not yet called by the door) | `tests/opkeys.rs`: rows and hashes equal to Python's, 16 concurrent sends recorded once |

## Still forwarded to Python, by family, with removal point

"Unknown means forwarded" is unchanged: the door answers only `worker_reads::MOVED` and
`object_worker_reads::MOVED` and sends everything else on byte for byte. No new proxy.

| Family | Ops (7-day calls) | Why it forwards | Removal point |
|---|---|---|---|
| Leases | `claim_resource` (618), `release_resource` (233), `resources` (105) | **in Rust** behind `MENTIS_RUST_WRITES=leases` (`leases.rs`, parity in `tests/leases.rs`); forwarded for a session's lease in view, a path Windows resolves elsewhere, or words it can't spell | Python handler removed once TEST runs it |
| Artifacts | `read_artifact` (352), `return_artifact` (321) | **in Rust** behind `MENTIS_RUST_WRITES=artifacts` (`artifacts.rs`, parity in `tests/artifacts.rs`); forwarded for a Magnet, session or Quick Ask grant, an acquired admission, an asking Turn with an object reference, a request that waits on other work, a mirror push without `delivered`, an attachment no longer on its first Turn, a decision-form question, base64 Python reads its own way, a corrupt held blob | Python handler removed once TEST runs it |
| Conversation writes | `record_discovered_work` (285: **in Rust** behind `MENTIS_RUST_WRITES=discovered_work`; forwarded for `regarding`, a Conversation in Trash or a later version of one, a Topic of the request in another Conversation, a session or Magnet grant, a value `str()` would spell, a check only Python words), `record_material` (95: **common text-bodied form in Rust** behind `MENTIS_RUST_WRITES=ladder_writes`; see below), `challenge`, `withdraw_challenge`, `propose_suitability` and common `request_adoption` (**in Rust** behind the same family; see below), `open_conversation` and `open_topic` (**in Rust** behind `MENTIS_RUST_WRITES=conversation_writes`; see below), `respond` (52: **in Rust** behind `MENTIS_RUST_WRITES=respond` for a reply claiming nothing; see below), `record_verdict` (43), `summon_participant` (21), `request_decision` (15: **in Rust** behind `MENTIS_RUST_WRITES=decisions` for a form on no post yet; see below), `answer`, `request_input` (**in Rust** behind `MENTIS_RUST_WRITES=request_input`; see below), `timer`, `anchor`, `react`, the remaining `propose_*`, revision adoption, `change_workflow` | post-time render check, Conversation write guard and memos are Python; blockers below | end of M3 (simple acts), M5 (posting, governance) |
| Work reads | `orient` (222), `work_overview` (55) | read CurrentWork and live run state, which Python holds | M4 (projections maintained on write) |
| Composition and retrieval | `brief` (11), `recall` (11) | composition, condensation, ContextCache are Python | M5 |
| Dispatch and coordination | `delegate` (158), `await_work` (19), `attach_follow_up` (5), `arm_detached` (2), `deep_dive`, `resume_intake`, `workspace_objects` | dispatch to MARS, reassessment, evidence | M4 |
| Sources | `sources`, `source_history`, `source_links`, `read_source`, `search_sources`, `write_source` | R5.2 unmerged; acquisition is Python | M6 |
| Hand-started sessions | their bridge is now `mentis-mcp --session` (started by `tools/mcp_bridge.py`); `contribute` **in Rust** behind `MENTIS_RUST_WRITES=contribute` (observation, proposed-work; see below); `record_request`, `take_up` and `record_outcome` **in Rust** behind `MENTIS_RUST_WRITES=record_request` / `take_up` / `record_outcome` (see below) | the ops are Turn writers (below) | end of M3 / M5 |
| Grants the mirror does not hold | Quick Ask (`transient-read`) and Magnet scopes, for every op | `note_deleted_reads` and `_magnet_confined` (per-target reach) are Python | M3 end (Magnet reach), M5 (Quick Ask) |

**Artifacts: what was a gap, closed (`door.rs`, `tail::answer_committed`, `mirror.py`):**
- **No forward after a Rust commit.** For every write the door answers (artifact ops, lease
  claims and releases) the tail's checks are asked before the job; a refusal forwards with nothing
  written. After the job, `answer_committed` sends what was committed whatever the checks then say
  (a `Discard` discards the boot after sending), so Python never records a second supply act or
  lease. Tested: `tail.rs` (a committed answer is sent on either refusal, never forwarded), and
  `tests/artifacts.rs` (exactly one supply act per served read, on both sides, none otherwise).
- **`delivered` is mirrored** (`mirror.mirrored`, `grants::Grant::delivered`), and
  `drawn_on_by_governed` is ported (standing via `mentis-rules`, the Kind's `knowing`, links nothing
  ended, held Admissions). Only a push without it (an older Python) still forwards where a
  `draws-on` link could matter.
- **Quick Ask's grant is mirrored,** for `read_artifact` only; every other transient op forwards at
  the door. A deleted-material answer forwards (its banner note is Python's memory).

## What blocks routing any write family to Rust

1. **Python's memos do not see a Rust commit.** `Conversations._recall` and its kind are keyed by
   `Corpus.writes`, an in-process count ("no use as a clock between processes"). A Rust commit
   would leave Python serving answers from before it. Needed first: `Corpus.writes` folds in the
   write connection's `PRAGMA data_version` (which moves on another connection's commit), or
   Python's writes go through the Rust writer (M2's write door). Lane A.
2. **The grant mirror holds only `corpus`, `scope`, `operations`.** A write needs the grant's
   `participant`, `instance`, `runtime`, `expectation` and `conversation`, and
   `_authority_now`'s narrowing by the owner's later word. The push and pull schema
   (`mentis/mirror.py`, `front/grants.rs`) must carry them, and the narrowing must be read from
   the record inside the writer's transaction (the plan: authority is never served from a view).
3. **No index on `operational.act`** -- addressed by `0003-operational-act-index` (additive,
   min_reader 2; Rust reads a Brain at 0002 or 0003), to be integrated with M2.

`opkeys.keyed`'s per-(participant, op) lock in Python is left to M0 (its own increment); the Rust
side has none.

## The next write families, by call frequency (load-harness `mix.json`, 7 days)

| Op (calls) | What it writes | What it needs first | Where |
|---|---|---|---|
| `read_artifact` (352) | a supply act, beside bytes read from `artifacts/` | `artifacts.reachable` (lineage, Magnet and Quick Ask reach) and held-file reads | **moved** (`artifacts.rs`) |
| `return_artifact` (321) | bytes into `artifacts/`, its entries and act | the held-file store write (digest, sidecar, `artifacts.py`) | **moved** (`artifacts.rs`) |
| `record_discovered_work` (285), `respond` (52), `request_decision` (15), `request_input`, `answer`, `take_up`, `contribute`, `record_request`, `record_outcome` | a Turn (`Conversations.say`: the entry, its version and membership links, Topic filing), an expectation, the act | **the Turn-writing core** ported once to Rust, and the post-time render check every Turn writer answers with (`TURN_WRITERS`, `render_check.of_turn`, `mentis-extract` holds the engine) | M3 end / M5 posting |
| `record_material` (95), `request_adoption`, `challenge`, `withdraw_challenge`, `propose_*` | governed-material entries and ladder acts | the ladder's own writes (`conversation/ladder`) | M5 governance |
| `record_verdict` (43) | a verdict act on a run's result | completion's reads of the run (`operational/completion`) | M4 |

**Left forwarded because they start or continue runs (M4 dispatch):** `delegate` (158), `summon_participant` (21), `await_work` (19), `attach_follow_up` (5), `arm_detached` (2), `deep_dive`, `resume_intake`, and `respond`/`record_outcome` where their answer carries `dispatch`/`dispatches` or the learning hook.

## The Turn-writing core: what it is made of (built: `turns.rs`)

Every posting op writes through `Conversations.say` and answers with `rendering`
(`worker._operate`, `TURN_WRITERS`), and both run inside `opkeys.keyed`'s transaction, so the
rendering is part of the key's stored result. The Rust core is one job that does all of it:

| Piece | Python | In Rust already | Still to write |
|---|---|---|---|
| Writable check | `ensure_writable` (erasure guard's `home`), `version_refusal` | the writer's row guard refuses, but not in Python's 409 words | ask the guard's home first and forward a trashed/deleted Conversation; `version_refusal` (superseding link `frm=` the Conversation) |
| The Turn | `say`: contribution entry (Kind's current version, `fields` check), `in-conversation` link, `replies-to` link; `anchors.check_parts` | `append_entry`, `RELATION_VERSION`-style lookups (`artifacts.rs`) | the Kind lookup and fields check; forward any part that isn't plain text until anchors are ported |
| Topic filing | `topics_of` (`_links_now(about-topic)`, `stands`), `assign_topic` (`filing`, `conversation_of_topic`, `linked_into`) | `mentis-rules` standing reads | the filing writes |
| Expectation and act | `expect`, `record_act` | `append_act` | nothing beyond the rows |
| Render check of the written Turn | `render_check.of_turn`: `check_parts`, `about_unresolved`, `said` | the engine and words (`mentis-extract`, `mentis-ops::render_report`) over a `Window` and a read scope | run them on the job's own transaction (`artifacts.rs`'s `InTxn` adapter shows the shape), with the front's `Window` handed into the job |
| Per-op extras | `record_discovered_work`: `completion.check_regarding/link_regarding`, `pursuit_permitted` (`is_finding`, `owner_decided` reads `reconsideration-offered` by act, `discovery`, `follow_up_for` read authority); `respond`: `prose_decisions.raise_from_reply`, `with_choices` | `is_finding` (`artifacts.rs`) | forward `regarding`; port `pursuit_permitted` reading authority in the job (never from the mirror) |

Parity follows `tests/artifacts.rs`: seeded Brain, two copies, every row, every file.

The order that follows from this: `read_artifact` and `return_artifact` (no Turn), then the Turn-writing core with the render check, which unlocks the posting ops together.

**Built (`turns.rs`), how each piece above landed:**
- *Writable check:* the writer's row guard is asked by writing; its `NotWritable` forwards with the
  job rolled back, so Python says its 409. `version_refusal` forwards.
- *The Turn:* plain text parts only (an anchor or any other part forwards); the Kind's current
  version and its `fields` read in the job.
- *Topic filing:* the request's Turn's filings that stand, written for the new Turn; a Topic of
  another Conversation forwards (Python asks that Conversation's guard first).
- *Render check:* `render_report::of_posted_text` on the job's transaction (`InTxn`), the bundle
  read before the job; an engine failure, a malformed report or a NUL forwards.
- *`pursuit_permitted`:* walked up the request's line by `caused_by` in the job: the owner's word
  on each level (their own continuations, follow-ups attached whose request is theirs), never an
  agent's. `owner_decided` is nothing for a finding the job just made: no earlier act can name it.
- **Every door write job rolls back on a forward** (`leases::rolled_back`, ending the lease,
  artifact and Turn jobs): a forward is the job's error, wherever it was found, so nothing of it
  is committed. `tests/leases.rs::a_forward_found_after_a_write_commits_nothing` injects one after
  an append.

**`respond` (52), built** behind `MENTIS_RUST_WRITES=respond`, for a reply that claims nothing:
- *Admission from the record:* `respond` is `ORGANISES`, so the door does not refuse it from the
  mirror's operations (`turns::admits_in_job`); the job reads `authority_in_force` (the request's
  `authority-granted`, the owner's explicit grants on their continuations, narrowing from above
  only by a later word) and `_authority_now`'s scope, and forwards what it doesn't admit.
- *Served:* the run's identity checked against its `execution-started`, one answer per run (the
  refusal in Python's words), one plain text part (or `text`), the reply under the request's own
  post, `turn-said`, and the rendering.
- *Forwarded, decided before anything is written:* an outcome claim (`outcome`, `fulfils`, or text
  that could hold an outcome fence: completion's reconciliation, which can start work), a reply
  that could hold a written choice (`prose_decisions` raises a decision form; `with_choices`), a
  decision form of the run waiting for its answer post, `results`, any placement other than the
  request's own post, several parts or a non-text part, and a run identity Python refuses.
- Parity: in `tests/turns.rs` beside `record_discovered_work` (30 steps; widened admission served,
  resend replayed, second answer refused); 9 forwarded `respond` cases write nothing.

**`request_decision` (15), built** behind `MENTIS_RUST_WRITES=decisions` (`decisions.rs`, on
`turns::job`), for a form on no post yet:
- *Checks in Python's words:* `validate_batch` and `validate_question` ported whole, so every
  problem is refused as `InvalidDecision` words it (`path: code (SAYS)`), in its order; then
  `_write_decision_form`'s own refusals (no request, no Conversation). `_POINTERS`, `_LOCAL` and
  `self_contained` are matched by hand with `re`'s leftmost, greedy-with-backtracking semantics
  and its Unicode reading of a `str`: `\w`, `\d`, `\s` by the oracle's character tables, `re.I`'s
  folds of the pattern's ASCII letters (`İ`, `ı`, `ſ`, the Kelvin sign), and `casefold` by the
  oracle's table (`mentis_record::pyunicode`, rebuilt from the oracle and compared whole by
  `tests/pyunicode.rs`); `the_hand_matchers_agree_with_re` checks them against Python's on 20,000
  generated texts, letters, marks, digits and spaces outside ASCII among them.
- *URLs* are read by a port of the oracle's `urllib.parse.urlsplit` (`pyurl.rs`: the WHATWG strip,
  the scheme, `_splitnetloc`, the bracket checks with `ipaddress`'s IPv4 and IPv6 parsers, the
  NFKC check by the oracle's table of characters whose NFKC form holds a delimiter), so a port, a
  user, brackets and text outside ASCII are served; `the_split_is_pythons` compares 30,000 generated
  URLs. *`questions`/`options` sent as JSON text* are read by `pyjson::loads` where it agrees with
  `json.loads` (kept as text where Python raises); `json_text_is_json_loads` compares 30,000.
  *Several unknown keys* are refused sorted: Python's refusal now lists them sorted too (a set's
  order was the hash seed's; `test_unknown_keys_are_refused_in_sorted_order`).
- *Written in the job:* the `decision-form` act, one `kind="decision"` expectation of the owner per
  question (form, index, words, presentation, `unheld`, requester), `decision-requested`, and the
  answer `decision_form` draws (with `presentation_status` validated as stored, and C7's `unheld`
  and warnings, record ids read in the job).
- *Forwarded, before anything is written:* `on` (thread placement, `inert_refusal`), a run whose
  earlier form waits for its answer post (`_pending_form_of_run` folds), JSON text `json.loads`
  reads and `pyjson` can't hold (a lone surrogate escape, nesting past its depth), a request that
  isn't an expectation, a non-text `because`.
- Parity in `tests/turns.rs` (now 14 more steps): forms served from JSON text, in French, with
  URLs `urlsplit` takes (a port, `[::1]`, a host outside ASCII); refused word for word for a
  duplicate label by casefold (`Straße`/`STRASSE`), a pointer word spelled `ſee`, `Approve thiſ
  work?`, three unknown keys sorted, a user in a URL, an IPv4 address in brackets, a host whose
  NFKC form holds `/`, JSON text that doesn't parse; 4 forwarded cases write nothing. No new
  statement. The reference index's `\w` (`write/refs.rs`) is the oracle's too now: an id beside
  a mark or a symbol Rust calls alphabetic is indexed as Python indexes it, no longer refused.

**`_session_annotations`, built** (`turns::Annotation`, `session_annotation`): for a
`manual-session` grant the job computes `authorization(authorized_by, under)` (its `ValueError`
words refused before the key is asked, as the route's annotation around `keyed` does) and puts
`host_claimed` and `authorized_by` first in the `detail` of every act by the session's actor
(`annotate`), the key's own act included (`opkeys::Call::extra`), and the session's execution and
runtime on its acts written with none (`session_of`). The mirror now carries the grant's claimed
`host` (`mirror.IDENTITY`, `grants::Identity::host`, absent from an older push). Only ops in
`turns::SESSION_SERVED` are served for a session; every other session op still forwards.

**`contribute`, built** behind `MENTIS_RUST_WRITES=contribute` (`contribute.rs`), session only
(the scope `permitted` gives it): all four kinds (`finding`, `problem`, `observation`,
`proposed-work`), the Turn in the Brain's Contributions Conversation (found by its Brain-wide op
key; the session joined to it first), the
proposed work's expectation addressed to the owner, or the finding/problem ladder entry with its
Turn and held evidence as basis, `material-recorded`, `produced`, `contribution-recorded`, every
refusal in Python's words. Forwarded with nothing written: artifact byte-range citations (held-file
digest/range checks), `regarding`, a session's `under` (`_session_carries`), a Brain whose
Contributions Conversation isn't opened yet. Parity in `tests/turns.rs` (168 steps): findings and
problems are served beside observations/proposed work (with and without host and authorization, a
join, and evidence), replays and refusals; 16 concurrent sends of
one key record once; every forward writes nothing. `door_query_plans.rs` plans the op key's look
(`opkeys::BY_KEY`): 56 of 56.

**`record_material`, common form built** behind `MENTIS_RUST_WRITES=ladder_writes`
(`ladder_writes.rs`): text-bodied `knowing: that|how` material for worker and session grants, with
plain held basis references, the material entry, basis links, `material-recorded`, Persona
provenance and optional `produced` edge in one keyed transaction. Session contextual outcomes with
the declared `text`/`result`/boolean `attempted` body and held `outcome-of`/Turn-or-Conversation
`in-context` are also native. Other richer bodies, a carried run's outcome placement, artifact
byte-range citations and `regarding` still forward before writing. The mirror
now carries additive `persona` identity provenance (older pushes default it to null). Parity in
`tests/turns.rs`: 173 steps, response and every SQLite row equal; all forwarded cases leave the
record unchanged. See `M5-record-material.md`.

The compatibility alias `propose_material` owns this common form for both non-adoptable and
adoptable Kinds. Non-adoptable material returns Python's explicit `request: null` and reason;
adoptable material records the owner request atomically with the evidence. The ordinary
`request_adoption(entry=...)` path is native too, for worker and hand-started-session grants, with
its reason note, proposal link, owner-addressed Turn, decision expectation and act in one keyed
transaction. An explicit `replaces` set is native: references are held, deduplicated, confined to a
dispatched run's delivered material, linked as inert supersession proposals and carried unchanged in
the owner request. This deliberately fixes the Python `propose_material` alias dropping that admitted
argument. Inferred replacement proposals still forward before writing. The session fallback
Conversation is found through FTS5 and exact standing validation.

Common text-bodied revisions are native through both `request_adoption(of=..., body=...)` and its
`propose_revision` compatibility alias. A dispatched run is confined to a predecessor it was
delivered; the candidate, its derived-from ground and material act, inert supersession proposal,
owner request and decision ask commit under one key. Richer bodies and `supports_with` revision
evidence still forward before writing.

**`challenge`, common form built** behind the same `MENTIS_RUST_WRITES=ladder_writes` family:
worker and session grants may challenge one held target with a nonblank reason and plain held
evidence. The established objection note, its `disputes` link (which owns the evidence),
`material-disputed`, keyed receipt and returned standing are one writer transaction. It revokes
nothing. `regarding`, malformed/inert references and legacy or renamed substrate vocabulary forward
before commit so Python retains those diagnostics. `withdraw_challenge` likewise owns an open dispute
attributed to the caller: it checks indexed resolution links, records the established withdrawal note,
`withdraws` and `challenge-withdrawn`, and refuses to own another participant's or an already-resolved
challenge. The returned standing is one indexed incoming-link read scoped to the target; unrelated
history is never read. Parity in `tests/turns.rs` includes worker/session challenges, evidence
deduplication, replay/conflict, withdrawal and forward rollback.
See `M5-challenge.md`.

**`propose_suitability`, built** behind `MENTIS_RUST_WRITES=ladder_writes`
(`suitability_writes.rs`): worker, organising and hand-started-session grants validate the complete
suitability statement, check each evidence id by indexed act/entry point lookup, override any claimed
`proposed_by` with the grant Participant, and append `suitability-proposed` in the keyed transaction.
It never establishes or changes suitability. Parity in `tests/turns.rs` compares worker/session
proposals and validation refusals row-for-row with Python. The tenfold guard adds 2,000 unrelated
Turns and bounds the unchanged evidence lookup; the door-wide plan guard remains index-only. See
`M5-suitability.md`.

**`open_conversation` and `open_topic`, built** behind
`MENTIS_RUST_WRITES=conversation_writes`: carried organising work and hand-started sessions create
and establish Conversations, join their opener, and create Topics in the permitted Conversation in
keyed transactions. Organising authority and session Topic placement are read at the writer's
current record position; request fields never confer either. Parity and both tenfold guards are in
`tests/turns.rs`; see `M5-conversation-writes.md`.

**Turn secondary fields, built:** `/api/turns?ids=&fields=` now answers the requested subset of
`addressees`, `expectations` and `returned_with` through the same constant-statement batched read as
the Conversation secondary window. Any pending Turn forwards the request whole so Python preserves
its per-id exception rows. The byte oracle covers selection, order, deduplication and refusals; a
tenfold guard proves unrelated history does not affect output or cost.

**Conversation origin, built:** `/api/conversations/<id>/origin` resolves deep-dive lineage in
Rust through the same anchor/version/deletion reading as Turn anchor parts. It reads only the one
`opened-from` link, anchor, anchored Turn and parent Conversation; an ordinary Conversation answers
`origin: null`. The Python/Rust fixture covers both and a parent with tenfold unrelated history.

**Conversation instructions, built:** `/api/conversations/<id>/instructions` serves the exact
`instructions` piece of the legacy full form from active Conversation placements and current Kind
declarations. It includes any Kind that declares `knowing: how` (including Persona behaviour), not
only material named `conversation-instruction`; its bounded read never folds Turn history.

**`record_request`, built** behind `MENTIS_RUST_WRITES=record_request` (`session_work.rs`), session
only: the Turn in the named Conversation (`_named_conversation`), its lines (note, authorization
with the session's alias, repository, branch), the expectation of the session (`manual_session`,
`session_execution`, follow-up, Persona and Workflow that stand, runtime, note, authorization,
repository, branch), `manual-session-request-recorded`, and the rendering.
- *Under `parent`, authority from the record in the job:* `owner_stop.parked_over` (the newest park
  on a level after every word of the owner's at or below it, by append order; `Act::seq`) refused
  in `why`'s words; the parent recorded by this session or another session's Participant
  (`_session_side`, `is_session_participant` by `idx_operational_actor`); `follow_up_for` inherited
  and never widened. Python asks the stop twice (before and inside its write's transaction); the
  Rust job is one transaction, so its one check is both.
- *Refused in Python's words:* `under`, no Conversation, no text, `authorized_by`, `follow_up`
  (`follow_up_value`'s `ValueError`), a Persona or Workflow that isn't one or doesn't stand.
- *Answered as the route answers `say`'s own refusals, before anything is written:* a
  Conversation in Trash or deleted, 409 with `ensure_writable`'s refusal (`code`, `conversation`,
  `refused: true`, `kind: ConversationNotWritable`; the writer's guard asked first by
  `Txn::ensure_writable`), and a later version of one, 400 with `version_refusal`'s words
  (`kind: Refused`, its root by `corpus.history`'s walk). *A value that isn't text* is spelled as
  `str()` spells it (`artifacts::py_str`: `None`, `True`, digits, a float's repr, `inf`, lists and
  dicts by `repr`) in every argument `record_request` reads with `str(...).strip()`.
- *Forwarded with nothing written:* a value whose `repr` holds text outside printable ASCII (its
  escapes are `repr`'s), a version line whose superseding link is itself superseded, a depth too
  large to hold.
- Parity in `tests/turns.rs` (89 steps): 11 served (parents of its own, of another session,
  retried after a park; the inherited permission narrowed, never widened), a replay, 18 refusals;
  16 concurrent sends of one key recorded once; 3 forwards write nothing. `door_query_plans.rs`:
  57 of 57. Since: in Trash (409), a later version (400), a list, a float, a large int, an object
  and `None` spelled by `str()`, a number for a Conversation; 1 forward writes nothing.

**`take_up`, built** behind `MENTIS_RUST_WRITES=take_up` (`session_work.rs`), session only:
discovered work assigned to the session (`expectation-assigned`, `taken_up`), nothing dispatched,
answered with its generation and `workflows_of(governed_named(picked))` (a reference whose Kind's
`form` declares an `activities` input, with its stored name).
- *`under`, from the record:* `_session_carries` -- recorded by a session (`_session_side`), taken
  up by one (`assigned_carrier` by `at`, the assignment's `taken_up`), or the owner's
  `session-coordination-granted` in force (revocations read) -- refused in Python's ownership words.
- *Authority in the job:* `parked_over` for the carried request and the picked work (Python asks
  again inside its assignment's transaction; here one transaction holds both); `discovery`;
  `pursuit_permitted` (`is_finding`, `owner_decided`, `follow_up_for`) with its origin checked
  against the carried request's; `owner_selected` (the owner's `work-pursued` and the resolution
  it names). `owner_decided` reads every `reconsideration-offered` naming the finding by the
  reference index (`act:reconsideration-offered`, `idx_ref_index_target`), plus any offer written
  after the index's mark (`ref_index_mark.op_seq`, by `seq`): no scan of every offer.
- *Forwarded with nothing written:* a question of a decision form (`asked_on`), a request on no
  Turn, a value `str()` would spell.
- Parity in `tests/turns.rs` (111 steps): 6 served (permission, a taken-up trunk, the owner's
  grant and choice, a deferral later chosen, a governed finding), a replay, 15 refusals (dismissed,
  awaiting, deferred, withdrawn, carried, stopped either side, another line, not discovered, not a
  request, no `under`, not carried); 16 concurrent sends of one key assign once; 2 forwards write
  nothing. `door_query_plans.rs`: 60 of 60.

**`request_input`, built** behind `MENTIS_RUST_WRITES=request_input` (`inputs.rs`), for a
dispatched run (a session holds no wait: `permitted` gives it none): the set named, or the shared
set of the named block already open on the post (`open_set`'s find), checked in the Conversation
this run may act in (`_where`); the `kind="input"` expectation of the owner (or the requester),
`ready_before` from the set's marked-ready entries (`_members`' order), `input-requested`, and
`ready_now` from the set's heads and its last marked-ready (`state`'s `ready`).
- *Refused in Python's words:* no carried request, `under`, not a response set, no block named, a
  post in no Conversation, somebody else's own set, a Conversation that isn't one.
- *A block with no set yet* has one opened (`responses.open_set`): the shared set found by
  Python's `==` on `part` (a float equal to a whole number finds it), else the block's rules checked
  first by the UI's own fill check (`checkAnswers` through the render engine, `mentisAnswers`, the
  same wrapper Python compiles), refused in `_one`'s, `_block_check`'s and `_refuse_unsaveable`'s
  words (no such Turn, not a Turn, no such text part -- a `part` that isn't a whole number among
  them -- no block of that name, not saveable, refused), then the set, its `responds-to` link and
  `response-set-opened`.
- *An earlier wait of the request on the same set* is answered as Python answers it (`already`,
  nothing written) unless the owner answered it (`_input_given`: a marked-ready since the wait by
  the person it is owed by, or their withdrawal), when a new wait is recorded.
- *A `because` that is a whole number* is stored as its digits, as SQLite's text column keeps
  Python's `7` (and the chain hashes `str(7)`).
- *Forwarded with nothing written (transitional):* a post with versions or a deletion on its line
  (`post_root`, `inert_refusal`), another Conversation opened under the request (Python words the
  place refusal in its own sentence), a `part` of `True`/`False` compared with a set's (an int to
  Python), a fill check the engine could not run (Python words the exception), a `because` that is
  a float, a bool, a list or an object (Python stores a float or bool through SQLite's own text
  conversion, and fails in its store with a 500 on a list or an object: there are no refusal words
  to match), a set whose block part `state` can't read after the commit.
- Parity in `tests/turns.rs` (148 steps): 7 served (with `ready_now`; a set opened and then found;
  a whole-number `because`; a wait the owner answered, waited on again), 2 answered `already`, a
  replay, 9 refusals; 16 concurrent sends of one key wait once; 2 forwards write nothing.
  `door_query_plans.rs`: 64 of 64.

**`record_outcome`, built** behind `MENTIS_RUST_WRITES=record_outcome` (`outcomes.rs`), session only:
the outcome Turn under the request's own post, `manual-session-outcome-recorded` (references,
runtimes, the `ENTRY_REF` ids in `about`), the session's claim (`completion.claim`'s detail:
`owner_wait`, evidence by `one_line`, the trusted `result_kind`/`because`), remaining work (its Turn,
the expectation caused by the outcome act, `work-discovered`), `completion.reconcile` (met, or met
by another path already), `reconsider_after`, and `learning.after_outcome`'s answer -- all in one
transaction with the op key. `learning` and `rendering` are added after the key is recorded and are
not in what a resend gets (`opkeys.writing` records the answer before either, as in Python).
- *Authority from the record in the job:* `_session_side`, `_taken_up_by`, the owner's
  `session-coordination-granted` in force (closing and claiming), `may_claim` (recorder, carrier or
  owner's grant), the owner's stop over remaining work (`parked_over`, `why`'s words).
- *The learning hook, decided in the job after the writes* (what Python reads after its commit):
  `_scope` (findings deferred, owner-chosen by their `work-pursued`, within the permission by
  generation and `follow_up_label`; work recorded by the person the request answers to or after
  their act; a Workflow change; procedural material moved), `_corrections` (a single correction),
  in Python's order and words. A signal that fires forwards -- the job rolls back -- because Python
  opens the evaluation and its `dispatches` after the commit (M4).
- *Python's character properties* are now Rust's (`mentis_record::pyunicode`: `isprintable`,
  `isalnum`, `\w`, `\d`, `isspace`, generated by `tools/rust/gen_pyunicode.py` from Unicode
  15.0.0 -- the deployed runtime's Python 3.12, which is what writes while Python still writes --
  and checked against it whole by `tests/pyunicode.rs`, whose guard fails if
  `MENTIS_PARITY_PYTHON` is of another Unicode version; the devbox oracle for it is
  `~/src/oracle-venv-312`), so `one_line` serves text outside ASCII.
- *Refused in Python's words, before anything is written:* not a session's work (ownership), a
  result it doesn't know, no outcome, remaining work under a stop, remaining work with no text,
  `under`.
- *Forwarded with nothing written* (transitional): a claim short of met (its `continuation`, and
  the adopted material `knowledge.considered` reads its words against: M5), `approval`
  (`decision_approval.bind`), a placement other than the request's own post (the thread's words), a
  run, delegation, wait, decision, input, awaited or detached work under the request or a review
  step in its Workflow (`_rules`, which read runs: M4), a finished trunk the owner is asked about or
  whose offer is returned (`offer_reconsideration`), a learning signal, an open challenge anywhere
  in the record (`_contested` reads the brief's governance: M5), standing material the claim names
  where the carrier was ever delivered anything, a failed run, a value `str()` would spell.
- Parity in `tests/turns.rs` (139 steps): 8 served (met with references, runtimes and `owner_wait`;
  met by another path; remaining work under an open trunk; no claim for another session; a prior
  correction; a Workflow change; an owner-chosen finding; text outside ASCII), a resend replayed
  both ways (the remaining-work outcome), a key reused, 8 refusals; 16 concurrent sends of one key
  recorded once; 8 forwards write nothing (one, a fired signal, found after the writes), and an
  open challenge forwards (`an_open_challenge_leaves_the_outcome_to_python`).
  `door_query_plans.rs`: 64 of 64 (the record's challenges by `idx_entry_definition`, the links
  closing one, a carrier's deliveries).

**`POST /api/worker/session`, built** behind `MENTIS_RUST_WRITES=session_grant`
(`session_grant.rs`, `front/session_door.rs`):
- *Why:* on TEST (20261128-325fdaa) the load harness's 16 agents asked for their grants at once and
  waited p50 16.9 s, p95 17.3 s. The cost was `session_identity.bindable_problem` evaluating every
  expectation in the Brain (`expectations(of=pid)`), twice per grant, under the writer's lock. A
  Python fix comes first (`_carries_for_another`: only the expectations that name the
  Participant, by the same carrier rule; one `bindable_problem` per Participant per `resolve`).
- *Authority:* the route needs no owner session (`OWNER_AUTH_EXEMPT_POST`); its scope is
  `SESSION_SCOPE` and its operations `AUTHORITY`, fixed; there is no request to narrow it; it ends by
  `/end` or a restart, both Python's. What the job checks is who the session may be, read in the
  job: every Participant (renamed ones presented), the owner, each of `bindable_problem`'s reasons
  (the entry this route wrote; no `execution-started` or other execution as it, read by its actor;
  no runtime default; no Persona or intake designation; no work of somebody else's it carries, by
  the reference index when it has caught up, else by the acts), `refuse_reserved`, and a renewal's
  history. Served only for an existing default the walk stops at; everything else forwards.
- *Python learns of the grant inside the job:* after the act is appended and before the commit, the
  job posts it to Python's `POST /private/grants/session` (boot secret, 1.5 s), which holds it as
  `grant_session` would (`Authority.adopt_session`, pushed to the mirror) or refuses: an execution a
  live grant holds (the route's `session_held`, here atomic), another corpus, a host the front
  defaulted that Python doesn't name itself (`GetComputerNameExW` / `gethostname` against
  `socket.gethostname`). A refusal or a timeout forwards with nothing written; a grant taken whose
  job then did not commit is given back (`/drop`) before the request forwards.
- Parity (`tests/session_grant.rs`): 13 steps (start, resend, renewals, a renamed default, a
  lowercase one, whitespace, the machine's own host) equal in status, body and every row with
  chains intact; 14 forwarded cases write nothing (Python answers them 200 for a Participant it
  creates, 400 or 403 otherwise); 16 concurrent grants equal to Python's, act for act;
  `tests/test_session_grant_adoption.py` for Python's side.
- Measured on devbox, a Brain-master copy behind the front, 16 concurrent grants, 8 rounds each on a
  shared box: before, wall 5.4-10.5 s (sequential 344-389 ms a grant); the Python fix, 1.1-2.2 s
  (48-83 ms); Rust, 0.16-0.28 s (6-7 ms), with one slow request in some rounds (1.4-2.5 s, every
  configuration had one).

**Remaining, in order:** the rest of M5's ladder/governance write doors (the richer
`record_material` forms, adoption and adoptable proposal aliases), then the claim path of `respond` and `record_outcome`'s claims
short of met (completion's
`continuation`/`reconcile` and `knowledge.considered`), and the learning hook's evaluations and
`dispatches` (M4).

**M5 Conversation live-work pieces:** the legacy full form's `origin`, `instructions`, and
`linked` fields now have independent Rust reads, so clients pay only for the piece asked. `linked`
uses set-based reads for up to 64 current memberships and forwards whole for richer Turn shapes;
its exact Python parity, unrelated-history guard, route oracle and door-wide EXPLAIN coverage live
in `conversation_window.rs`, `object_reads.rs`, and `door_query_plans.rs`. `awaiting` and
`failures` now share a set-based original-addressee status read with exact Python wording. `owed`
is likewise independent: one Conversation-scoped expectation selection feeds the existing batched
state projection, live overlay, reply ancestry and alias reads. It returns the full outstanding
Python rows without folding unrelated history. Together these endpoints complete the legacy full
form's Conversation-level live-work pieces.
