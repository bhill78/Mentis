# Python compatibility retirement (lane pyretire, 2026-12-04)

Owner direction 2026-12-01 item 1 and 2026-12-04 07:05 item C. A **compatibility path** is retired once
(a) no-Python acceptance holds at the head, (b) the TEST forward counter for that path is zero, and (c) TEST has
successfully exercised the corresponding native operation (or npaccept exercises it). A path whose
counter is not zero, or cannot be measured, stays, with its evidence. **Obsolete** paths are removed only with a
test showing nothing reaches them. **Optional capabilities** (`pdf-text`, `source-web-survey`, `source-web-check`
and the rest of the capability host) stay in Python behind `MENTIS_CAPABILITY_HOST`; nothing here touches them.
Inventory: `M3-FORWARDS.md` (every `fwd(` / `python_says(` / `Door::Forward` site, classed), `M3-REMAINING.md`,
`M5-REMAINING.md`.

## What "retire" means in code

The no-Python table (`route-table.no-python.json`) already has no Python upstream, so every compatibility case
there is answered terminally (`front/connection.rs::terminal_compat` -> 422 `UnsupportedShape`, nothing written),
and that is the behaviour npaccept accepted. Retiring a path therefore means: **a Python-attached installation
stops sending it to Python too** and gives the same terminal answer. Two existing switches say so:

- per route: `"python_handler": false` on the route's rule (the switch the no-Python table already uses for 61
  routes);
- per agent-door reason: `front/forwards.rs::RETIRED_AT_WORKER`, the `/api/worker` reasons that no longer go to
  Python whatever the table says (the worker route as a whole cannot be retired: two of its reasons still forward).

Availability forwards (no writer, record unreadable, locks, panics) are not compatibility and are never retired
here: they are the core failing to read or write, not Python answering for it.

## Evidence: TEST forward counters

- **Source:** `C:\Work\Mentis-env\test\run\front.log`, read-only. Its latency lines file every forward as
  `<route>:forward:<class>:<reason>` (and POST doors as `<route>:compat:case`), every ten seconds.
- **Span counted:** from the first start of TEST release `20261202-de82e03-ee9d3742` (12-02, after m3close's
  `8da0f450` reached TEST) through the log's end at 2026-12-04 07:07: **27 releases**, ending with
  `20261203-39f63b6-797e26ae` (running since 2026-12-03 22:02). Counted by summing
  each latency line's `count` per label between the log's `route table <release>` start markers, and the front's
  own `a ... op forwards: <why>` lines over the same span (none for any writer op).
- **Caveat, stated as required:** TEST serves the **Python-attached `test/integration` line** (39f63b68), not this
  completion line (`3b0f3f52`). The lines diverge at `964e13a8` (397 completion-only commits, 124 TEST-only). A
  counter is therefore evidence about the same route/reason on the older code; the completion line's own coverage of
  the same paths is the no-Python acceptance (npaccept, 3b0f3f52: 22/22 native, 22/22 reference, 0 5xx, 0 unlisted
  4xx, danger-zone 25/25), where any compatibility case reached would have answered 422 and failed the kit.
- TEST's `MENTIS_RUST_WRITES` names **every** writer family, `MENTIS_DISPATCH=rust`, `MENTIS_WRITE_DOOR=rust`: the
  writer paths counted below were all live natively on TEST in the span.
- **Measured** means: TEST answered the route (or door) at least **100** times in the span. Fewer is "too little
  traffic to measure" and stays, as does a route TEST's table does not name (its traffic went to Python whole).

### Agent door `POST /api/worker` (67,782 calls in the span)

| Reason (label) | Forwards in span | Before span (11-29..12-01) | Class | Decision |
|---|---|---|---|---|
| `not owned` (a read's `python_says(`, 441 sites in `mentis-ops`) | **3,891** | 5,302 | C | **stays** |
| `op` (an op name no native family claims) | **90** | 2,279 | C | **stays** |
| `the write job forwarded` (every writer `fwd(`: ~1,150 C/R/U sites in `mentis-server`) | 0 | 2,391 | C/R/U | **retired** |
| `framing`, `body not whole`, `no grant`, `content type`, `json`, `args`, `repr`, `arguments pyjson can't hold`, `a write with no op_key` | 0 each | 0 | C (shape) | **retired** |
| `host` (a Host this front does not answer for) | 0 | 0 | C (refusal) | **stays**: Python's answer is the 421 `refused_host` the front's other doors already give; a 422 would change a security refusal's status (finding F4) |
| `transient scope` (Quick Ask, retired in `9ec81cff`; nothing mints the scope) | 0 | 0 | C (obsolete) | **retired** (door forward); scope removal see below |
| `a session's grant`, `a scope whose reach is Python's`, `no participant`, `no identity mirrored`, mirror/grant-shape reasons | 0 | 10,759 / 946 / 0 / 0 | G | **stays** with the grant bridge |
| `corpus` (a corpus Python resolves; the same label is the unparsable corpus) | 0 | 0 | functional | **stays**: Python may *answer* (another spelling of the same Brain), not only refuse |
| `a Magnet scope Python confines` | 0 | 0 | functional | **stays**: Python answers the op; retiring would refuse Magnet work |
| `an organising op the minted grant lacks` | 0 | 0 | functional | **stays**: Python *admits* it under widened authority (finding F1) |
| `the authority in force could not be read`, `the objects a reply references could not be read`, `the Source step panicked` | 0 | 0 | availability-like | **stays** (finding F2) |

### Session door `POST /api/worker/session[/end]` (1,135 answered, 155 forwarded)

`a Participant asked by name` 82, `no session grant held here` 71, `the write job forwarded` 1. Non-zero: **stays**
whole; its other reasons are session-grant (G) reasons and go with the bridge.

### The `X-Mentis-Native-Grant` bridge (G, 56 sites)

**Stays.** It rides on every `/api/worker` forward made under a native grant. TEST dispatches natively
(`dispatch: native production owner`, `MENTIS_DISPATCH=rust`), and 3,981 `/api/worker` forwards remain in the span,
so the bridge is in use or at least cannot be shown unused: the front's log does not say which forwards carried a
grant. **Made measurable** (this lane): a forward that hands a grant is now filed with `:granted` appended, so the
next span can count the bridge itself. It retires with the last `not owned` / `op` forward.

### Routes (default table: 196 routes Rust owns)

| Group | Routes | Decision |
|---|---|---|
| Measured, 0 compat forwards | `pulse` 555,589; `conversation-fields` 85,094; `capacity` 75,012; `conversation-turns-compat` 48,479; `activity` 44,579; `latest` 18,689; `turns` 15,418; `thread-view` 4,970; `needs-you-items` 4,414; `fluid-conversations` 4,229; `changes` 764; `anchors` 483; `api-participants` 416; `brain-identity` 406; `ladder-adopted` 400; `ladder-items` 396; `fluid-participants` 366; `magnet-collection-new` 244; `working` 169 | **retired** (`python_handler: false`) |
| `static` (9,908, 0 forwards) | page fallback, not a core compatibility case | stays (presentation; Python serves owner pages) |
| Non-zero compat forwards | `work` 126 (of 266), `references` 5 (of 15), `work-detail` 4 (of 9) | **stays** |
| Measured traffic below 100 | `magnet-perspective` 94, `home-needs-you` 92, `magnet-perspective-write` 86 (a live compatibility case: a reuse reconciliation whose object read-ahead can't be made forwards; `tests/magnet_perspective_front.rs::forwarded_prepare_reaches_python_with_its_whole_body`), `magnet-perspective-intent` 84, `magnet-perspectives` 67, `magnet-perspective-history` 67, `magnet-collection` 36, `decisions` 29, `posts` 10, `fluid-governed` 9, `ladder-browse` 7, `fluid-governance-authoring` 7, `document` 2, `api-conversations` 2, `suitability`, `model-evidence`, `ladder-item`, `governance-disputes`, `governance-authoring`, `native-capacity-policy` 1 each | stays (too little traffic) |
| Rust on TEST, no traffic in span (54) | `topics`, `names`, `record-only-post-compat`, `fluid-post-command-compat`, `fluid-reaction-withdraw-compat`, `artifact-stage-compat`, collections, objects, Magnet read/activate/create/selected, search, `needs-you`, response-set reads, `personas`, `conversation-participants-compat`, `turn-view`, `intake`, `owed`, all `source-*` folder routes, `governed`, governance reads, ladder writes, `suitability-*-compat`, `governance-arrive-compat`, `ladder-summar*-compat` | stays (cannot be measured) |
| Not in TEST's table (98: Python answered them whole on TEST) | every `entry-*-compat`, `fluid-conversation-*-compat`, `response-set-*-compat`, `interpretation-*-compat`, `participant-*-compat`, `conversation-{open,topics,instructions}-compat`, `api-anchors-create-compat`, `fluid-work-workflow-compat`, `timer-mark-compat`, `operation-void`, `personas-create-compat`, artifact serve, `execution`, `continuation`, deletion/tombstone/export, needs-you reads, timers, response sets, `server`, `fluid-work`, `fluid-runs`, the source reads, record reads, `kinds`, presentation, `brain-overview`, `context`, `space*` | stays (cannot be measured) |
| Python catch-alls `GET /api/*` 52,793, `GET /fluid/api/*` 1,442 | Python-owned legacy surface | stays |

### Retirement is conditional on the front answering natively (correction, 2026-12-04 09:00)

Batch B's reference run (Python attached, `MENTIS_DISPATCH=rust` only, no `MENTIS_RUST_WRITES`, no
`MENTIS_WRITE_DOOR`) answered 7 of 22 cases 422 at `POST /api/conversations/{id}/turns`: `python_handler: false` had
removed Python's answer even where this front does not answer the route itself. TEST's counters cover only a front
naming every family. So a retired Python handler is now absent only where this front answers that route natively as
configured; otherwise the case reaches an attached Python as before. With no Python upstream (the no-Python table)
nothing changes: every compatibility case is terminal there.

Per route (`front/forwards.rs::retired_route_answered_here`, called from `front/connection.rs` where
`python_handler` is computed). Every one of the 19 was checked against the gates its code path has:

| Route | Native only when | Why |
|---|---|---|
| `conversation-turns-compat` | `MENTIS_DISPATCH=rust` and `MENTIS_WRITE_DOOR=rust` and `posting` named | `front/post.rs::post`: a post asking an agent or answering a choice is owned only with the dispatcher and `posting`; every write needs the one writer |
| `capacity` | MARS configured | answered at the connection only then (`front/connection.rs`); otherwise its handler never answers |
| `working`, `activity` | `MENTIS_DISPATCH=rust` | `handlers/working.rs::unheld`: a drain Python's dispatcher reports is Python's to word |
| `pulse`, `conversation-fields`, `latest`, `turns`, `thread-view`, `needs-you-items`, `fluid-conversations`, `changes`, `anchors`, `api-participants`, `brain-identity`, `ladder-adopted`, `ladder-items`, `fluid-participants`, `magnet-collection-new` | always | record-only reads: their handlers see no family, dispatcher or MARS (`handlers::Context`), so a case they leave is a request shape |

No round-1 retired route goes through `conversations` (`POST /api/conversations[/<id>/topics]`), `entry_writes` (entry
governance writes) or `erasure` (Trash/permanent deletion), the families TEST's and DAY-TO-DAY's environments do not
name. A route not in this list keeps Python by default, even if a table marks it `python_handler: false`. Under
TEST's and DAY-TO-DAY's environment (`tools/env/environments.json`: dispatcher, write door, the 28 `CORE_WRITES`
families, MARS) all 19 hold, as before.

Agent door reasons (`forwards::retired_at_worker(why, every_family)`):
- met once the op is accepted, which `door::asked` does only for a read or a write whose family is named
  (`the write job forwarded`, `args`, `repr`, `arguments pyjson can't hold`, `a write with no op_key`,
  `transient scope`): retired wherever they occur;
- met before the op is read (`framing`, `body not whole`, `no grant`, `content type`, `json`): retired only where the
  front names every family the door writes (`door::names_every_family`: `leases`, `artifacts`, `write_source` and
  every `turns::MOVED` op's family, as `CORE_WRITES` does); elsewhere they reach Python, since the op could be one
  Python still answers.

Tests: `tests/agent_lane.rs::a_retired_route_whose_family_is_not_enabled_here_still_reaches_python` (failed at
3ad705cc with the reference run's 422, passes with the fix), `..::a_retired_reason_is_answered_here_with_python_attached_and_a_kept_one_still_forwards`
(a no-family front: `args` still 422, `content type`/`json` now Python's),
`forwards::tests::a_retired_route_is_answered_here_only_where_its_family_and_dispatcher_are`,
`door::every_family_tests::the_core_writes_name_every_family_the_agent_door_writes_and_one_less_does_not`.

## Round 2: batch B native-exercise evidence (migration finish)

**Source and span:** the same read-only `C:\Work\Mentis-env\test\run\front.log`, from TEST's first start of
`20261204-f17124c-f746b468` at 12:04 through the file's end at **2026-12-04 13:50 EST**, including the later
`20261204-551f5be-ca269560` starts. Counts are the sum of each process segment's maximum cumulative latency count.
TEST serves the Python-attached `test/integration` line. This second table applies the owner's additional rule:
zero forwards alone is insufficient; `native` must also be non-zero.

| Route(s) | TEST native / forward | Decision |
|---|---:|---|
| `posts` | 27 / 0 | retire |
| `fluid-conversation-open-compat` | 3 / 0 | retire, gated by write door + `conversation_writes` |
| `artifact-stage-compat` | 7 / 0 | retire, gated by write door + `artifacts` |
| `artifact-serve`, `execution` | 57 / 0; 27 / 0 | retire |
| `magnet-collection`, `magnet-perspectives`, `magnet-perspective`, `magnet-perspective-history`, `magnet-perspective-intent` | 4/0; 8/0; 12/0; 8/0; 12/0 | retire; these Fluid-named reads are Quiet's native surface |
| `references`, `api-conversations` | 9 / 0; 2 / 0 | retire |
| `needs-you-brain`, `needs-you-about` | 93 / 0; 8 / 0 | retire |
| `conversation-participants-compat` | 2 / 0 | retire, gated by write door + `participants` |
| `fluid-runs`, `work`, `record-who` | 1 / 0; 40 / 0; 1 / 0 | retire |
| `presentation`, `presentation-picture` | 30 / 0; 21 / 0 | retire; exact native presentation routes were exercised |
| `magnet-perspective-write` | 12 / 0 | **stays**: zero alone does not erase its functional reuse/read-ahead compatibility case, proved by `magnet_perspective_front::forwarded_prepare_reaches_python_with_its_whole_body` |
| `record-only-post-compat`, `conversation-open-compat` | 16 / 4; 0 / 15 | **stay**: non-zero forwards |
| `server`, `source-list` | 0 / 33; 0 / 4 | **stay**: non-zero forwards and no native exercise |
| `api`, `fluid-api`, `static` catch-alls | 11/0; 17/0; 496/0 | **stay**: genuine classic/API and page compatibility; these are catch-alls, not one demonstrated native operation |

The native-grant bridge also **stays**: its new direct telemetry recorded
`forwarded:/api/worker:forward:compat:not owned:granted = 20` in this span.

### R2 correction (coordinator 12-05 00:25, release blocker): 17 of the round-2 routes keep Python

Zero forwards in one span did not show that a route's native handler **cannot** decline. Production
(e425b033, Python attached; its front.log read only) still forwards `work:forward:compat:case` (19+1),
`references:forward:compat:case` (4; `references:forwarded` 78) and `api-conversations:forwarded` (2). On the
preview Brain (5db83ce8) every Brain-wide `/api/work` ended `422 UnsupportedShape "case"` because the route's
Python handler was retired. Under R2 those would be terminal "not supported" answers in the owner's Work view.
Rule applied: a route stays retired only where its handler declines nothing but another path, or where
Python has no handler. Every other route keeps its Python fallback while Python is attached (both route
tables; `forwards::retired_route_answered_here` no longer lists them).

| Route | Why it can still decline on a real record → **keeps Python** |
|---|---|
| `work` | `work_api` `fwd(...)`: an obligation or item Python words, a trunk with no item kept, held files, result groups (27 sites); another viewer; a model still warming |
| `references` | `object_reads.rs`: a source read `source_reads` leaves (`Acquired::NotOwned`), a missing object; production forwards |
| `api-conversations` | `lists.rs`: an operation error other than a failed read is Python's; production forwards |
| `posts` | `window.rs` via `mentis_ops::window`: a post the window can't be sure of is `OpError::NotOwned` (one post's ends the whole read) |
| `artifact-serve` | `artifact_serve.rs::failed`: a non-record operation error; a held artifact with no digest or file name |
| `execution` | `compose.rs`: candidates it can't read (`Err(_)`) |
| `magnet-collection` | `magnet_collection.rs`: a Magnet whose configuration only Python reads (`Config::Python`) |
| `magnet-perspectives`, `magnet-perspective`, `-history`, `-intent` | `magnet_perspective.rs`: a perspective row without its topic, an id it can't read |
| `needs-you-about` | `views.rs`: a missing item (`NotFound`), an artifact read Python must answer (`Stop::Forward`) |
| `fluid-runs` | `working.rs`: a drain Python's dispatcher reports, a count it can't be sure of (`PythonInt::Unsure`) |
| `record-who` | `r41.rs::failed`: an unknown participant or other operation error |
| `fluid-conversation-open-compat`, `conversation-participants-compat`, `artifact-stage-compat` | the write door's `Ended::NotOwned`: body cases the native write leaves to Python |

**Still retired**: `presentation`, `presentation-picture` (decline only a different path; every other case
is answered: 200 or the exact 404), `needs-you-brain` (declines only a different path; a Brain key it can't
read is availability, which still reaches an attached Python), and `needs-you-progress` / `fluid-needs-progress`, which Python never
had a handler for (`front/needs_progress.rs` declines only a non-`Content-Length` framing or `Expect`).
The 19 first-round routes are unchanged (in production since R1).

**No-Python wording.** Without Python any declined case is the terminal unsupported-shape answer, as
before; the one transient decline found, a Work model still warming past the lane's patience, is now
availability (`Reply::Unavailable`): Python answers it where attached (as before), and without Python it is
the retryable "nothing was done" 503, never "not supported".

Tests: `tests/agent_lane.rs::a_case_a_kept_route_declines_reaches_python_and_is_never_called_unsupported`
and `::the_work_read_s_declines_on_a_real_record_reach_python` (both failed first, with the preview's exact
422); `forwards::tests::a_retired_route_is_answered_here_only_where_its_family_and_dispatcher_are` and
`route_table::tests::the_shipped_default_retires_python_only_for_the_measured_routes` (same names, lists
moved into the kept set).

## Required-operation and conformance closure

- The owner's verdict-with-causes operation is native on this base: `review_writes::record_verdict` validates the
  cause shape with `evidence::validated_causes` and records it on `review-verdict`; the causes parity cases are in
  `tests/turns.rs`. It arrived in `b702fb3b` and is therefore not reimplemented here.
- F1 is closed: the worker door now reads current authority for an organising operation absent from the minted
  grant, admits it when the widened authority does, and refuses it natively otherwise. F2 is closed by classing
  the three record-read/panic reasons as availability. F4 is closed with the front's exact 421 Host refusal and a
  Python-attached regression proving Python is not called. F3 remains closed by the synchronized release table.
- `dispatch[].work` is now accepted on the public native owner post and becomes that addressee's MARS work words;
  Magnet-managed validation remains separate. A native integration assertion sends different shared and dispatch
  words. `deadline_s`'s stale Python-oracle test is rebound to the native rig. Native execution-mode resolution
  failures now record stage `execution-mode` and the Python-compatible `PermissionError:` prefix.
- The no-Python conformance rig now opens owner Conversations through native `POST /api/conversations`; its former
  worker-session workaround and the recorded owner-Conversation migration defect are gone.
- Nativecoord Q follows the owner's explicit decision: a named runtime is an explicit override of discretionary
  reserve, but not of exhaustion, provider limits, capabilities or authentication. Lane longrun owns the live
  acceptance for that selection-policy change; this lane does not duplicate it.

## Obsolete paths

| Path | Evidence nothing reaches it | Decision |
|---|---|---|
| Quick Ask `transient-read` scope (`door.rs` "transient scope", `artifacts.rs` transient banner, `worker.TRANSIENT_SCOPE`) | Quick Ask (`Foundation.answer_once`) removed in `9ec81cff`; no native grant writer mints it (`front/native_grants.rs`, `session_grant.rs`); Python's scopes come from `authority._shape` and no caller sets `transient-read`. Door counter 0. | Door forward **retired** (above). The scope itself stays defined: it is in `mentis-rules`' permitted matrix, Python's `worker.py` and parity tests on both sides; removing it is Python cleanup outside this lane's scope. |

## Findings (closed in the migration-finish pass)

- **F1 `an organising op the minted grant lacks` was a core dependency, not compatibility.** The door formerly forwarded an
  organising op the minted grant lacks so Python's `_authority_now` can admit it under authority the owner widened
  since the grant was minted. In the no-Python table this is a 422: work the owner authorised is refused. The door
  already reads the authority in force natively for `turns::admits_in_job` ops (`authority_now`); the same read
  should admit these. It now does so natively.
- **F2 three read failures are classed compatibility.** `the authority in force could not be read`, `the objects a
  reply references could not be read`, `the Source step panicked` are the core failing to read, i.e. availability;
  in the no-Python table they answer 422 `UnsupportedShape` instead of the retryable 503 availability gives. Not
  retired; `forwards::AVAILABILITY` now names them.
- **F3 the release route table lags the binary's default on this line.** `tools/release_modernize/route-table.json`
  (104 routes) is not the default (196) plus the owner pages, so
  `tests/test_owner_auth.py::test_the_release_route_table_is_the_binary_default_plus_the_login_page` fails at
  3b0f3f52. Corrected here; round-2 retirements update both tables together.
- **F4 the agent door's `host` reason should be answered natively.** `door::asked` forwards a disallowed Host for
  Python's 421; the front's own doors already answer exactly that (`answers::refused_host`). In the no-Python table it
  was a 422. The door now answers it with the exact native `refused_host` response.
