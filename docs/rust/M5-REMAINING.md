# M5 remaining: every route and op that can still forward to Python

> **Note (2026-12-11).** Run consent, Permission Mode, compiled permission rules and Mentis's
> answering of runtime permission requests, where this record describes them, were retired on
> 2026-12-10 and removed from the code on 2026-12-11. Those parts are history, not current
> architecture or implementation guidance. Current: [`docs/execution.md`](../execution.md).

Coordinator requirement (2026-11-30 01:00, `builders/m5find.md`): M5 is complete when its Python
routes are retired (MIGRATION-PLAN.md M5 row: posting, fields, threads, composition, condensation,
brief, recall, find, governance read and write; `conversation/*`, `fluid` commands). This document
is the inventory of what still forwards, the exact shapes that forward, and for each whether it is a
**mandatory core path** or an **optional capability** under the Python boundary in RULES.md.

Mechanics of a forward, for every entry below: the Rust front answers what it owns and returns
`NotOwned` for the rest; with Python attached the request is proxied byte for byte; in the
Python-free core the same shape is answered as an unavailable capability (503), never sent to a dead
upstream. "Forward" below always means this seam.

Classification rule applied (RULES.md, owner 2026-11-29): a shape is **mandatory core** when the
Mentis core must do it without Python — posting, conversation and thread reading, retrieval,
composition and governance over the record. A shape is an **optional capability** only when it
depends on Python's ecosystem (Sources/document acquisition) and already degrades as "unavailable".
No forward may be declared optional to avoid porting a record feature.

## 1. Posting — MANDATORY CORE

The native posting door is `POST /fluid/api/posts` (`crates/mentis-server/src/front/post.rs`), for
`record-only`, `ask-participant` (new work or a reply that may continue work) and `ask-mentis`
(`crates/mentis-server/src/agent_post*.rs`, `M5-agent-post.md`). Everything else about posting
forwards.

### 1.1 A request addressed to an agent — the owner-asked work path (mandatory; m7offline2 finding)

The Python-free core cannot record a new owner request for an agent: a post with
`action: "ask-participant"` or `"ask-mentis"`, or any `dispatch` spec, answers 503 without Python.
This is the core loop of the product (posting that addresses an agent → expectation recorded →
dispatch), so it is the first mandatory family.

Native target shapes, in order (each richer element stays a compat forward until owned):

1. **Done** — `ask-participant` for new work, as the composer sends it: plain text parts, Topics,
   one or more specs with named runtime/model/effort, Persona selection and `coordinate`, the
   declared-default judge, and the native dispatch hand-off (`M5-agent-post.md`).
2. **Done** — `replies_to`: continuations (`posting.continuation`, `continued_request`, inherited
   requirements, Workflows and runtime), `in_reply_to`, and the claim a replied-to question was
   holding. Residual forwards, mandatory and listed with §1.3: a reply to deleted material
   (Python's refusal words) or to a non-Turn entry.
3. **Done:** `governed`, `consent`, `follow_up`, `authority` on a spec. Still forwarded
   (mandatory): `execution_mode`, `requires`/`difficulty` and the other stated requirements,
   `repository`, `reach`, `yield_to_review`'s `review_of` inputs; Python's refusal words for an
   invalid consent. **Done (2026-12-01):** a consent on a continuation whose work has a run open
   (`consent._after_set`): see "Live-run recheck" in `M5-agent-post.md`.
4. **Done:** `ask-mentis` intake, its permission object, and the reply `follow_up_target` hands
   straight to open work, a hand-over carrying a Permission Mode included (live-run recheck,
   2026-12-01). `resume_intake` is M4's.
5. **Done:** `chose` — answers, withdrawals and the resumption a closed form starts
   (`agent_post_chose.rs`, on the native claim), answers to a run's permission question, choices
   about findings with what they start, and answers to recorded empty-run questions
   (`agent_post_decided.rs`). Still forwarded: a retry of a managed request
   that may no longer be carried (Python records the refusal).

### 1.2 The production posting door — done

`POST /api/conversations/<id>/turns` is native for the shapes §1.1 owns (routes
`conversation-turns[-compat]`, batch `62481698`, which also took `execution_mode`, `repository`,
`reach` and stated requirements on a spec; item 3 above is read with that).

### 1.3 Richer post bodies (mandatory)

Text, inline references by id (`topic`, `turn`, `conversation`, `acquired`), anchor parts
(`anchors.check_parts`: an anchored reply, or the opening Turn of a dive), staged attachments,
`addressed_to`, `topics` and `because` are native, and a reply or reference to deleted material is
refused in Python's words (`versions.inert_refusal`). Attaching is native on both halves
(2026-12-01): `POST /api/artifacts` stages the bytes (`front::stage`; routes
`artifact-stage[-compat]`, write family `artifacts` while Python is attached) and the post door
submits them in the post's own transaction (`artifacts::submit_staged`), a ref whose bytes never
arrived refused as production answers it. Object references (`objectref.refusal`) in any post, a reply to something that isn't a Turn, and what a run of a request whose asking Turn references an object is given (`objectref.for_request`, `context_lines`, `available`'s `referenced-object`) are native (lane m5obj). Still forwarding: a staged part carrying other fields
than the composer's (`type`, `ref`, `media_type`, `alt`, `text`), a claimed media type Rust can't
read as Python does, and a post carrying a worker grant (Python observes which run wrote it).

### 1.4 Fluid post commands — done (`M5-fluid-commands.md`)

`POST /fluid/api/posts/<id>/address`, `/edit`, `/delete`, `/topics`, `/unfile`, `/move`,
`/reactions`, `/comments`, `/deep-dives` and `/fluid/api/reactions/<id>/withdraw` are native, on the
one implementation the agent ops `anchor`/`react`/`deep_dive` use (`anchors.rs`, `versions.rs`).
Still forwarding (listed in that document): Magnet/managed comments and addressing (M4/M6's managed
door), an `address` continuation refusal, and Python's exception paths. `POST /fluid/api/requests`
(managed Magnet requests) is the M6/M4 managed door, not M5. The other `/fluid/api/` POSTs
(Conversations, arrangements, workspaces, response sets) are not post commands and are listed by
their own rows.

## 2. Conversation and Turn reads — MANDATORY CORE seams

Turn and thread views answer a Turn as it now reads, whatever has happened to it
(`M5-turn-views.md`). Every read below is native for the shape named in that document and the
window's; these are what still forwards:

| Route | Shapes that forward whole | Where the seam lives |
|---|---|---|
| `GET /api/conversations/<id>` whole form (`batch=`, no `window=`) | more than 512 Turns in one batch (or `batch=all` of a larger flow), a page past the 2 s read limit, a Conversation without a name or an `about`, a query this cannot read as Python does, and whatever one of its pieces below forwards | `mentis-ops::conversation_whole` (`M5-turn-views.md`, "The whole read") |
| window (`window=N`, `recent/before/around/after`) | `pending` Turns: a line `presented` can't read, a body without a list of parts or a non-object part, an anchor whose view isn't ported, an artifact whose Admission isn't readable (none on TEST's five largest, 2026-11-29) | `mentis-ops::conversation_window`; pending ids are served through `/api/turns` |
| secondary (`window=secondary`, and `/api/turns?ids=&fields=`) | a later version asked by its own id, a non-Turn id or a body without parts/addressees lists, a later addressing/failure observation ambiguity, an unreadable batch member (ask state, decision form, continuation, answering reply, returned artifact) | `mentis-ops::conversation_secondary` |
| `GET /api/turns/<id>`, `?ids=`, thread, `decisions?post=`, `linked` | `M5-turn-views.md`, "Still forwarded": a later version asked by its own id, values Python raises on, an anchor reaction another act superseded, and the 512 bounds (versions, reply depth, thread, links) | `mentis-ops::views`, `turn_parts` |
| `GET /api/conversations/<id>/awaiting`, `/failures` | ambiguous or unreadable failure evidence | `conversation_live::ConversationResponses` |
| `GET /api/conversations/<id>/owed` | an obligation state the shared projection cannot read | `conversation_live` owed projection |
| `GET /api/conversations/<id>/instructions` | an exotic structured declared-field value Rust cannot spell as Python renders it | `conversation_live::ConversationInstructions` |
| window topic focus | `around=` naming a Turn not of the Topic (Python's named refusal). (`topic=` beside `window=thread`/`ids` is native: it changes nothing about the Turns they name.) | `conversation_window` topic path |

### 2.1 UI reads with the largest forward counts on TEST (lane m5ui, 2026-11-30)

Measured from TEST's `front.log` per release (counts reset at each release). Since
`20261129-602e221` the only UI read that still forwarded on TEST's traffic was
`needs-you-items:forward:compat:case` (7–15 per release through `20261130-6daeb20`): whenever
anything asked the owner, because each grouped item carries every question's whole
`expectation_state`, `live_execution` included. `conversation-fields`, `activity`, `working`,
`latest`, `references`, `decisions?post=`, `turns` and `thread-view` showed no forwards on any
release since then (the last `activity`/`working` forwards, `availability:record` and
`compat:case`, were on `20261129-5dc47bf`).

| Route | Now native | Still forwards |
|---|---|---|
| `GET /fluid/api/needs-you/items` | every item with its `questions` (`expectation_state` with `latest_activity`, live executions from the held overlay); a record that names no owner answers Python's `_no_owner` (also on `home/needs-you` and `needs-you?post=`) | a stored value Python must present (unparseable JSON, a form or response set that isn't a reference, a body without parts, a post `presented` can't read, a non-text block name), a question whose state the shared projection can't read; a read with no live state held |
| `GET /fluid/api/needs-you?ids=` | as before | a record that names no owner (Python reads each request whoever carries it) |
| `GET /api/brain?identity=1` (2026-12-01; Quiet Chat reads it on every load, and without Python it was 503 `python-capability-host-api`) | `corpus_path`, `corpus_id`, and the manifest's `corpus_name`/`corpus_role` (any JSON value, `or None`); no manifest and a newer `corpus_version` answer Python's `corpus_name_why_not` words. Route `brain-identity` in all three route tables | `/api/brain` without `identity` (the orientation: Python only); a manifest that can't be read, isn't UTF-8 JSON or isn't an object (Python's words are an exception's text); a Brain path `os.path.abspath` might rewrite (not absolute, `/` on Windows, UNC, doubled or trailing separators, `.`/`..`, trailing dot or space) |

The remaining residuals are Python exception paths as answers, one anchor-reaction shape and the
size bounds. Mandatory and still open: the window topic focus combinations.

## 3. Composition: `recall` and `brief` — MANDATORY CORE seams

**`recall` (worker op) is native whole** (`mentis-ops::recall`, 2026-12-01): the Conversation and
whole-Brain forms, a Persona by id or name, mixed corpus-statistical ranks with any number of matches,
every trailer (including legacy challenge evidence and artifact bases with their quoted words), and
guidance. The same ranking composes the knowledge channel of a dispatched run (`compose`).

The ranking's statistics are migration `0007-recall-index` (additive, `min_reader` 2; apply it with
the release): an FTS5 trigram index of the words of every entry that states something, and a length
histogram by Kind, kept by triggers in every writer's transaction. Its erasure trigger removes an
erased entry's words and merges the index itself, so a release that predates the step leaves none
behind. A question costs the statements its words reach, not the record's history.

Still forwarding (`recall`), all declared shapes Python spells or refuses by raising:

- A Brain without `0007-recall-index` (the knowledge channel is said to be unread by `compose`).
- Arguments Python would coerce from another type (`work` or `persona` that isn't text, a `limit` in
  another script's digits).
- More than 64 entries whose bodies SQL can't judge (not strict JSON, or holding a NUL).
- Bodies, names and reasons that aren't the text the record's writers give them; a recalled Turn or
  Topic's line; an anchor drawn on by governing material (the composer's own limit).

**`brief` (worker op) is native whole** (2026-12-01; `mentis-server::brief_op` over
`mentis-ops::brief`): the compact and the detailed (`detail: true`) forms, any Persona or Workflow,
`work`, `follow_up`, and the request named by the call or carried by the grant (its Persona,
Workflow, Task Gravity, declared repository and the post it replies to). Outstanding work is read
from the kept current work (`mentis_ops::current_work`), so open runs, delegation trees at any
depth, questions and forms are listed as `work_overview` projects them, with `standing` and the
requests recorded since where the model can't be brought up in time. Composed from the record on
every call (the answer's `cache` says so). `tests/brief_parity.rs` compares every shape with
Python byte for byte, on a seeded Brain and on a real one (`MENTIS_PLAN_BRAIN`).

Still forwarding (`brief`), all shapes Python coerces, words from what only it observes, or
refuses by raising:

- Arguments Python would coerce from another type (`persona`, `workflow`, `work` or `expectation`
  that isn't text), and a Conversation id Python would `repr` differently.
- An outstanding item the kept work words as Python's: a run no end names where nothing observes
  runs, and a state the shared projection does not word -- today a request with no Turn that
  somebody answers (`expectation_states`: Python compares it with every reply in the record; the
  real record's turnless requests are decision questions). MANDATORY for the projection's owner:
  it forwards that Conversation's `brief` and `work_overview` alike.
- A composition the composer forwards (its own limits, above), or a record value that isn't the
  text its writers give it.

Native `brief` before this change ignored the request a grant carries: a dispatched run's brief
without `expectation` was composed as nobody's work (Task Gravity "ask"). Fixed here.

## 4. `find` — seams

Native: identity, coordinates, record names, title and prose retrieval over the FTS5 indexes with
progressive expansion (`docs/rust/M5-find.md`). Still forwarding:

- ~~One- and two-character substring questions.~~ **Done (2026-12-01, coordinator decision 2):**
  migration `0008-find-grams` (additive, `min_reader` 2; Rust `migration_0008.sql`, `new_brain.sql`,
  Python `mentis/spine/migrations.py`, ledger checksum in `open.rs`) keeps `entry_gram(gram, seq, title)`: the
  distinct one- and two-character substrings of the title and text of every participant, conversation,
  topic and contribution entry, lowered per character (SQLite folds ASCII; U+0130 and U+212A are
  replaced first, as 0007), `title` = 1 where the gram is in the title. Three triggers keep it in every
  writer's transaction: `entry_gram_insert`, `entry_gram_supersede` (the successor holds its
  predecessor's, as `entry_fts_trigram` does) and `entry_gram_erasure` (an erased entry's rows are
  deleted, `secure_delete` zeroes them; a writer that predates 0008 runs the trigger all the same).
  The migration backfills from `entry_fts_trigram` (live content) in the migrate transaction (one
  statement per column; kill = nothing changed; rerunnable) -- 99 s on a 386 MB Brain (8,239 indexed
  entries, 18.4 M characters, 3.29 M grams). **Size: +70.7 MB (+18% of the Brain: table 33 MB, the by-seq
  index the rest).** **Write cost:** ~11 ms for a 2 K-character entry, 118 ms for 20 K (linear in the entry,
  history-independent; tenfold guard `find_cost_is_independent_of_tenfold_unrelated_history`
  runs a two-character needle). `find` asks it for a needle of 1-2 characters: the gram is a primary-key lookup
  joined to `entry_fts_trigram` by rowid (`door_query_plans`: 341/341 statements indexed), then the same
  walk and the same confirmation by Python's `lower` as every candidate. A needle character SQLite does
  not fold is asked as every spelling that lowers to it (at most 8 spellings; more is Python's).
  **Still Python's:** a short number (a coordinate's words), a needle holding U+0307, a Brain without
  `0008`, and (every length) a needle inside `[deleted]`, which Python matches in a deleted Turn.
  **Restored versions: done (m5obj, query-side, no migration).** A post whose edit was withdrawn (a
  supersedes link that supersedes a supersedes link) reads as text no index row holds; `find` now adds
  the entries a withdrawn supersession restored as candidates (`RESTORED_CANDIDATES`: the supersedes
  links by their Relation, `def_name`-indexed, each withdrawal by its target's id), walked to their roots
  and confirmed against the current reading like every hit. Cost: the Brain's supersessions, never its
  unrelated Turns (tenfold guard unchanged). A migration 0009 was not needed: TEST's Brain (137
  supersessions) and the R1 master (71) hold no withdrawn supersession and no product path writes one.
  Parity: "kept after all" and friends are among object_reads' find questions (they fail without it).
  **Known recall gap, not new:** words Python's `_turn_line` renders that are not words of the Turn
  (`None` for a null `exact`, the `[entry:...]` frame). The parity questions avoid it.
  **Deliberate order change:** `find` lists Participants as they were added and each Conversation before
  its own Topics, as Python walks them (progressive expansion had put a title's exact-word hits first).
- ~~A matching Turn carrying a fillable block.~~ **Done (m5forms):** `find_in` reads the post's objects
  and the UI's fill rules (`_fill_blocks`/`_form_hits`) and answers the `block` hits, at both doors (the
  agent's `find` and `/api/references`). Asked without a Window (`record_hits`), such a Turn still forwards.
- **A Brain with a declared Source.** OPTIONAL CAPABILITY, declared: acquired-source content is the
  Sources capability (M6 host), which stays on the Python boundary and degrades as unavailable.
  This forward may remain.

## 5. Worker ops still forwarded in M5's scope — MANDATORY CORE

**Done (m5forms):** both are native on the Turn-writing job, family `MENTIS_RUST_WRITES=fills`
(`crates/mentis-server/src/fills.rs` over `mentis-ops` `fill.rs`/`timers.rs`); see M3-REMAINING for what
still forwards. Discovered, not in this row: the owner-side forms routes (`/fluid/api/response-sets?post=`
and `/<id>` state, `/accounting` with interpretations, and the R7 writes `ready`, `answers`, `own-words`,
`show`, `start-new`, `move`, interpretations `confirm|change|decline`, `GET /api/timers/*`,
`POST /api/timers/<post>/<name>/marks`) remain Python; `fill.rs`/`timers.rs` already compute what they read.
They were:

- **`answer`** — record one field's value of a fillable block (or refuse), including the
  on-an-owner-form path that records P2b's interpretation instead. Forms are core conversation
  features; `request_decision` is already native, so answers must be too.
- **`timer`** — read a timer block / time spent, and mark the owner's timer on the owner's explicit
  direction (`timers.timer_state`/`time_spent`/`mark`).

Not M5 (tracked by their own rows, listed so nothing is double-counted): `orient`,
`work_overview`, `delegate`, `await_work`, `arm_detached`, `deep_dive`, `resume_intake`,
`workspace_objects` are M4 (dispatch/live state); `sources`, `source_history`, `source_links`,
`read_source`, `search_sources`, `write_source` are M6. `record_verdict` is native
(`review_evidence`); `attach_follow_up` is native (`follow_ups`); `change_workflow` is native
(`workflow_writes`); `summon_participant`, `anchor`, `react` are native.

## 6. Governance routes — MANDATORY CORE (M5 row: "governance read and write")

Native (lane m5gov; `mentis-ops::governance`, `front/governance.rs`, `governance_writes.rs`), each
byte for byte against Python's route on a changed seed (`tests/governance_reads.rs`,
`tests/governance_writes.rs`), its statements in the plan guard, and the owner's door in front:

- Reads: `GET /api/governed` and `/fluid/api/governed`; `/api/governance/authoring` (and Fluid's),
  `/subjects`, `/history`, `/standing`, `/disputes`, `/applies`, `/conditions`, `/execution`,
  `/deliveries`, `/questions`, `/since`; `GET /api/ladder/items`, `/items/{id}`, `/adopted`,
  `/browse` (every view, `needs-you` by Home's rule), `/adoption`, `/resolve`,
  `/summaries/missing`; `GET /api/suitability`.
- Writes, behind `MENTIS_RUST_WRITES` family `governance` while Python is attached and owned
  outright by the no-Python table: `POST /api/suitability`,
  `/api/suitability/<id>/establish|decline|supersede`, `POST /api/governance/arrive`.

Which delivery records named an item has no index in the record. The front keeps one beside the
reader, built once and brought forward by `delivery.seq` (`governance::delivered`);
`behavioural_sources` are never rewritten, so what it holds stays true.

- Record summaries (2026-12-01; `summary_writes.rs`, Quiet Chat's "edit summary"):
  `POST /api/ladder/summaries/<id>` (kept or removed) and `POST /api/ladder/summaries` (a generated
  batch), routes `ladder-summary[-compat]`, `ladder-summaries[-compat]`, family `governance`:
  Python's checks and words, nothing written to the record, and
  `presentation/record-summaries.json` as Python writes it, replaced whole. One improvement: a file
  that can't be read is copied aside (`record-summaries.unreadable-<time>.json`) before it is
  replaced; Python overwrites it. `tests/summary_writes.rs`.

Still forwarding whole, all compatibility seams:

- Ladder: `/api/ladder/resolve` of an `adm-` reference, an item path that isn't a plain id or names
  what the reference index doesn't hold (`def-`), and values Python raises on or reads its own way
  (a time or number in another spelling, a body that isn't an object).
- A summaries path that needs percent-decoding, a body that isn't an object, kept rows of a shape
  Python reads its own way.
- `POST /api/ladder/vocabulary` (the owner's one-time vocabulary repair).

Not this section's: `/api/context` and `/api/context-cache` are the composer's public door (lane
m4select owns the composer). `/api/owed`, `/api/work*` and `/api/gravity` read the kept
CurrentWork/live model and belong to M4's row.

## 7. Evidence — done

`GET /api/evidence/models` is native with no forwarding shapes (family checkpoint "model evidence
report", head `38ebeec1`).

## Port order (mandatory families)

1. **Mostly done** — posting through `/fluid/api/posts` (§1.1 items 1-5: record-only, requests,
   replies, permissions, unaddressed requests and their hand-over, choices). Behind
   `MENTIS_RUST_WRITES` family `posting` while Python is attached. Left: §1.1's residual forwards
   (none of the posting door's own).
2. **Mostly done** — Turn, thread, linked, response and whole-Conversation reads of every ordinary
   shape (§2). Left: the window's topic+thread/ids.
3. **Done** — `brief` and `recall` (§3).
4. **Forms family — done (m5forms)**: `answer`, `timer`, fillable-block `find` hits (§4, §5).
5. **Done** — governance routes (§6), but for its listed seams.
6. **Richer post bodies and Fluid post commands** (§1.3, §1.4), then retiring the Python routes
   whose pieces no longer forward.

Completion rule: when this document's mandatory sections are all native (each with oracle parity,
EXPLAIN-indexed statements and tenfold guards) and the remaining forwards are exactly the declared
optional capabilities, M5's Python routes can be retired family by family and the lane claims
READY FOR INTEGRATION with this document's final state.

## `GET`/`POST /api/runs/<run>/consent` — native (2026-12-01) (retired 2026-12-10; history)

`crates/mentis-server/src/run_consent.rs`, wired in `front/dispatch.rs` (POST beside the run stop, GET in
`front/connection.rs`) while the front dispatches natively (a Python-free core changes a live run's mode).
Python's answer, byte for the parsed JSON: the run's consent (`consent.of_run`), what enforces it
(`permissions.enforcement`), how a change reaches the run (`change_effect`), the answered permission questions and the
run's execution mode report. A POST records `consent-set` acts exactly as `set_task` / `set_research` / `set_run_tools`
(separately, so a later refusal leaves an earlier act, as Python does) and calls `consent_changed()` inside each writer
job; `mars/stale.rs` stops and restarts a run whose compiled rules are now too wide. Refusals carry Python's words and
`kind: "_BadRequest"`. Workspace validation (`consent_value`, protected roots) is `mentis_ops::consent::owner_value`.
Differences by construction: the run's held workspace (Python's `agents_observe`) is the start act's `workspace`; "halting"
is read from the record (`execution-restart-asked` with no run end); the questions "waited on" are the run's permission
forms with no answer recorded when the change came, awaited up to 3 s. Test: `tests/run_consent.rs` (33 requests, answers
and the `consent-set` rows equal Python's).

## Owner decision (2026-12-01 18:55), done: a request is answered only by what addresses THAT request

`expectation_states` used to compare a request with no Turn with every reply its responder ever wrote (Python's
`_replies_to(None)` asked for every reply link in the record), so a turnless decision read as "answered" once its
responder had replied anywhere, and an unrelated reply made an outstanding request vanish from Needs You.

Decision: a request counts as answered only when a response or an explicit resolution addresses that request. Unrelated
replies never answer it. It uses the existing identity (the request's own id, its Turn's replies, `expectation-met`,
withdraw, supersede under existing authority); no Turn is required where none is otherwise needed, no new tracking
mechanism, no whole-history scan.

Done (lane m5obj, a DEFECT correction, so Python parity does NOT preserve the old behaviour): Python's `_replies_to(None)`
is empty (`mentis/conversation/__init__.py`), as is the `links(to=turn)` in `_resume_refusal` for a request with no Turn
(`mentis/web/__init__.py`); native `expectation_states`, the resumable-intake list and the resumption state read a turnless
request as having no replies. Test: `tests/test_unrelated_reply_answers_nothing.py`. What stays forwarded (writes, not
this question): resuming an intake request that has no Turn.
`mentis/spine/imported.py` (the import path's copy of the rule) now also reads a Turn-less expectation as having no replies
(lane m5needs). Tests: Python `tests/test_unrelated_reply_answers_nothing.py` (unrelated reply, explicit resolution, the
request's own Turn, withdrawal, the imported copy); native oracle `needs_you_items` (turnless request stays after an
unrelated owner reply; closed by `expectation-met` and by a withdrawal, byte for byte with Python). Supersession has no
mechanism of its own beyond an `expectation-met` act, which is the resolution tested; none was added.

## Final state (lane completion, 2026-12-01)

Every mandatory core shape in §§1-7 is native with oracle parity, EXPLAIN-indexed reads and tenfold guards, except the
forwards the coordinator DECIDED on 2026-12-01 16:20 (they stay forwards, declared, not oversights):

| Forward | Disposition |
| --- | --- |
| Object references (`objectref.refusal`) in a post; a reply to a non-Turn (§1.3) | Native in every post and a reply to anything (lane m5obj, `objectref.rs`; the render engine is read before the writer job). A post that asks for work is native too: its run is given the object (`objectref::prepare` before dispatch's admission job: `for_request`, `context_lines`), and the door's `read_artifact` reads the lineage's object addresses before its job, so `available` offers a held object's artifact (`referenced-object`) natively. Parity: `tests/object_reads.rs` `a_run_is_given_the_objects_its_request_references_as_python_gives_them`. |
| Window `topic=` combined with `window=thread|ids` (§2) | Native (lane m5obj): the Topic does not change the Turns a thread or ids read names. |
| `expectation_states` of a turnless request (`brief`, `work_overview`) | Decided and native (section above). |
| Staged parts with extra fields, unreadable claimed media types, posts carrying a worker grant (§1.3) | Declared forwards (Python observes the writing run / mature media sniffing). |
| Restored/retracted-version recall and `_turn_line`-rendered words in `find` (§4) | Restored versions native (m5obj, query-side, no migration). `_turn_line`-rendered words: known recall gap, not new. |

`find` now covers 1-2 character needles natively through migration 0008 (`entry_gram`), erasure-gated.
