# M3 forwards: classification (closed by m3close at `8da0f450`, 2026-12-02)

> **Note (2026-12-11).** Run consent, Permission Mode, compiled permission rules and Mentis's
> answering of runtime permission requests, where this record describes them, were retired on
> 2026-12-10 and removed from the code on 2026-12-11. Those parts are history, not current
> architecture or implementation guidance. Current: [`docs/execution.md`](../execution.md).

Every place a request Rust owns can go to Python (`fwd(` in `mentis-server`, `python_says(` in `mentis-ops`, `Door::Forward` in `front/`), in exactly one class under the owner's 2026-12-01 17:55 rule.
Generated from the code at `8da0f450` by `builders\fwdclass.py` and hand-audited by lane **m3close** across all 32 original mandatory-core sites (from `278306b7`), all forwards added since `278306b7`, all `Door::Forward` sites, and all route-level mandatory items.

## Classes and what each means for retirement

| Class | Rule | Sites |
|---|---|---|
| **Mandatory core dependency (`M`)** | Make native (migration work). **Closed: 0 sites remain.** Every site in the original 32-site list and every newly discovered/added mandatory site is either ported natively (with Python-oracle parity) or reclassified below with writer/caller proof. | 0 |
| **Internal Rust two-pass signal (`I`)** | Not a Python forward: `delegate.rs:1626,1651` (`crate::turns::NEEDS_OFFERS`) uses `fwd()` solely to roll back the first writer job so `front/door.rs:1037-1043` fetches `shared.mars.offers().await` and retries natively. | 2 |
| **Optional capability** | Stays Python behind the capability host (`capability_host.rs`, `MENTIS_CAPABILITY_HOST`) with a tested "unavailable" answer, never a 5xx or silent forward. **No `fwd(` site is in this class**: source ops, `pdf-text`, `source-web-survey`/`source-web-check` already answer "unavailable" without the host (M3-REMAINING rows `read_source`, `search_sources`, `write_source`). | 0 |
| **Compatibility path (`C` / `G` / `R` / `O`)** | Keep until cutover is verified (no-Python acceptance at the final head AND TEST forward counters zero for that path), then retire, with the `X-Mentis-Native-Grant` bridge (`front/forward.rs:21`). Sub-kinds: input shape (`C`, including audited unreachable/defensive guards), grant bridge (`G`), refusal words (`R`), obsolete candidate (`O`). | 1207 |
| **Pass-through (`U`)** | Propagates the reason string from an originating guard (inherits that guard's class). | 19 |
| **Obsolete (proved)** | Remove only with a test showing nothing reaches it. Unreachable product paths below stay compatibility guards until post-cutover retirement so parity/regression tests continue to pass. | 0 removed |

Door-level reasons (`Door::Forward`) are classed at run time by `front/forwards.rs`: *compat* or *availability*
(no writer, record unreadable, claim/serve/owner lock, watch ended). Availability is not a Python dependency of the core
(the Rust side could not read or write); it needs no native work. Latency is never a forward reason.

## Operation and route level

`M3-REMAINING.md` "Complete operation inventory": every worker op name now has a Rust owner (none is wholly Python).
Every route-level mandatory item named in the `278306b7` inventory is now native:
- `POST /fluid/api/magnets/<id>/activate`: **native** (`front/activate.rs`, commits `08cc0019` F4 and `fc1e39ab` F7/F8; Fluid arrangement zone-name lift deferred with Fluid per 2026-12-02 09:30 owner scope).
- `POST /api/detached/{op}/report`: **native** (`front/detached_door.rs` + `crate::detached::report`).
- `GET /api/sources*` / `POST /api/sources/*`: native existing-folder routes (`source-plan`, `source-sweep`, `source-revise-sweep`, `source-run`, `source-run-cancel`, `source-bind`, `source-unbind`) are in `route-table.default.json` and `route-table.no-python.json`; Python-only extraction stays behind `MENTIS_CAPABILITY_HOST` and degrades cleanly to "unavailable" when absent.

## Audit of all 32 original mandatory-core sites (from `278306b7` to `8da0f450`)

| # | Original site (`278306b7`) | Reason | Status at `8da0f450` | Evidence / Commit |
|---|---|---|---|---|
| 1 | `ops/conversation_live.rs:511` | a Conversation with more than 512 linked Turns | **Gone (native)** | `264be0dc` (batch reads, fixed statement count) |
| 2 | `ops/conversation_live.rs:560` | a Conversation with more than 64 linked Turns | **Gone (native)** | `264be0dc` |
| 3 | `ops/conversation_whole.rs:99` | a batch of more than 512 Turns | **Gone (native)** | `264be0dc` |
| 4 | `ops/conversation_whole.rs:364` | a batch of more than 512 Turns | **Gone (native)** | `264be0dc` |
| 5 | `ops/delegated.rs:279` | awaited work whose wait ends when it stops (`_stop_walk`) | **Gone (native)** | `70e71f36` (m3close: iterative unbounded `StopWalk` over indexed reads; `asked_with` 9-step parity) |
| 6 | `ops/turn_parts.rs:102` | a line with more than 512 versions | **Gone (native)** | `ccd9c391` (unbounded version-line walk) |
| 7 | `ops/views.rs:1587` | a thread with more than 512 Turns | **Gone (native)** | `264be0dc` |
| 8 | `agent_post_decided.rs:554` | a retry of a managed request that may not be carried | **Gone (native)** | `05b488dc` |
| 9 | `agent_post_decided.rs:641` | a retry of a request with no Turn | **Gone (native)** | `05b488dc` |
| 10 | `artifacts.rs:1495` (moved to `objectref.rs:695`, plus `objectref.rs:348`) | an object reference on an asking Turn | **Ported + Reclassified (`C`, internal guard)** | `faf1738d` (`objectref::prepare`/`read_reach`) + `4e7322ca` (m3close: wired `read_reach` into `front/door.rs::turn_answer` for `respond`/`delegate` and `workspace_answer`; `front/post.rs` & `front/door.rs` pre-read `exact`). Was refuted by m3offers' verification (F2, 12-02): `POST /fluid/api/magnets/<mid>/perspectives/<topic>/reconcile` reached it through `perspective_grounded::reconcile` -> `artifacts::available_json` with nothing read ahead and forwarded (counted as compat). Fixed in m5obj `ed51019e` + `f60316b3`: a Perspective job whose reconcile (direct, a prepare's reuse of a prior answer, or a finalize's attach check) meets an object reference it was not given ends with `NEEDS_OBJECTS` naming the request (nothing written); the route reads that request's references with `objectref::read_reach` outside any job and runs the job again with them as `rec.objects` (at most two reads, then it forwards as before); oracle case `magnet_perspective_front::reconcile_follows_an_object_reference_on_the_asking_turn_as_python_does` (Python's reconcile, run without writing, answers Rust's own receipt; the object's held artifact is offered on both; a finalize on the same request answers natively and Python reads its answer). Every remaining caller of `artifacts::available` now sets `rec.objects` first (dispatch/admission, door `read_artifact`/`workspace_objects`, turns, `objectref::told`, the reconcile), so it is unreachable from a product route again: an internal guard (a reading missing for a request the job reaches only if the record changed between read and job). |
| 11 | `artifacts.rs:1704` (now `artifacts.rs:1800`) | governing material that draws on held artifacts | **Reclassified (`G`, grant bridge)** | `drawn_on_by_governed` is native at `artifacts.rs:1787-1791`. Line 1800 runs only when `grant.delivered.is_none()` (legacy Python mirror push). Every current grant writer sets `delivered: Some(...)`: `mentis/mirror.py:82-88`, `front/native_grants.rs:86,161`. Covered by `tests/artifacts.rs:463-464`. |
| 12 | `artifacts.rs:2501` (now `artifacts.rs:2621`) | deleted material, which a Quick Ask's banner notes | **Reclassified (`C`, retired Quick Ask scope)** | Only reached under `scope == "transient-read"` (`TRANSIENT_SCOPE`). Quick Ask (`Foundation.answer_once`) was removed in `9ec81cff`; no writer mints `transient-read` (`mentis/web/dispatch.py:3359,3474,3630`, `front/native_grants.rs`), and `take_deleted_served` has 0 callers. Covered by `tests/artifacts.rs:467`. |
| 13 | `artifacts.rs:2518` (now `artifacts.rs:2638`) | deleted material, which a Quick Ask's banner notes | **Reclassified (`C`, retired Quick Ask scope)** | Same proof as #12 (`9ec81cff`, no product mint of `transient-read`). |
| 14 | `contribute.rs:265` | an artifact byte-range basis citation | **Gone (native)** | `0824a362` |
| 15 | `delegate.rs:1622` (now `delegate.rs:1626`) | `crate::turns::NEEDS_OFFERS` | **Reclassified (`I`, internal Rust signal)** | Never forwards to Python. `turns::job` has a single caller (`front/door.rs:1033`), which catches `NEEDS_OFFERS` at `:1037-1043`, fetches `shared.mars.offers().await`, and retries natively with `world.offers = Some(&offers)`. |
| 16 | `delegate.rs:1647` (now `delegate.rs:1651`) | `crate::turns::NEEDS_OFFERS` | **Reclassified (`I`, internal Rust signal)** | Same proof as #15 (`front/door.rs:1037-1043`). |
| 17 | `fluid_commands.rs:1156` | comment on a Magnet Conversation | **Gone (native)** | `7615aff4` |
| 18 | `fluid_commands.rs:1199` | comment in a Magnet Conversation | **Gone (native)** | `7615aff4` |
| 19 | `fluid_commands.rs:1341` | managed Turn addressing | **Gone (native)** | `efeafe6a` |
| 20 | `fluid_commands.rs:1356` | managed Conversation addressing | **Gone (native)** | `efeafe6a` |
| 21 | `ladder_writes.rs:52` | an artifact byte-range basis citation | **Gone (native)** | `27de00f6` |
| 22 | `ladder_writes.rs:362` | a material body beyond the common text form | **Gone (native)** | `2e1f4946` |
| 23 | `message_context.rs:326` (now `message_context.rs:344`) | a managed context naming no authored version | **Reclassified (`C`, unreachable guard)** | `message_context::words` is only called with a `context` returned by `accepted_or_raised` (`fluid_commands.rs:1482`, `message_context.rs:415`), whose `check()` (`message_context.rs:522-564`) refuses unless `authored_version` is a string matching an existing version in `versions`; `bind()` (`mentis/fluid/message_context.py:478`) always writes `"authored_version": turn`. |
| 24 | `message_context.rs:355` (now `message_context.rs:368`) | the words of a managed request that may not be carried | **Reclassified (`C`, not an HTTP forward)** | `message_context::request_words` is only called by `resumption/words.rs:990`, whose sole production caller `mars/admission.rs:251` handles `Err(Stop::Forward)` natively by telling the resumption as its record (and `resume_raised`/`resume_refused` already checked acceptability at claim time). Never forwards an HTTP request to Python. |
| 25 | `outcomes.rs:567` | `REVIEW_STEP` | **Gone (native)** | `8e0a733f` |
| 26 | `resumption/words.rs:433` | a lineage longer than this walks | **Gone (native)** | `9d9e4211` |
| 27 | `resumption.rs:796` | a continuation line longer than this walks | **Gone (native)** | `9d9e4211` |
| 28 | `resumption.rs:981` | a wait graph larger than this walks | **Gone (native)** | `9d9e4211` |
| 29 | `turns.rs:2083` (was `:2132`) | a part other than text, an anchor, a held artifact or a Turn | **Gone (native)** | `a81dc5cb` (m3close: `respond` & `say_written` accept all valid typed content parts — `topic`, `conversation`, `acquired`, non-`adm-` `file`/`image`, `text` with `ref`, etc. — checking `adm-` reachability on any part kind; `turns` `mp7`–`mp10` parity) |
| 30 | `versions.rs:230` | a line with more than 512 versions | **Gone (native)** | `9d9e4211` |
| 31 | `waits.rs:66` | a wait graph larger than this walks | **Gone (native)** | `9d9e4211` |
| 32 | `work_stage.rs:59` | a question of git this reader leaves to git | **Gone (native)** | `de6d48fd` |

## Additional sites audited since `278306b7`

| Site | Reason | Status at `8da0f450` | Evidence / Commit |
|---|---|---|---|
| `agent_post.rs:627` | an anchored comment in a Magnet's Conversation | **Gone (native)** | `0ea3b030` (m3close: `managed_door_refusal` checks `anchors::check_parts`, matching `message_context.post_refusal`; `agent_post` `q13`–`q16` parity) |
| `artifacts.rs:1752` | a request that waits on other work (`awaited_returns`) | **Gone (native)** | `4e7322ca` (m3close: native `awaited_returns` via `resumption::awaited_line_returns` + `in_conversation`; `resumption` offer parity) |
| `ops/turn_parts.rs:681` | a reply chain deeper than 512 Turns | **Gone (native)** | `70e71f36` (m3close: unbounded `thread_root_of` with `HashSet` cycle detection) |
| `message_context.rs:264` | a managed context Python raises on past `accepted` | **Gone (native)** | `8da0f450` (m3close: `fluid_commands::address` and `resume_intake::one` use `accepted_or_raised`, answering 400 `{error, kind}` per `commands.py:2824`; `accepted` wrapper removed) |
| `resume_intake.rs:349` | resuming a request with no Turn | **Reclassified (`C`, unreachable by product)** | Every writer of `assignment-unresolved` (`mentis/conversation/posting.py:1149`, `agent_post.rs:2116`) records it inside `ask_mentis` with a freshly created Turn id (`turn` always non-empty). On a synthetic turnless `assignment-unresolved` row, Python itself raises `IndexError` at `mentis/web/__init__.py:1542` (`cv._c.read([None])[0]`). |
| `session_grant.rs:565` (at `8da0f450`) | a default Participant Python creates | **Corrected: Gone (native)** | Final no-Python acceptance found this was a mandatory fresh-Brain dependency, not grant compatibility. The session writer now creates and establishes Python's exact `@<Runtime>-CLI-<HOST>` Participant on first use, in the same transaction as the session start; fresh-Brain rows and answer are byte-for-byte parity tested. Former aliases and malformed Brains remain explicit `G` compatibility guards. |

## What still needs Python after `m3close`

1. **Mandatory core dependencies: none (0).** Every worker operation, native dispatch/resumption/delegation/wait walk, Conversation/Turn write, Magnet activation/confinement/comment/addressing path, artifact reach/return path, and native folder Sources route runs without Python.
2. **Optional Python-ecosystem capabilities** (behind `MENTIS_CAPABILITY_HOST`; degrade cleanly to `"unavailable"` when absent):
   - Document/web extraction (`pdf-text`, `source-web-survey`, `source-web-check`) and non-native `/api/sources*` extraction endpoints.
3. **Compatibility paths** (to retire after no-Python acceptance + zero TEST forward counters):
   - Input-shape, refusal-word, and obsolete-candidate `fwd(`/`python_says(` guards (`1151` sites) for malformed/untyped arguments or legacy record shapes.
   - Grant-bridge compatibility (`55` sites: `session_grant.rs`, `session_work.rs`, `front/session_door.rs`, `artifacts.rs:1800` for legacy mirror pushes lacking `delivered`, and `X-Mentis-Native-Grant` handover).
   - Retired Mark IV Quick Ask `transient-read` compatibility (`front/door.rs:299`, `artifacts.rs:2621,2638`).
   - Unplaced/legacy routes not in `route-table.no-python.json` (Fluid-only presentation/arrangement endpoints deferred with Fluid, `GET /fluid/api/needs-you/about`, `OPTIONS`/`HEAD`/`PUT`/`DELETE`/`PATCH` 501s, `GET /api/server` until Python leaves).
4. **Availability `Door::Forward`s** (not Python dependencies: no writer, record unreadable, claim/serve/owner lock, watch ended).

---

fwd( sites in mentis-server: 787; python_says( sites in mentis-ops (the read side): 441; Door::Forward sites: 53

| Class | fwd( sites |
|---|---|
| mandatory core dependency (make native) | 0 |
| internal Rust two-pass signal (`NEEDS_OFFERS`, not a Python forward) | 2 |
| compatibility: input shape (incl. audited unreachable/defensive guards) | 1131 |
| compatibility: grant bridge (retire with X-Mentis-Native-Grant) | 56 |
| compatibility: refusal words | 11 |
| compatibility, obsolete candidate | 9 |
| pass-through (class of the originating guard) | 19 |

## By file

| File | Total | M | I | C | G | R | O | U |
|---|---|---|---|---|---|---|---|---|
| ladder_writes.rs | 72 | 0 | 0 | 71 | 0 | 1 | 0 | 0 |
| artifacts.rs | 71 | 0 | 0 | 67 | 4 | 0 | 0 | 0 |
| turns.rs | 64 | 0 | 0 | 57 | 4 | 3 | 0 | 0 |
| delegate.rs | 50 | 0 | 2 | 44 | 3 | 1 | 0 | 0 |
| ops/window/objects.rs | 48 | 0 | 0 | 47 | 0 | 0 | 0 | 1 |
| learning.rs | 46 | 0 | 0 | 45 | 0 | 0 | 1 | 0 |
| resumption.rs | 46 | 0 | 0 | 45 | 0 | 0 | 1 | 0 |
| ops/find.rs | 43 | 0 | 0 | 43 | 0 | 0 | 0 | 0 |
| ops/views.rs | 32 | 0 | 0 | 29 | 0 | 0 | 0 | 3 |
| decisions.rs | 29 | 0 | 0 | 29 | 0 | 0 | 0 | 0 |
| inputs.rs | 28 | 0 | 0 | 28 | 0 | 0 | 0 | 0 |
| resumption/status.rs | 26 | 0 | 0 | 26 | 0 | 0 | 0 | 0 |
| work_api.rs | 26 | 0 | 0 | 26 | 0 | 0 | 0 | 0 |
| fills.rs | 25 | 0 | 0 | 24 | 0 | 0 | 0 | 1 |
| outcomes.rs | 25 | 0 | 0 | 22 | 2 | 0 | 0 | 1 |
| ops/governance/ladder.rs | 24 | 0 | 0 | 24 | 0 | 0 | 0 | 0 |
| ops/render_report.rs | 21 | 0 | 0 | 18 | 0 | 0 | 0 | 3 |
| session_grant.rs | 22 | 0 | 0 | 0 | 21 | 0 | 0 | 1 |
| session_work.rs | 20 | 0 | 0 | 0 | 20 | 0 | 0 | 0 |
| fluid_commands.rs | 16 | 0 | 0 | 15 | 0 | 0 | 0 | 1 |
| ops/object_reads.rs | 16 | 0 | 0 | 16 | 0 | 0 | 0 | 0 |
| agent_post.rs | 15 | 0 | 0 | 15 | 0 | 0 | 0 | 0 |
| ops/conversation_live.rs | 15 | 0 | 0 | 15 | 0 | 0 | 0 | 0 |
| ops/turn_parts.rs | 15 | 0 | 0 | 14 | 0 | 0 | 1 | 0 |
| work_items/workflow.rs | 15 | 0 | 0 | 15 | 0 | 0 | 0 | 0 |
| anchors.rs | 14 | 0 | 0 | 11 | 0 | 0 | 3 | 0 |
| ops/governance/history.rs | 14 | 0 | 0 | 14 | 0 | 0 | 0 | 0 |
| ops/consent.rs | 13 | 0 | 0 | 13 | 0 | 0 | 0 | 0 |
| ops/delegated.rs | 13 | 0 | 0 | 13 | 0 | 0 | 0 | 0 |
| resumption/words.rs | 13 | 0 | 0 | 13 | 0 | 0 | 0 | 0 |
| agent_post_decided.rs | 12 | 0 | 0 | 11 | 0 | 0 | 1 | 0 |
| ops/governance/facts.rs | 12 | 0 | 0 | 12 | 0 | 0 | 0 | 0 |
| ops/governed.rs | 12 | 0 | 0 | 12 | 0 | 0 | 0 | 0 |
| ops/window/classify.rs | 12 | 0 | 0 | 12 | 0 | 0 | 0 | 0 |
| versions.rs | 12 | 0 | 0 | 11 | 0 | 0 | 1 | 0 |
| ops/governance/records.rs | 10 | 0 | 0 | 10 | 0 | 0 | 0 | 0 |
| ops/hostpath.rs | 10 | 0 | 0 | 10 | 0 | 0 | 0 | 0 |
| ops/window/collections.rs | 10 | 0 | 0 | 10 | 0 | 0 | 0 | 0 |
| work_items/project.rs | 10 | 0 | 0 | 10 | 0 | 0 | 0 | 0 |
| work_stage.rs | 10 | 0 | 0 | 10 | 0 | 0 | 0 | 0 |
| add_participant.rs | 9 | 0 | 0 | 9 | 0 | 0 | 0 | 0 |
| message_context.rs | 9 | 0 | 0 | 8 | 0 | 0 | 0 | 1 |
| ops/conversation_secondary.rs | 9 | 0 | 0 | 9 | 0 | 0 | 0 | 0 |
| ops/post_search.rs | 9 | 0 | 0 | 9 | 0 | 0 | 0 | 0 |
| objectref.rs | 8 | 0 | 0 | 8 | 0 | 0 | 0 | 0 |
| thread_placement.rs | 8 | 0 | 0 | 8 | 0 | 0 | 0 | 0 |
| ops/conversation_whole.rs | 7 | 0 | 0 | 7 | 0 | 0 | 0 | 0 |
| ops/magnet.rs | 7 | 0 | 0 | 7 | 0 | 0 | 0 | 0 |
| ops/topics.rs | 7 | 0 | 0 | 7 | 0 | 0 | 0 | 0 |
| ops/vocabulary.rs | 7 | 0 | 0 | 7 | 0 | 0 | 0 | 0 |
| resume_intake.rs | 7 | 0 | 0 | 5 | 0 | 1 | 1 | 0 |
| summon_participant.rs | 7 | 0 | 0 | 5 | 1 | 1 | 0 | 0 |
| work_items/drawer.rs | 7 | 0 | 0 | 7 | 0 | 0 | 0 | 0 |
| inspect.rs | 6 | 0 | 0 | 6 | 0 | 0 | 0 | 0 |
| ops/asked.rs | 6 | 0 | 0 | 6 | 0 | 0 | 0 | 0 |
| ops/stored.rs | 6 | 0 | 0 | 6 | 0 | 0 | 0 | 0 |
| ops/working.rs | 6 | 0 | 0 | 6 | 0 | 0 | 0 | 0 |
| work_items/results.rs | 6 | 0 | 0 | 6 | 0 | 0 | 0 | 0 |
| workspace_objects.rs | 6 | 0 | 0 | 5 | 0 | 1 | 0 | 0 |
| detached.rs | 5 | 0 | 0 | 5 | 0 | 0 | 0 | 0 |
| ops/forms.rs | 5 | 0 | 0 | 5 | 0 | 0 | 0 | 0 |
| ops/history.rs | 5 | 0 | 0 | 5 | 0 | 0 | 0 | 0 |
| work_routing.rs | 5 | 0 | 0 | 3 | 0 | 0 | 0 | 2 |
| change_workflow.rs | 4 | 0 | 0 | 3 | 0 | 1 | 0 | 0 |
| contribute.rs | 4 | 0 | 0 | 4 | 0 | 0 | 0 | 0 |
| magnet_scope.rs | 4 | 0 | 0 | 3 | 1 | 0 | 0 | 0 |
| ops/acts.rs | 4 | 0 | 0 | 4 | 0 | 0 | 0 | 0 |
| ops/governance/authoring.rs | 4 | 0 | 0 | 4 | 0 | 0 | 0 | 0 |
| ops/governance/suitability.rs | 4 | 0 | 0 | 4 | 0 | 0 | 0 | 0 |
| ops/turn_line.rs | 4 | 0 | 0 | 4 | 0 | 0 | 0 | 0 |
| ops/window/posts.rs | 4 | 0 | 0 | 4 | 0 | 0 | 0 | 0 |
| work_items.rs | 4 | 0 | 0 | 4 | 0 | 0 | 0 | 0 |
| agent_post_chose.rs | 3 | 0 | 0 | 3 | 0 | 0 | 0 | 0 |
| ops/current_work/owed.rs | 3 | 0 | 0 | 3 | 0 | 0 | 0 | 0 |
| ops/governance/delivered.rs | 3 | 0 | 0 | 3 | 0 | 0 | 0 | 0 |
| ops/owner_decisions.rs | 3 | 0 | 0 | 2 | 0 | 0 | 0 | 1 |
| ops/set_changes.rs | 3 | 0 | 0 | 3 | 0 | 0 | 0 | 0 |
| review_writes.rs | 3 | 0 | 0 | 3 | 0 | 0 | 0 | 0 |
| work_items/kept.rs | 3 | 0 | 0 | 3 | 0 | 0 | 0 | 0 |
| agent_post_intake.rs | 2 | 0 | 0 | 2 | 0 | 0 | 0 | 0 |
| conversation_interactions.rs | 2 | 0 | 0 | 1 | 0 | 1 | 0 | 0 |
| mars/recovery.rs | 2 | 0 | 0 | 2 | 0 | 0 | 0 | 0 |
| ops/continuation.rs | 2 | 0 | 0 | 2 | 0 | 0 | 0 | 0 |
| ops/decision_presentation.rs | 2 | 0 | 0 | 2 | 0 | 0 | 0 | 0 |
| ops/expectation_states.rs | 2 | 0 | 0 | 2 | 0 | 0 | 0 | 0 |
| ops/governance/summaries.rs | 2 | 0 | 0 | 2 | 0 | 0 | 0 | 0 |
| agent_post_reply.rs | 1 | 0 | 0 | 1 | 0 | 0 | 0 | 0 |
| follow_ups.rs | 1 | 0 | 0 | 0 | 0 | 1 | 0 | 0 |
| governance_writes.rs | 1 | 0 | 0 | 1 | 0 | 0 | 0 | 0 |
| ops/activity.rs | 1 | 0 | 0 | 1 | 0 | 0 | 0 | 0 |
| ops/current_work/relations.rs | 1 | 0 | 0 | 1 | 0 | 0 | 0 | 0 |
| ops/evidence.rs | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 1 |
| ops/kinds.rs | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 1 |
| ops/resolve.rs | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 1 |
| ops/window/mod.rs | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 1 |
| ops/window/reads.rs | 1 | 0 | 0 | 1 | 0 | 0 | 0 | 0 |
| regarding.rs | 1 | 0 | 0 | 1 | 0 | 0 | 0 | 0 |
| source_write.rs | 1 | 0 | 0 | 1 | 0 | 0 | 0 | 0 |
| waits.rs | 1 | 0 | 0 | 1 | 0 | 0 | 0 | 0 |

## Mandatory core dependencies (every M site)

None (0 sites).

## Door::Forward sites

| Site | Reason |
|---|---|
| front/connection.rs:509 | why |
| front/connection.rs:563 | why |
| front/connection.rs:613 | why |
| front/detached_door.rs:92 | why |
| front/detached_door.rs:96 | "body not whole" |
| front/detached_door.rs:103 | "a body that isn't a JSON object" |
| front/detached_door.rs:107 | "a render bundle Python words" |
| front/detached_door.rs:110 | "no writer" |
| front/detached_door.rs:153 | "the write job forwarded" |
| front/detached_door.rs:157 | "the write job panicked" |
| front/door.rs:239 | "framing" |
| front/door.rs:242 | "body not whole" |
| front/door.rs:251 | why |
| front/door.rs:257 | why |
| front/door.rs:283 | "a Magnet scope Python confines" |
| front/door.rs:290 | "corpus" |
| front/door.rs:299 | "transient scope" |
| front/door.rs:314 | why |
| front/door.rs:317 | "repr" |
| front/door.rs:396 | "not owned" |
| front/door.rs:397 | "record unreadable" |
| front/door.rs:401 | "not owned" |
| front/door.rs:416 | "not owned" |
| front/door.rs:417 | "record unreadable" |
| front/door.rs:421 | "not owned" |
| front/door.rs:443 | "not owned" |
| front/door.rs:444 | "record unreadable" |
| front/door.rs:448 | "not owned" |
| front/door.rs:471 | "not owned" |
| front/door.rs:472 | "record unreadable" |
| front/door.rs:476 | "not owned" |
| front/door.rs:494 | "not owned" |
| front/door.rs:495 | "record unreadable" |
| front/door.rs:499 | "not owned" |
| front/door.rs:517 | "not owned" |
| front/door.rs:518 | "record unreadable" |
| front/door.rs:522 | "not owned" |
| front/door.rs:531 | "an organising op the minted grant lacks" |
| front/door.rs:941 | why |
| front/door.rs:1277 | why |
| front/door.rs:1279 | why |
| front/session_door.rs:115 | why |
| front/session_door.rs:119 | "body not whole" |
| front/session_door.rs:154 | "the write job forwarded" |
| front/session_door.rs:161 | "a corpus Python resolves" |
| front/session_door.rs:163 | "no writer" |
| front/session_door.rs:212 | "the write job panicked" |
| front/session_door.rs:270 | "json" |
| front/session_door.rs:277 | "corpus" |
| front/session_door.rs:280 | "a corpus Python resolves" |
| front/session_door.rs:284 | "no session grant held here" |
| front/session_door.rs:289 | "no session grant held here" |
| front/session_door.rs:301 | "a session grant with no identity" |

## All fwd( sites

| Site | Class | Reason |
|---|---|---|
| ops/activity.rs:234 | C | a participant Python raises on |
| ops/acts.rs:150 | C | an act whose `about` isn't JSON |
| ops/acts.rs:155 | C | an act's detail this read held back |
| ops/acts.rs:159 | C | an act whose `detail` isn't JSON |
| ops/acts.rs:171 | C | an act whose `about` isn't a list |
| ops/asked.rs:30 | C | a stored value this can't hold |
| ops/asked.rs:43 | C | a value read as a dict that isn't one |
| ops/asked.rs:95 | C | `in` asked of None |
| ops/asked.rs:96 | C | `in` asked of a number |
| ops/asked.rs:198 | C | an erased body |
| ops/asked.rs:311 | C | a follow-up's request that isn't text |
| ops/consent.rs:169 | C | a non-ASCII letter beside research words |
| ops/consent.rs:351 | C | a non-ASCII Windows workspace, whose case LCMapStringEx folds (not verified) |
| ops/consent.rs:469 | C | no home directory to read |
| ops/consent.rs:598 | C | a consent mode that isn't one |
| ops/consent.rs:607 | C | a workspace that isn't text |
| ops/consent.rs:610 | C | workspaces that aren't a list |
| ops/consent.rs:615 | C | categories that aren't a list |
| ops/consent.rs:668 | C | a repository path that isn't text |
| ops/consent.rs:685 | C | parts that aren't a list |
| ops/consent.rs:692 | C | a part's text that isn't text |
| ops/consent.rs:810 | C | a follow-up's request that isn't text |
| ops/consent.rs:920 | C | a run's workspace that isn't text |
| ops/consent.rs:930 | C | tools that aren't a list |
| ops/continuation.rs:74 | C | an authority whose operations aren't a list |
| ops/continuation.rs:130 | C | a request with no state |
| ops/conversation_live.rs:159 | C | a value this cannot encode |
| ops/conversation_live.rs:160 | C | a value this cannot encode |
| ops/conversation_live.rs:164 | C | an expectation value this cannot read |
| ops/conversation_live.rs:243 | C | a form with no index |
| ops/conversation_live.rs:252 | C | a form with no question |
| ops/conversation_live.rs:491 | C | a linked piece with no answer |
| ops/conversation_live.rs:520 | C | a linked entry that is in no Conversation |
| ops/conversation_live.rs:568 | C | a linked entry that is not a Turn in a Conversation |
| ops/conversation_live.rs:616 | C | a linked Turn body this cannot render exactly |
| ops/conversation_live.rs:625 | C | a linked Turn with a filing, parent, or anchor |
| ops/conversation_live.rs:656 | C | a linked Turn with recovery, discovered work, or an ask |
| ops/conversation_live.rs:698 | C | a linked Turn secondary view this cannot render exactly |
| ops/conversation_live.rs:707 | C | a linked Turn with no home |
| ops/conversation_live.rs:851 | C | procedural material whose body this cannot read |
| ops/conversation_live.rs:933 | C | a procedural field whose name is not text |
| ops/conversation_secondary.rs:193 | C | more Turns than one secondary read answers |
| ops/conversation_secondary.rs:384 | C | more Turns than one fields read answers |
| ops/conversation_secondary.rs:392 | C | a Turn fields value this can't read exactly |
| ops/conversation_secondary.rs:726 | C | a delivery's material this cannot read |
| ops/conversation_secondary.rs:853 | C | an addressee status this cannot read exactly |
| ops/conversation_secondary.rs:1108 | C | an answering reply this cannot read |
| ops/conversation_secondary.rs:1113 | C | a reply's parts that are not a list |
| ops/conversation_secondary.rs:1118 | C | a reply's part that is not an object |
| ops/conversation_secondary.rs:1124 | C | a reply's text that is not text |
| ops/conversation_whole.rs:80 | C | a count past any Conversation |
| ops/conversation_whole.rs:125 | C | a batch this cannot quote as Python does |
| ops/conversation_whole.rs:253 | C | a piece with no answer |
| ops/conversation_whole.rs:261 | C | a piece without its value |
| ops/conversation_whole.rs:298 | C | a Conversation that went |
| ops/conversation_whole.rs:300 | C | a Conversation with no about |
| ops/conversation_whole.rs:386 | C | a batch with too many Turns under it |
| ops/current_work/owed.rs:20 | C | a value this cannot read |
| ops/current_work/owed.rs:33 | C | options that have no length |
| ops/current_work/owed.rs:49 | C | an obligation this does not word |
| ops/current_work/relations.rs:57 | C | a work reference that isn't text |
| ops/decision_presentation.rs:36 | C | decision presentation Python has to read |
| ops/decision_presentation.rs:286 | C | incomplete or unclassified decision presentation |
| ops/delegated.rs:74 | C | a returned artifact whose `about` isn't a list |
| ops/delegated.rs:134 | C | an awaited act whose `about` isn't a list |
| ops/delegated.rs:137 | C | awaited work that isn't a reference |
| ops/delegated.rs:211 | C | no such expectation |
| ops/delegated.rs:220 | C | no such expectation |
| ops/delegated.rs:251 | C | no such expectation |
| ops/delegated.rs:272 | C | no such expectation |
| ops/delegated.rs:329 | C | a detached report naming no operation |
| ops/delegated.rs:336 | C | a detached arm missing its fields |
| ops/delegated.rs:341 | C | a detached report naming no result |
| ops/delegated.rs:388 | C | an authority whose operations aren't a list |
| ops/delegated.rs:548 | C | a form that isn't a reference |
| ops/delegated.rs:606 | C | no such expectation |
| ops/evidence.rs:1128 | U | &e.to_string( |
| ops/expectation_states.rs:340 | C | a marked-ready with no body |
| ops/expectation_states.rs:472 | C | a form that isn't a reference |
| ops/find.rs:338 | C | a short number's text hits |
| ops/find.rs:341 | C | a short substring this index can't spell |
| ops/find.rs:359 | C | a short substring in a Brain without the gram index |
| ops/find.rs:487 | C | a step with no answer |
| ops/find.rs:539 | C | an entry that went between two reads |
| ops/find.rs:541 | C | an entry Python has to read |
| ops/find.rs:549 | C | a body this can't read |
| ops/find.rs:576 | C | a name that isn't text |
| ops/find.rs:578 | C | a name in letters newer than Python's |
| ops/find.rs:608 | C | a stored value this can't read |
| ops/find.rs:650 | C | an identity whose row the door's reads complete |
| ops/find.rs:691 | C | acquired material: R5.2's source scan answers it |
| ops/find.rs:732 | C | resolve answered nothing |
| ops/find.rs:750 | C | a Conversation Python has to read |
| ops/find.rs:753 | C | a body this can't read |
| ops/find.rs:755 | C | a body that isn't an object |
| ops/find.rs:784 | C | a Turn that went between two reads |
| ops/find.rs:786 | C | a Turn Python has to read |
| ops/find.rs:843 | C | no standing |
| ops/find.rs:847 | C | no alias |
| ops/find.rs:849 | C | an alias this can't read |
| ops/find.rs:880 | C | a question in newer letters |
| ops/find.rs:905 | C | a question in newer letters |
| ops/find.rs:917 | C | a needle inside what a deleted Turn reads |
| ops/find.rs:931 | C | a number in other digits |
| ops/find.rs:938 | C | a number past what `int` reads |
| ops/find.rs:978 | C | an indexed entry Python has to read |
| ops/find.rs:981 | C | a body this can't read |
| ops/find.rs:1020 | C | words in newer letters |
| ops/find.rs:1079 | C | an indexed Turn with no Conversation |
| ops/find.rs:1106 | C | a matching Turn with a fillable block: the render engine |
| ops/find.rs:1193 | C | a fence word followed by a letter `\\w` decides |
| ops/find.rs:1207 | C | words in newer letters |
| ops/find.rs:1209 | C | a title or label that isn't text |
| ops/find.rs:1217 | C | a fill check without its fields |
| ops/find.rs:1231 | C | a fill check only Python's engine words |
| ops/find.rs:1276 | C | objects with no answer |
| ops/find.rs:1289 | C | an object listing without its objects |
| ops/find.rs:1322 | C | a part whose text `str()` would spell |
| ops/find.rs:1332 | C | a block field `str()` would spell |
| ops/find.rs:1351 | C | a duplicate name Python formats its own way |
| ops/find.rs:1368 | C | a block name `str()` would spell |
| ops/find.rs:1374 | C | a fill check saying nothing of what is saveable |
| ops/forms.rs:249 | C | a carrier that isn't a reference |
| ops/forms.rs:330 | C | a question that takes other reads |
| ops/forms.rs:387 | C | a question's index that isn't a whole number |
| ops/forms.rs:414 | C | a decision form with no request |
| ops/forms.rs:482 | C | a closed question with no time |
| ops/governance/authoring.rs:46 | C | a definition value this can't hold |
| ops/governance/authoring.rs:277 | C | a body that is not JSON |
| ops/governance/authoring.rs:282 | C | a body that is not an object |
| ops/governance/authoring.rs:345 | C | declared fields that are not a list |
| ops/governance/delivered.rs:66 | C | a delivery source this can't read |
| ops/governance/delivered.rs:214 | C | the delivery index is unusable |
| ops/governance/delivered.rs:255 | C | delivery sources this can't read |
| ops/governance/facts.rs:99 | C | a Kind's field that isn't a name |
| ops/governance/facts.rs:133 | C | a Turn's parts that aren't a list |
| ops/governance/facts.rs:140 | C | a text part that isn't text |
| ops/governance/facts.rs:219 | C | a decline naming what isn't an id |
| ops/governance/facts.rs:405 | C | evidence that isn't a list |
| ops/governance/facts.rs:418 | C | evidence Python can't keep once |
| ops/governance/facts.rs:523 | C | an act's detail this can't hold |
| ops/governance/facts.rs:528 | C | an act's detail that isn't an object |
| ops/governance/facts.rs:624 | C | a cite that isn't text |
| ops/governance/facts.rs:640 | C | a range in another script's digits |
| ops/governance/facts.rs:648 | C | a range past what is counted here |
| ops/governance/facts.rs:665 | C | a file nothing described |
| ops/governance/history.rs:137 | C | a time Python has to read |
| ops/governance/history.rs:235 | C | a scope Python has to show |
| ops/governance/history.rs:243 | C | a source this can't read |
| ops/governance/history.rs:447 | C | a time Python has to read |
| ops/governance/history.rs:452 | C | a standing nothing read |
| ops/governance/history.rs:575 | C | a Persona's name that isn't text |
| ops/governance/history.rs:658 | C | a declaration this can't hold |
| ops/governance/history.rs:802 | C | delivery sources this can't read |
| ops/governance/history.rs:806 | C | delivery sources that aren't a list |
| ops/governance/history.rs:810 | C | a source that isn't an object |
| ops/governance/history.rs:1043 | C | a number in another script |
| ops/governance/history.rs:1048 | C | a limit past what is counted here |
| ops/governance/history.rs:1187 | C | an act's JSON this can't hold |
| ops/governance/history.rs:1484 | C | a question Python has to show |
| ops/governance/ladder.rs:76 | C | a number in another script |
| ops/governance/ladder.rs:143 | C | a delivered tier that isn't text |
| ops/governance/ladder.rs:277 | C | two establishments at one time |
| ops/governance/ladder.rs:287 | C | an establishment with no reason |
| ops/governance/ladder.rs:319 | C | a place whose name isn't text |
| ops/governance/ladder.rs:354 | C | a migration by what isn't an id |
| ops/governance/ladder.rs:372 | C | somebody named by what isn't an id |
| ops/governance/ladder.rs:383 | C | a request replacing what isn't a list |
| ops/governance/ladder.rs:388 | C | a request replacing what isn't an id |
| ops/governance/ladder.rs:417 | C | material that isn't a list |
| ops/governance/ladder.rs:998 | C | an ask's detail this can't hold |
| ops/governance/ladder.rs:1000 | C | an ask's detail that isn't an object |
| ops/governance/ladder.rs:1009 | C | material that isn't an id |
| ops/governance/ladder.rs:1014 | C | material that isn't a list |
| ops/governance/ladder.rs:1018 | C | a request named by what isn't an id |
| ops/governance/ladder.rs:1164 | C | a decline's body that is not an object |
| ops/governance/ladder.rs:1178 | C | a request naming no entry |
| ops/governance/ladder.rs:1182 | C | a request's body that is not an object |
| ops/governance/ladder.rs:1294 | C | a declaration this can't read |
| ops/governance/ladder.rs:1304 | C | proposed words that are not an object |
| ops/governance/ladder.rs:1373 | C | a time Python has to read |
| ops/governance/ladder.rs:1596 | C | a number in another script |
| ops/governance/ladder.rs:1637 | C | what a held file is |
| ops/governance/ladder.rs:1646 | C | a reference that is no entry |
| ops/governance/records.rs:107 | C | a body that is not an object |
| ops/governance/records.rs:122 | C | a body that is not an object |
| ops/governance/records.rs:176 | C | a body that is not JSON |
| ops/governance/records.rs:348 | C | a standing nothing read |
| ops/governance/records.rs:448 | C | a reference the index doesn't hold |
| ops/governance/records.rs:554 | C | somebody this can't read |
| ops/governance/records.rs:558 | C | a body that is not an object |
| ops/governance/records.rs:584 | C | a Conversation this can't read |
| ops/governance/records.rs:588 | C | a body that is not an object |
| ops/governance/records.rs:737 | C | words in newer letters |
| ops/governance/suitability.rs:47 | C | a suitability act's detail that isn't an object |
| ops/governance/suitability.rs:57 | C | a statement named by what isn't an id |
| ops/governance/suitability.rs:67 | C | an act whose `about` isn't a list |
| ops/governance/suitability.rs:178 | C | an act's JSON this can't hold |
| ops/governance/summaries.rs:28 | C | record summaries this can't read |
| ops/governance/summaries.rs:151 | C | earlier summaries that aren't a list |
| ops/governed.rs:260 | C | a value Python has to show itself |
| ops/governed.rs:285 | C | a cursor in another script's digits |
| ops/governed.rs:319 | C | a Kind's field that isn't a name |
| ops/governed.rs:340 | C | a Kind's fields this can't read |
| ops/governed.rs:356 | C | something named here that Python can't read |
| ops/governed.rs:393 | C | a name that isn't text |
| ops/governed.rs:456 | C | a question in newer letters |
| ops/governed.rs:644 | C | words in newer letters |
| ops/governed.rs:847 | C | somebody this can't read |
| ops/governed.rs:886 | C | a Persona's name that isn't text |
| ops/governed.rs:887 | C | a Persona's name this can't read |
| ops/governed.rs:1118 | C | an alias this can't read |
| ops/history.rs:144 | C | a limit over what one read returns here |
| ops/history.rs:182 | C | an act this can't read |
| ops/history.rs:219 | C | an actor this can't read |
| ops/history.rs:264 | C | an entry this can't read |
| ops/history.rs:381 | C | a Turn this can't read |
| ops/hostpath.rs:152 | C | a path with a NUL in it |
| ops/hostpath.rs:155 | C | a relative path, which Python resolves where it runs |
| ops/hostpath.rs:163 | C | a non-ASCII Windows path, whose case LCMapStringEx folds (not verified) |
| ops/hostpath.rs:287 | C | a path that isn't Unicode |
| ops/hostpath.rs:349 | C | a path through too many links |
| ops/hostpath.rs:410 | C | a Windows path that doesn't resolve to its end (`_readlink_deep`, not verified) |
| ops/hostpath.rs:415 | C | a path Windows refuses to resolve |
| ops/hostpath.rs:432 | C | a path Windows refuses to resolve |
| ops/hostpath.rs:487 | C | no HOME to read |
| ops/hostpath.rs:496 | C | no USERPROFILE to read |
| ops/kinds.rs:141 | U | &error.to_string( |
| ops/magnet.rs:671 | C | a participant whose alias this can't read |
| ops/magnet.rs:686 | C | a post this can't read |
| ops/magnet.rs:699 | C | a text part whose text isn't text |
| ops/magnet.rs:711 | C | a post this can't read |
| ops/magnet.rs:717 | C | a post body this can't read |
| ops/magnet.rs:727 | C | a text part whose text isn't text |
| ops/magnet.rs:811 | C | a post this read didn't hold |
| ops/object_reads.rs:77 | C | an id to show in other words |
| ops/object_reads.rs:84 | C | a post that went between two reads |
| ops/object_reads.rs:86 | C | a post Python has to read |
| ops/object_reads.rs:89 | C | a body this can't read |
| ops/object_reads.rs:109 | C | a body that isn't an object |
| ops/object_reads.rs:115 | C | parts that aren't a list |
| ops/object_reads.rs:131 | C | a reference field that isn't text |
| ops/object_reads.rs:202 | C | objects answered nothing |
| ops/object_reads.rs:247 | C | no bundle to read with |
| ops/object_reads.rs:337 | C | no post's parts |
| ops/object_reads.rs:339 | C | more references than one read takes |
| ops/object_reads.rs:365 | C | no position |
| ops/object_reads.rs:437 | C | a held file this can't read |
| ops/object_reads.rs:458 | C | no description |
| ops/object_reads.rs:462 | C | a description with no state |
| ops/object_reads.rs:469 | C | held with no digest |
| ops/owner_decisions.rs:86 | U | &error.to_string( |
| ops/owner_decisions.rs:175 | C | a question this can't read |
| ops/owner_decisions.rs:194 | C | a reply that isn't text |
| ops/post_search.rs:124 | C | a body that isn't an object |
| ops/post_search.rs:130 | C | parts that aren't a list |
| ops/post_search.rs:135 | C | a part that isn't an object |
| ops/post_search.rs:145 | C | a part's text that isn't text |
| ops/post_search.rs:250 | C | a post Python has to read |
| ops/post_search.rs:253 | C | a body this can't read |
| ops/post_search.rs:303 | C | a needle whose case only `re` can say |
| ops/post_search.rs:312 | C | no start |
| ops/post_search.rs:320 | C | no page |
| ops/render_report.rs:481 | C | an about that isn't a list |
| ops/render_report.rs:486 | C | an about row that isn't an object |
| ops/render_report.rs:492 | C | about ids that aren't a list |
| ops/render_report.rs:497 | C | an about id that isn't text |
| ops/render_report.rs:547 | C | no kinds |
| ops/render_report.rs:559 | U | &format!("the about reads: {e} |
| ops/render_report.rs:590 | C | an about row short of a field |
| ops/render_report.rs:625 | C | warnings past what this holds |
| ops/render_report.rs:626 | C | too many warnings |
| ops/render_report.rs:647 | C | a build identity |
| ops/render_report.rs:650 | C | a build identity that isn't an object |
| ops/render_report.rs:690 | U | &why.to_string( |
| ops/render_report.rs:693 | C | a report this can't read |
| ops/render_report.rs:735 | C | a NUL, which only Python's engine can say what it does with |
| ops/render_report.rs:752 | U | &why.to_string( |
| ops/render_report.rs:755 | C | a report this can't read |
| ops/render_report.rs:804 | C | a count past what this holds |
| ops/render_report.rs:1069 | C | a block name Python would spell differently |
| ops/render_report.rs:1095 | C | a value this door doesn't coerce |
| ops/render_report.rs:1112 | C | a NUL, which only Python's engine can say what it does with |
| ops/render_report.rs:1125 | C | a draft whose written choices only Python reads |
| ops/resolve.rs:346 | U | what |
| ops/set_changes.rs:72 | C | a `since` Python has to show itself |
| ops/set_changes.rs:247 | C | an interpretation, which reads the words it quotes |
| ops/set_changes.rs:259 | C | somebody this can't read |
| ops/stored.rs:86 | C | a string this can't read |
| ops/stored.rs:104 | C | a list that isn't one |
| ops/stored.rs:171 | C | a body that is true to Python and not an object |
| ops/stored.rs:179 | C | a body that isn't an object |
| ops/stored.rs:217 | C | a value this can't read |
| ops/stored.rs:228 | C | a value that isn't text |
| ops/topics.rs:72 | C | a question in letters newer than Python's table |
| ops/topics.rs:102 | C | a deleted Topic this can't read |
| ops/topics.rs:110 | C | a Topic whose name is not text |
| ops/topics.rs:113 | C | a name in letters newer than Python's table |
| ops/topics.rs:137 | C | a Conversation whose name is not text |
| ops/topics.rs:155 | C | a Conversation whose body can't be read here |
| ops/topics.rs:159 | C | a Conversation whose name is not text |
| ops/turn_line.rs:30 | C | a reference field that isn't plain text |
| ops/turn_line.rs:39 | C | words this can't read |
| ops/turn_line.rs:43 | C | words that aren't text |
| ops/turn_line.rs:77 | C | a text part whose text isn't text |
| ops/turn_parts.rs:63 | C | a version's body that is not an object |
| ops/turn_parts.rs:68 | C | a version's parts that are not a list |
| ops/turn_parts.rs:139 | C | a deletion's body that is not an object |
| ops/turn_parts.rs:196 | C | a link's body that is not an object |
| ops/turn_parts.rs:381 | C | a filing's destination this can't read |
| ops/turn_parts.rs:386 | C | a destination's body that is not an object |
| ops/turn_parts.rs:396 | C | a deletion's body that is not an object |
| ops/turn_parts.rs:611 | C | a recovery's detail that is not an object |
| ops/turn_parts.rs:618 | C | a recovery's evidence that is not an object |
| ops/turn_parts.rs:621 | O | a recovery by nobody |
| ops/turn_parts.rs:676 | C | a reply cycle with nothing in it |
| ops/turn_parts.rs:694 | C | a Turn's part that is not an object |
| ops/turn_parts.rs:700 | C | an anchor part naming nothing |
| ops/turn_parts.rs:737 | C | an anchor this can't resolve |
| ops/turn_parts.rs:783 | C | an artifact part, with no Brain to look in |
| ops/views.rs:46 | C | a body this cannot read |
| ops/views.rs:51 | C | a body that is not an object |
| ops/views.rs:56 | C | a field that is not text |
| ops/views.rs:189 | C | a Conversation version this cannot read |
| ops/views.rs:196 | C | a Conversation with no name |
| ops/views.rs:242 | C | a field that is not text |
| ops/views.rs:294 | C | a Topic version this cannot read |
| ops/views.rs:299 | C | a Topic missing a field |
| ops/views.rs:428 | C | an entry that is not a Turn |
| ops/views.rs:549 | C | an answering reply that isn't an id |
| ops/views.rs:571 | C | an answering reply this cannot read |
| ops/views.rs:573 | C | an answering reply this cannot read |
| ops/views.rs:579 | C | a reply's parts that are not a list |
| ops/views.rs:584 | C | a reply's part that is not an object |
| ops/views.rs:590 | C | a reply's text that is not text |
| ops/views.rs:763 | C | a value this cannot encode |
| ops/views.rs:1014 | U | why |
| ops/views.rs:1027 | U | why |
| ops/views.rs:1141 | C | a later version asked by its own id |
| ops/views.rs:1147 | C | a Turn without a list of addressees |
| ops/views.rs:1153 | C | an addressee that isn't an id |
| ops/views.rs:1169 | C | a Turn's line this can't read |
| ops/views.rs:1175 | C | a Turn without a list of parts |
| ops/views.rs:1206 | C | a Turn in no Conversation |
| ops/views.rs:1247 | U | why |
| ops/views.rs:1276 | C | a returned artifact, with no Brain to look in |
| ops/views.rs:1295 | C | a returned artifact this can't describe |
| ops/views.rs:1325 | C | anchors on a Turn this can't list |
| ops/views.rs:1437 | C | a version without a list of parts |
| ops/views.rs:1454 | C | a Turn with no standing |
| ops/views.rs:1746 | C | a resumable request on a Turn that isn't plain |
| ops/views.rs:2139 | C | a form that isn't a reference |
| ops/vocabulary.rs:182 | C | a definition with no version |
| ops/vocabulary.rs:208 | C | a Kind whose name isn't text |
| ops/vocabulary.rs:210 | C | a definition named other than its Kind |
| ops/vocabulary.rs:257 | C | a Kind whose name isn't text |
| ops/vocabulary.rs:285 | C | a superseding relation with no name |
| ops/vocabulary.rs:288 | C | no relation declares the superseding role |
| ops/vocabulary.rs:305 | C | a proposing relation with no name |
| ops/window/classify.rs:115 | C | an act this can't read |
| ops/window/classify.rs:126 | C | an act's detail that isn't an object |
| ops/window/classify.rs:138 | C | a list of people that isn't a list |
| ops/window/classify.rs:159 | C | a carrier that isn't in a list |
| ops/window/classify.rs:203 | C | an event's data that isn't an object |
| ops/window/classify.rs:224 | C | an event that isn't a word |
| ops/window/classify.rs:286 | C | a body that isn't an object |
| ops/window/classify.rs:373 | C | a request that isn't an id |
| ops/window/classify.rs:388 | C | a delegation to something that isn't an id |
| ops/window/classify.rs:565 | C | a body this can't read |
| ops/window/classify.rs:586 | C | a request that isn't an id |
| ops/window/classify.rs:689 | C | a body this can't read |
| ops/window/collections.rs:97 | C | a cursor to show in other words |
| ops/window/collections.rs:108 | C | a cursor to show in other words |
| ops/window/collections.rs:119 | C | a cursor's time that Python has to read |
| ops/window/collections.rs:124 | C | a cursor's place past what a row can hold |
| ops/window/collections.rs:127 | C | a cursor's place in other digits |
| ops/window/collections.rs:256 | C | an id to show in other words |
| ops/window/collections.rs:357 | C | an id to show in other words |
| ops/window/collections.rs:388 | C | a Topic to show in other words |
| ops/window/collections.rs:417 | C | a later version of a Conversation |
| ops/window/collections.rs:600 | C | an id to show in other words |
| ops/window/mod.rs:158 | U | &format!("the bundle can't be read: {error} |
| ops/window/objects.rs:121 | C | a body this can't read |
| ops/window/objects.rs:126 | C | a body that isn't an object |
| ops/window/objects.rs:131 | C | parts that aren't a list |
| ops/window/objects.rs:228 | C | an admission this can't read |
| ops/window/objects.rs:481 | C | what a run returned, in a shape this can't read |
| ops/window/objects.rs:511 | C | a held file this can't read yet |
| ops/window/objects.rs:554 | C | a held file this can't ask about |
| ops/window/objects.rs:596 | C | a reference nothing read ahead of it |
| ops/window/objects.rs:615 | C | an admission's body that isn't an object |
| ops/window/objects.rs:633 | C | an envelope that isn't an object |
| ops/window/objects.rs:677 | C | a held locator that names no digest |
| ops/window/objects.rs:683 | C | a held file this can't ask about |
| ops/window/objects.rs:688 | C | a held locator that names no digest |
| ops/window/objects.rs:777 | C | a part's text that has no length |
| ops/window/objects.rs:818 | U | &why.to_string( |
| ops/window/objects.rs:820 | C | the bundle's answer doesn't read |
| ops/window/objects.rs:823 | C | the bundle returned a malformed extraction |
| ops/window/objects.rs:853 | C | a field the chip's rule reads that isn't text |
| ops/window/objects.rs:930 | C | an object that isn't an object |
| ops/window/objects.rs:938 | C | a chip that isn't text |
| ops/window/objects.rs:947 | C | a name in letters newer than Python's table |
| ops/window/objects.rs:1007 | C | an object's part that isn't a number |
| ops/window/objects.rs:1014 | C | an object whose key isn't text |
| ops/window/objects.rs:1047 | C | an object that isn't an object |
| ops/window/objects.rs:1079 | C | an object's ref that isn't text |
| ops/window/objects.rs:1370 | C | a line with no versions |
| ops/window/objects.rs:1481 | C | a homed post with no line |
| ops/window/objects.rs:1584 | C | a part in other digits |
| ops/window/objects.rs:1588 | C | a part past what an object can have |
| ops/window/objects.rs:1609 | C | an address to show in other words |
| ops/window/objects.rs:1796 | C | an id to show in other words |
| ops/window/objects.rs:1827 | C | an id to show in other words |
| ops/window/objects.rs:1839 | C | a post with no line |
| ops/window/objects.rs:1906 | C | a post with no line |
| ops/window/objects.rs:1938 | C | a post with no line |
| ops/window/objects.rs:1966 | C | a version that isn't in its line |
| ops/window/objects.rs:2029 | C | an object that isn't an object |
| ops/window/objects.rs:2064 | C | a part past what this holds |
| ops/window/objects.rs:2066 | C | a part that isn't a number |
| ops/window/objects.rs:2102 | C | a key to show in other words |
| ops/window/objects.rs:2163 | C | a format that isn't text |
| ops/window/objects.rs:2168 | C | formats that aren't a list |
| ops/window/objects.rs:2181 | C | an object with no kind |
| ops/window/objects.rs:2187 | C | an object's ref that isn't text |
| ops/window/objects.rs:2227 | C | an object's `is` that isn't an object |
| ops/window/objects.rs:2232 | C | a listing with no post |
| ops/window/objects.rs:2235 | C | a listing with no address |
| ops/window/objects.rs:2343 | C | a read that isn't a conversation's page |
| ops/window/posts.rs:71 | C | a post's body that isn't an object |
| ops/window/posts.rs:241 | C | a post this read didn't hold |
| ops/window/posts.rs:244 | C | a deleted post this can't read |
| ops/window/posts.rs:247 | C | a body this can't read |
| ops/window/reads.rs:252 | C | a name that isn't text |
| ops/working.rs:91 | C | a `picked_up_under` that isn't text |
| ops/working.rs:605 | C | workers that aren't a list |
| ops/working.rs:654 | C | a run's member this can't read |
| ops/working.rs:660 | C | a run whose workers the front doesn't hold |
| ops/working.rs:702 | C | a run's end or start that isn't there |
| ops/working.rs:710 | C | an open run's start that isn't there |
| add_participant.rs:121 | C | a version line with a superseded link (history's own walk) |
| add_participant.rs:147 | C | a Participant version with no text alias |
| add_participant.rs:151 | C | a Participant with no version |
| add_participant.rs:171 | C | a renamed Participant whose names Python folds |
| add_participant.rs:354 | C | a Brain without the Participant Kind |
| add_participant.rs:358 | C | a Brain whose establishing relation is Python's |
| add_participant.rs:473 | C | an operation key's record this can't read |
| add_participant.rs:492 | C | an operation key without its result |
| add_participant.rs:525 | C | a participant for something that is no Conversation |
| agent_post.rs:680 | C | Magnet claims Python words |
| agent_post.rs:809 | C | a placement body this can't read |
| agent_post.rs:1094 | C | a relation the record doesn't define |
| agent_post.rs:1158 | C | an operation key's record this can't read |
| agent_post.rs:1177 | C | an operation key without its result |
| agent_post.rs:1270 | C | governed material Python judges |
| agent_post.rs:1362 | C | a consent Python words or judges |
| agent_post.rs:1809 | C | address continuation refusal |
| agent_post.rs:2293 | C | a later version of a Conversation |
| agent_post.rs:2315 | C | an author who is not a current Participant |
| agent_post.rs:2319 | C | an addressee who is not a current Participant |
| agent_post.rs:2325 | C | a Topic that isn't of this Conversation |
| agent_post.rs:2329 | C | no contribution Kind |
| agent_post.rs:2336 | C | a Kind whose fields don't hold a Turn |
| agent_post.rs:2340 | C | a Kind's fields this can't read |
| agent_post_chose.rs:158 | C | options Python reads its own way |
| agent_post_chose.rs:181 | C | an option without a label |
| agent_post_chose.rs:252 | C | a lapse whose reason isn't text |
| agent_post_decided.rs:110 | C | a decision asked of something that isn't a reference |
| agent_post_decided.rs:123 | C | a reconsideration without a list of findings |
| agent_post_decided.rs:128 | C | a finding that isn't a reference |
| agent_post_decided.rs:134 | C | options Python reads its own way |
| agent_post_decided.rs:146 | C | an option that isn't an object |
| agent_post_decided.rs:341 | C | a reconsideration without the Turn it came from |
| agent_post_decided.rs:418 | C | a pursued finding that isn't a request |
| agent_post_decided.rs:440 | O | a pursued finding recorded nowhere |
| agent_post_decided.rs:579 | C | a retry by a carrier the request no longer names |
| agent_post_decided.rs:603 | C | a requirement that isn't text |
| agent_post_decided.rs:607 | C | requirements that aren't a list |
| agent_post_decided.rs:628 | C | constraints that aren't an object |
| agent_post_intake.rs:70 | C | a consent Python words or judges |
| agent_post_intake.rs:104 | C | a replied-to request that isn't an id |
| agent_post_reply.rs:379 | C | governed material that isn't a reference |
| anchors.rs:174 | C | a Kind the record doesn't define |
| anchors.rs:301 | C | a Turn version with no line |
| anchors.rs:334 | C | parts that aren't a list |
| anchors.rs:349 | C | a part that isn't an object |
| anchors.rs:364 | C | a part's text that isn't text |
| anchors.rs:533 | C | an anchor's answer with no anchor |
| anchors.rs:541 | C | an anchor whose view Python has to say |
| anchors.rs:573 | O | a bar nobody set |
| anchors.rs:624 | O | a bar nobody set |
| anchors.rs:656 | C | a reaction whose anchor is in no Turn |
| anchors.rs:680 | C | a reaction change Python has to read |
| anchors.rs:773 | O | a deletion nobody made |
| anchors.rs:792 | C | a because that isn't text |
| anchors.rs:850 | C | a deep dive's words that aren't text |
| artifacts.rs:216 | C | an act whose `about` isn't a list |
| artifacts.rs:224 | C | an act whose `about` isn't a list |
| artifacts.rs:233 | C | an act whose `detail` isn't an object |
| artifacts.rs:243 | C | a detail value that isn't text |
| artifacts.rs:653 | C | a Conversation's Turns this can't read |
| artifacts.rs:747 | C | presented Turn parts that aren't a list |
| artifacts.rs:749 | C | a presented Turn body that isn't an object |
| artifacts.rs:764 | C | a presented Turn part whose text isn't text |
| artifacts.rs:805 | C | an act this can't read |
| artifacts.rs:901 | C | an entry body this can't read |
| artifacts.rs:918 | C | an anchor basis whose source Python checks |
| artifacts.rs:1015 | C | an entry `presented` reads its own way |
| artifacts.rs:1018 | C | a presented body this can't read |
| artifacts.rs:1051 | C | parts that aren't a list |
| artifacts.rs:1053 | C | a Turn body that isn't an object |
| artifacts.rs:1067 | C | an admission body that isn't an object |
| artifacts.rs:1077 | C | an envelope that isn't an object |
| artifacts.rs:1087 | C | a held admission naming no digest |
| artifacts.rs:1169 | C | an admission body that isn't an object |
| artifacts.rs:1173 | C | an envelope that isn't an object |
| artifacts.rs:1178 | C | an observation that isn't an object |
| artifacts.rs:1211 | C | a collection declaration this can't read |
| artifacts.rs:1215 | C | a collection declaration naming no connector |
| artifacts.rs:1219 | C | a collection declaration with no name |
| artifacts.rs:1270 | C | a repr this can't spell |
| artifacts.rs:1282 | C | an expectation whose detail isn't an object |
| artifacts.rs:1285 | C | a question of a decision form |
| artifacts.rs:1478 | C | a Turn reference that isn't text |
| artifacts.rs:1722 | C | an expectation whose detail isn't an object |
| artifacts.rs:1762 | C | a wait on something that isn't an id |
| artifacts.rs:1770 | C | a returned artifact ref that isn't text |
| artifacts.rs:1800 | G | governing material that draws on held artifacts |
| artifacts.rs:1807 | C | an offered ref that isn't text |
| artifacts.rs:1846 | C | an offered ref that isn't text |
| artifacts.rs:1859 | C | an artifact fact an f-string would spell |
| artifacts.rs:1970 | C | a Kind definition this can't read |
| artifacts.rs:1994 | C | a link body this can't read |
| artifacts.rs:2017 | C | a draws-on body that isn't an object |
| artifacts.rs:2187 | C | an attachment no longer on the Turn it came in on |
| artifacts.rs:2378 | C | an entry deleted by a record this can't read |
| artifacts.rs:2515 | C | a restriction of something that is not a request |
| artifacts.rs:2561 | C | a held blob that isn't a file |
| artifacts.rs:2568 | C | a held blob this can't stat |
| artifacts.rs:2579 | C | a held blob this can't read |
| artifacts.rs:2595 | C | an acquired admission a run returned or a person attached |
| artifacts.rs:2621 | C | deleted material, which a Quick Ask's banner notes |
| artifacts.rs:2638 | C | deleted material, which a Quick Ask's banner notes |
| artifacts.rs:2675 | C | an acquired admission neither held nor purged |
| artifacts.rs:2689 | C | a collection named by something other than text |
| artifacts.rs:2743 | C | a claimed media type that isn't text |
| artifacts.rs:2769 | C | a claimed media type this can't read as Python does |
| artifacts.rs:2814 | C | a held blob this can't read |
| artifacts.rs:2818 | C | a held blob this can't stat |
| artifacts.rs:2871 | C | an argument `str()` would spell |
| artifacts.rs:2961 | G | a grant naming no participant |
| artifacts.rs:3158 | C | a held blob this can't read |
| artifacts.rs:3161 | C | a held blob that doesn't hash to its name |
| artifacts.rs:3236 | C | no `produced` relation |
| artifacts.rs:3282 | C | a held blob that doesn't hash to its name |
| artifacts.rs:3286 | C | a blob path with no folder |
| artifacts.rs:3289 | C | a blob folder this can't make |
| artifacts.rs:3307 | C | a blob this can't write |
| artifacts.rs:3314 | C | a blob this can't put in place |
| artifacts.rs:3326 | G | a grant naming no participant |
| artifacts.rs:3348 | C | base64 Python's decoder reads its own way |
| artifacts.rs:3360 | C | a claim that isn't text |
| artifacts.rs:3371 | C | a because that isn't text |
| artifacts.rs:3376 | G | a grant whose request isn't an expectation |
| artifacts.rs:3379 | C | a request expectation_state reads its own way |
| artifacts.rs:3382 | C | no `produced` relation |
| artifacts.rs:3386 | C | bytes that arrived as other than they were sent |
| change_workflow.rs:264 | R | change_workflow not admitted by the authority in force |
| change_workflow.rs:292 | C | an expectation Python diagnoses |
| change_workflow.rs:415 | C | a because argument Python diagnoses |
| change_workflow.rs:469 | C | a workflow argument Python diagnoses |
| contribute.rs:202 | C | a Brain without the Conversation Kind |
| contribute.rs:284 | C | a ladder relation the record doesn't define |
| contribute.rs:322 | C | a material Kind the record doesn't define |
| contribute.rs:328 | C | a material Kind whose ladder declaration differs |
| conversation_interactions.rs:49 | C | an anchor named by something other than text |
| conversation_interactions.rs:63 | R | an interaction not admitted by the authority in force |
| decisions.rs:504 | C | JSON text json.loads reads and this can't hold |
| decisions.rs:839 | C | several unknown approval keys, which Python lists in a set's order |
| decisions.rs:946 | C | a decision form asked under no request |
| decisions.rs:957 | C | a question index too large |
| decisions.rs:959 | C | a question index that isn't a whole number |
| decisions.rs:971 | C | a form question without a state |
| decisions.rs:1019 | C | a form question the record doesn't hold |
| decisions.rs:1065 | C | an approval for something that isn't a request |
| decisions.rs:1072 | C | an approval without its questions |
| decisions.rs:1076 | C | an existing approval without a form identity |
| decisions.rs:1106 | C | an approval without a supported mode |
| decisions.rs:1130 | C | an earlier claim's approval, read incompletely |
| decisions.rs:1227 | C | a result post in no Conversation |
| decisions.rs:1230 | C | a deleted result post, whose refusal is Python's |
| decisions.rs:1244 | C | a waiting form in no Conversation |
| decisions.rs:1356 | C | supporting this can't read |
| decisions.rs:1369 | C | a commit reference str() would spell |
| decisions.rs:1399 | C | steps this can't read |
| decisions.rs:1491 | C | a waiting approval form, whose questions Python draws |
| decisions.rs:1501 | C | a form question without a whole-number index |
| decisions.rs:1504 | C | a form question without a whole-number index |
| decisions.rs:1512 | C | a waiting form whose questions have a later word |
| decisions.rs:1515 | C | a form question with no `because` |
| decisions.rs:1535 | C | a waiting form in no Conversation |
| decisions.rs:1582 | C | an `on` `str()` would spell |
| decisions.rs:1604 | C | a deleted post, whose refusal is Python's |
| decisions.rs:1634 | C | a because that isn't text |
| decisions.rs:1645 | C | a request that isn't an expectation (expectation_state raises) |
| decisions.rs:1800 | C | a decision answer that isn't an object |
| delegate.rs:82 | G | a grant naming no Conversation |
| delegate.rs:85 | G | a session naming a Conversation with none of its own |
| delegate.rs:194 | C | an argument Python words |
| delegate.rs:311 | G | a supersession line this can't read |
| delegate.rs:384 | C | a declared repository path that isn't text |
| delegate.rs:395 | C | an act whose `at` isn't a number |
| delegate.rs:403 | C | an activity label that isn't text |
| delegate.rs:426 | C | an incomplete return this can't read |
| delegate.rs:433 | C | an incomplete return this can't word |
| delegate.rs:442 | C | uncommitted changes this can't count |
| delegate.rs:452 | C | uncommitted changes with no root |
| delegate.rs:464 | C | an unverified return with no reason |
| delegate.rs:477 | C | a background task titled by something odd |
| delegate.rs:481 | C | a background task named by something odd |
| delegate.rs:568 | R | delegate not admitted by the authority in force |
| delegate.rs:627 | C | a run whose request the record does not hold |
| delegate.rs:674 | C | a Participant this can't read |
| delegate.rs:678 | C | a renamed Participant, read as its later version |
| delegate.rs:683 | C | a Participant described by something that isn't text |
| delegate.rs:712 | C | a pursuit the record does not hold |
| delegate.rs:719 | C | an origin that is not a request |
| delegate.rs:781 | C | a requirement that isn't a name |
| delegate.rs:787 | C | requirements that aren't a list |
| delegate.rs:826 | C | an execution mode that isn't text |
| delegate.rs:844 | C | a brief whose letters Python folds its own way |
| delegate.rs:876 | C | an activity keyed by something that isn't text |
| delegate.rs:919 | C | an activity's Persona named by something odd |
| delegate.rs:947 | C | a Discipline pinned by something that isn't an id |
| delegate.rs:963 | C | an activity's Disciplines that aren't a list |
| delegate.rs:972 | C | a Persona named by something that isn't an id |
| delegate.rs:1008 | C | governing material named by something that isn't an id |
| delegate.rs:1013 | C | governing material that isn't a list |
| delegate.rs:1057 | C | governing material Python refuses in its own words |
| delegate.rs:1095 | C | an artifact named by something that isn't a reference |
| delegate.rs:1103 | C | artifacts that aren't a list |
| delegate.rs:1121 | C | a reference that isn't an id |
| delegate.rs:1157 | C | a deleted post Python refuses in its own words |
| delegate.rs:1296 | C | a constraint's basis that isn't text |
| delegate.rs:1350 | C | a constraint's basis Python refuses in its own words |
| delegate.rs:1581 | C | a Conversation named by something that isn't an id |
| delegate.rs:1626 | I | crate::turns::NEEDS_OFFERS |
| delegate.rs:1651 | I | crate::turns::NEEDS_OFFERS |
| delegate.rs:1750 | C | a restriction's reason that isn't text |
| delegate.rs:1753 | C | a restriction that says no why, which Python refuses in its own way |
| delegate.rs:1759 | C | a because that isn't text |
| delegate.rs:1820 | C | a because that isn't text |
| delegate.rs:1953 | C | a Conversation named by something that isn't an id |
| delegate.rs:1963 | C | an expectation kind that isn't text |
| delegate.rs:1974 | C | a Topic named by something that isn't an id |
| delegate.rs:1979 | C | Topics that aren't a list |
| detached.rs:50 | C | no such expectation, which Python words |
| detached.rs:130 | C | no random token could be had |
| detached.rs:235 | C | a report that isn't an object |
| detached.rs:245 | C | an armed operation with no token digest |
| detached.rs:260 | C | an armed operation this can't place |
| fills.rs:55 | U | why |
| fills.rs:56 | C | a read inside the job that failed |
| fills.rs:109 | C | a part that isn't a whole number |
| fills.rs:131 | C | a replaced answer named by something other than its id |
| fills.rs:134 | C | replaces that `list()` would spell its own way |
| fills.rs:181 | C | a Kind the record doesn't define |
| fills.rs:207 | C | a set's part Python compares its own way |
| fills.rs:328 | C | a replaced answer whose field isn't a name |
| fills.rs:460 | C | an answer under its own conversation key (anchors.keyed) |
| fills.rs:494 | C | addressees that aren't a list |
| fills.rs:546 | C | an answer whose recorded_at isn't a number |
| fills.rs:587 | C | a moment Python spells its own way |
| fills.rs:647 | C | an about that `str()` would spell |
| fills.rs:764 | C | a Turn whose parts aren't a list |
| fills.rs:776 | C | a timer reference whose line Python walks |
| fills.rs:814 | C | an expectation state Python words |
| fills.rs:817 | C | an expectation state Python words |
| fills.rs:889 | C | a block type Python spells its own way |
| fills.rs:957 | C | a start time Python formats its own way |
| fills.rs:962 | C | a moment Python spells its own way |
| fills.rs:1072 | C | a mark under its own conversation key (anchors.keyed) |
| fills.rs:1287 | C | a passage offset beyond what Rust counts |
| fills.rs:1505 | C | a set's part Python compares its own way |
| fills.rs:1563 | C | own words Python counts its own way |
| fills.rs:1602 | C | own words Python reads its own way |
| fluid_commands.rs:284 | C | an operation key's record this can't read |
| fluid_commands.rs:302 | C | an operation key without its result |
| fluid_commands.rs:353 | C | a field that isn't text |
| fluid_commands.rs:727 | C | non-string field in filing |
| fluid_commands.rs:857 | C | non-string because on unfile |
| fluid_commands.rs:991 | C | a passage value this can't spell |
| fluid_commands.rs:1023 | C | a bar this door doesn't set |
| fluid_commands.rs:1065 | C | an anchor's answer with no anchor |
| fluid_commands.rs:1106 | C | a body this can't spell |
| fluid_commands.rs:1164 | C | a dispatch this can't iterate |
| fluid_commands.rs:1221 | C | a comment's conversation that isn't text |
| fluid_commands.rs:1265 | C | a comment the post door doesn't take |
| fluid_commands.rs:1272 | U | why |
| fluid_commands.rs:1273 | C | a comment the post door can't finish |
| fluid_commands.rs:1463 | C | non-string because in address |
| fluid_commands.rs:1497 | C | an addressed Turn this can't present |
| follow_ups.rs:21 | R | attach_follow_up not admitted by the authority in force |
| governance_writes.rs:207 | C | an arrival here |
| inputs.rs:54 | C | an entry whose recorded_at isn't a number |
| inputs.rs:96 | C | a list of references holding something else |
| inputs.rs:100 | C | references that aren't a list |
| inputs.rs:119 | C | an answer whose field this can't key |
| inputs.rs:139 | C | a marked-ready whose answers aren't a list |
| inputs.rs:182 | C | a Conversation this run may not act in (its place refusal) |
| inputs.rs:204 | C | a wait naming its set by something odd |
| inputs.rs:222 | C | a part too large to compare |
| inputs.rs:226 | C | a part too large to compare |
| inputs.rs:229 | C | a part Python compares as a number |
| inputs.rs:250 | C | a run whose Participant the record doesn't hold as one |
| inputs.rs:285 | C | a Turn whose parts aren't a list |
| inputs.rs:292 | C | a text part whose text `str()` would spell |
| inputs.rs:317 | C | a fill check's malformed result (Python words it) |
| inputs.rs:332 | C | a fill check saying nothing of what is saveable |
| inputs.rs:341 | C | a fill refusal with no words |
| inputs.rs:346 | C | a fill check whose refusals aren't a list |
| inputs.rs:349 | C | no response-set Kind |
| inputs.rs:366 | C | a response-set Kind whose fields don't hold a set (seam.write words it) |
| inputs.rs:369 | C | a Kind's fields this can't read |
| inputs.rs:448 | C | a response set naming no post |
| inputs.rs:459 | C | a post with versions or a deletion on its line (post_root) |
| inputs.rs:470 | C | a post with versions or a deletion on its line (inert_refusal) |
| inputs.rs:481 | C | a response set the record doesn't hold |
| inputs.rs:485 | C | a carried request that isn't an expectation (expectation_state raises) |
| inputs.rs:528 | C | a set's part that isn't a whole number |
| inputs.rs:537 | C | a set whose block state() can't read |
| inputs.rs:549 | C | a because that is neither text nor a whole number |
| inspect.rs:182 | C | a post that isn't there to present |
| inspect.rs:189 | C | a post body this can't read |
| inspect.rs:334 | C | an envelope that isn't an object |
| inspect.rs:345 | C | a held file whose digest this doesn't read |
| inspect.rs:435 | C | a form that isn't an id |
| inspect.rs:447 | C | a question that isn't text |
| ladder_writes.rs:44 | C | a basis shape Python words |
| ladder_writes.rs:49 | C | a basis shape Python words |
| ladder_writes.rs:113 | C | a reference whose repr Python words |
| ladder_writes.rs:148 | C | a basis reference Python refuses |
| ladder_writes.rs:158 | C | a basis reference Python refuses |
| ladder_writes.rs:173 | C | a basis artifact Rust cannot describe |
| ladder_writes.rs:227 | C | standing Python can read but Rust cannot |
| ladder_writes.rs:252 | C | a Brain without the note Kind |
| ladder_writes.rs:255 | C | a Brain whose establishing relation is Python's |
| ladder_writes.rs:259 | C | a Brain whose establishing relation is Python's |
| ladder_writes.rs:307 | C | a reference Python refuses |
| ladder_writes.rs:310 | C | a reference whose repr Python words |
| ladder_writes.rs:325 | C | an expectation Python diagnoses |
| ladder_writes.rs:334 | C | a challenge target Python diagnoses |
| ladder_writes.rs:369 | C | a Brain whose ladder vocabulary Python diagnoses |
| ladder_writes.rs:413 | C | a challenge withdrawal Python diagnoses |
| ladder_writes.rs:447 | C | a challenger whose repr Python words |
| ladder_writes.rs:470 | C | a challenge already withdrawn or set aside |
| ladder_writes.rs:473 | C | a Brain whose ladder vocabulary Python diagnoses |
| ladder_writes.rs:792 | C | an expectation Python diagnoses |
| ladder_writes.rs:806 | C | a material Kind Python words |
| ladder_writes.rs:811 | C | a material Kind or body Python words |
| ladder_writes.rs:872 | C | a contextual outcome Python diagnoses |
| ladder_writes.rs:879 | C | a contextual outcome Python diagnoses |
| ladder_writes.rs:895 | C | a contextual outcome Python diagnoses |
| ladder_writes.rs:901 | C | context links on non-contextual material |
| ladder_writes.rs:906 | C | a required-basis refusal Python words |
| ladder_writes.rs:919 | C | a basis citation Python refuses |
| ladder_writes.rs:927 | C | a contextual outcome Python diagnoses |
| ladder_writes.rs:933 | C | a contextual outcome Python diagnoses |
| ladder_writes.rs:945 | C | a Brain whose ladder vocabulary Python diagnoses |
| ladder_writes.rs:958 | C | a Kind whose declared fields aren't all words |
| ladder_writes.rs:964 | C | a material body Python words |
| ladder_writes.rs:983 | C | a Brain whose ladder vocabulary Python diagnoses |
| ladder_writes.rs:988 | C | a Brain whose ladder vocabulary Python diagnoses |
| ladder_writes.rs:1109 | R | propose_material not admitted by the authority in force |
| ladder_writes.rs:1112 | C | a material Kind Python words |
| ladder_writes.rs:1115 | C | a material Kind the record doesn't define |
| ladder_writes.rs:1160 | C | an adoption target Python diagnoses |
| ladder_writes.rs:1202 | C | a replacement set Python diagnoses |
| ladder_writes.rs:1209 | C | a reference whose repr Python words |
| ladder_writes.rs:1287 | C | a revision shape or evidence Python diagnoses |
| ladder_writes.rs:1290 | C | a revision target Python diagnoses |
| ladder_writes.rs:1298 | C | a revision body Python diagnoses |
| ladder_writes.rs:1301 | C | a revision target Python diagnoses |
| ladder_writes.rs:1304 | C | a revision target Python diagnoses |
| ladder_writes.rs:1307 | C | a revision target Python diagnoses |
| ladder_writes.rs:1312 | C | non-adoptable revision material's exact validation words |
| ladder_writes.rs:1317 | C | a revision predecessor not delivered to this run |
| ladder_writes.rs:1399 | C | a Brain without the Conversation Kind |
| ladder_writes.rs:1402 | C | a Brain whose establishing relation is Python's |
| ladder_writes.rs:1427 | C | an adoption reason Python diagnoses |
| ladder_writes.rs:1431 | C | an adoption reason Python diagnoses |
| ladder_writes.rs:1434 | C | an adoption target Python diagnoses |
| ladder_writes.rs:1437 | C | an adoption target without a Kind |
| ladder_writes.rs:1440 | C | an adoption target whose Kind is no longer defined |
| ladder_writes.rs:1445 | C | non-adoptable material's exact validation words |
| ladder_writes.rs:1448 | C | material that already stands |
| ladder_writes.rs:1452 | C | an adoption scope Python diagnoses |
| ladder_writes.rs:1455 | C | a Brain whose proposal vocabulary Python diagnoses |
| ladder_writes.rs:1458 | C | a Brain whose proposal vocabulary Python diagnoses |
| ladder_writes.rs:1472 | C | material proposed to replace itself |
| ladder_writes.rs:1475 | C | an unheld replacement predecessor |
| ladder_writes.rs:1487 | C | a replacement set Python diagnoses |
| ladder_writes.rs:1490 | C | material proposed to replace itself |
| ladder_writes.rs:1493 | C | an unheld replacement predecessor |
| ladder_writes.rs:1501 | C | a replacement set Python diagnoses |
| ladder_writes.rs:1509 | C | a replacement predecessor not delivered to this run |
| ladder_writes.rs:1513 | C | a Brain whose adoption vocabulary Python diagnoses |
| ladder_writes.rs:1525 | C | an adoption request Conversation Python diagnoses |
| ladder_writes.rs:1528 | C | an adoption request Conversation Python diagnoses |
| ladder_writes.rs:1535 | C | a record with no owner to ask |
| learning.rs:141 | C | a Turn whose body isn't an object |
| learning.rs:149 | C | a part that isn't an object |
| learning.rs:155 | C | a part type `==` reads its own way |
| learning.rs:160 | C | a part whose text isn't text |
| learning.rs:164 | C | parts that aren't a list |
| learning.rs:232 | C | a participant named by something odd |
| learning.rs:522 | C | an act whose `about` isn't a list |
| learning.rs:527 | C | an act naming something odd |
| learning.rs:674 | C | a request in no Conversation (its brief) |
| learning.rs:677 | O | a request nobody carries (its brief) |
| learning.rs:685 | C | an act whose `at` isn't a number |
| learning.rs:697 | C | a Persona that isn't a reference (its brief) |
| learning.rs:703 | C | governed material that isn't a reference (its brief) |
| learning.rs:726 | C | a brief the native composer does not compose (_contested) |
| learning.rs:802 | C | delivery sources this can't read |
| learning.rs:806 | C | a delivery source that isn't an object |
| learning.rs:816 | C | a delivery source field that is null |
| learning.rs:817 | C | a delivery source field that isn't text |
| learning.rs:825 | C | a delivery source id that isn't text |
| learning.rs:906 | C | a claim's summary `str()` would spell |
| learning.rs:915 | C | evidence `str()` would spell |
| learning.rs:919 | C | evidence that isn't a list |
| learning.rs:944 | C | a claim's summary `str()` would spell |
| learning.rs:1020 | C | material `considered` can't rank as Python does |
| learning.rs:1092 | C | delivery sources this can't read |
| learning.rs:1096 | C | a delivery source that isn't an object |
| learning.rs:1103 | C | a delivery record naming neither id nor execution |
| learning.rs:1133 | C | delivery sources this can't read |
| learning.rs:1164 | C | a failure whose runtime evidence isn't an object |
| learning.rs:1171 | C | a failure's evidence `str()` would spell |
| learning.rs:1179 | C | a failure's detail `str()` would spell |
| learning.rs:1210 | C | an evaluation's signal that isn't an object |
| learning.rs:1219 | C | an evaluation's signal named oddly |
| learning.rs:1223 | C | an evaluation's signals that aren't a list |
| learning.rs:1242 | C | a reference that isn't text |
| learning.rs:1245 | C | references that aren't a list |
| learning.rs:1264 | C | an expectation state Python words |
| learning.rs:1430 | C | a value `str()` would spell |
| learning.rs:1464 | C | a claim's summary that isn't text |
| learning.rs:1574 | C | a follow-up naming no request |
| learning.rs:1712 | C | an evaluation's because that isn't text |
| learning.rs:1748 | C | a keyed act this can't read as Python does |
| learning.rs:1810 | C | a request in no Conversation |
| learning.rs:2059 | C | a request the learning hook can't read |
| learning.rs:2065 | C | a run of something that isn't a request |
| learning.rs:2150 | C | a request the learning hook can't read |
| magnet_scope.rs:263 | C | a Magnet definition only Python reads |
| magnet_scope.rs:409 | C | an outside read this can't describe |
| magnet_scope.rs:423 | G | an outside read by a grant naming no participant |
| magnet_scope.rs:546 | C | a collection named by something other than text |
| mars/recovery.rs:905 | C | a shown follow-up that isn't an id |
| mars/recovery.rs:910 | C | shown follow-ups that aren't a list |
| message_context.rs:99 | U | why |
| message_context.rs:246 | C | a Brain without an id |
| message_context.rs:251 | C | a Brain folder this can't resolve |
| message_context.rs:280 | C | an act whose `detail` isn't an object |
| message_context.rs:344 | C | a managed context naming no authored version |
| message_context.rs:347 | C | an authored version the record does not hold |
| message_context.rs:357 | C | parts Python reads |
| message_context.rs:368 | C | the words of a managed request that may not be carried |
| message_context.rs:865 | C | a Perspective event whose detail isn't an object |
| objectref.rs:101 | C | an object part that isn't an object |
| objectref.rs:267 | C | an object part Python reads differently |
| objectref.rs:320 | C | an object address with a part in other digits |
| objectref.rs:348 | C | an object reference whose address was not read ahead |
| objectref.rs:354 | C | an unresolved object with no words |
| objectref.rs:367 | C | an object reading with no post |
| objectref.rs:695 | C | an object reference on an asking Turn whose address was not read ahead |
| objectref.rs:711 | C | an object's artifact that isn't text |
| outcomes.rs:134 | C | an item whose words `str()` would spell |
| outcomes.rs:142 | C | an item `str()` would spell |
| outcomes.rs:166 | C | an argument `list()` would read its own way |
| outcomes.rs:230 | C | an act whose `at` isn't a number |
| outcomes.rs:307 | C | an act whose `at` isn't a number |
| outcomes.rs:489 | C | an activity whose words `str()` would spell |
| outcomes.rs:508 | C | a Persona named by something odd |
| outcomes.rs:517 | C | a Persona name `str()` would spell |
| outcomes.rs:540 | C | governed material named by something odd |
| outcomes.rs:570 | C | an activity whose `who` isn't an object |
| outcomes.rs:601 | C | a refused approval whose reason isn't text |
| outcomes.rs:1013 | U | why |
| outcomes.rs:1181 | C | a Turn's parts Python iterates its own way |
| outcomes.rs:1183 | C | a Turn body that isn't an object |
| outcomes.rs:1194 | C | a Turn part's text `str()` would spell |
| outcomes.rs:1235 | C | an expectation state Python words |
| outcomes.rs:1356 | C | a claim the record does not hold |
| outcomes.rs:1439 | C | an offer the record does not hold |
| outcomes.rs:1476 | G | record_outcome outside a hand-started session |
| outcomes.rs:1497 | G | a grant over a request the record doesn't hold |
| outcomes.rs:1543 | C | a runtime `str()` would spell |
| outcomes.rs:1568 | C | a request in no Conversation |
| outcomes.rs:1592 | C | an owner_wait `str()` would spell |
| outcomes.rs:1614 | C | a reference `str()` would spell |
| outcomes.rs:1747 | C | a `because` `str()` would spell |
| regarding.rs:31 | C | a `regarding` Python iterates its own way |
| resume_intake.rs:71 | R | resume_intake not admitted by the authority in force |
| resume_intake.rs:351 | C | resuming a request with no Turn |
| resume_intake.rs:356 | O | a reply link from nothing |
| resume_intake.rs:359 | C | a reply the record does not hold |
| resume_intake.rs:383 | C | a request whose Turn was deleted, refused in Python's words |
| resume_intake.rs:386 | C | a request with no author |
| resume_intake.rs:394 | C | an unresolved assignment whose reason isn't text |
| resumption/status.rs:184 | C | an act whose `at` isn't a number |
| resumption/status.rs:287 | C | a run end whose terminal isn't text |
| resumption/status.rs:400 | C | a claim's words that aren't text |
| resumption/status.rs:405 | C | a claim's words that aren't text |
| resumption/status.rs:456 | C | pending reasons that aren't a list |
| resumption/status.rs:478 | C | claim evidence that isn't a list |
| resumption/status.rs:570 | C | tool words that aren't text |
| resumption/status.rs:573 | C | tool words whose lower case Python decides |
| resumption/status.rs:613 | C | a call time this can't read |
| resumption/status.rs:614 | C | a call time that isn't a number |
| resumption/status.rs:758 | C | an expectation state this does not word |
| resumption/status.rs:765 | C | a stored value this can't read |
| resumption/status.rs:779 | C | options that have no length |
| resumption/status.rs:805 | C | work naming something that is not a request |
| resumption/status.rs:818 | C | a request whose state this does not word |
| resumption/status.rs:839 | C | a delegation naming something that isn't an id |
| resumption/status.rs:848 | C | a child with no act at all |
| resumption/status.rs:927 | C | a request under the work whose state this does not word |
| resumption/status.rs:984 | C | a continuation whose state this does not word |
| resumption/status.rs:1190 | C | work with no act |
| resumption/status.rs:1462 | C | a carried_under that isn't an id |
| resumption/status.rs:1587 | C | a drain reason that isn't text |
| resumption/status.rs:1644 | C | a pending reason that isn't text |
| resumption/status.rs:2037 | C | a detached report whose result isn't text |
| resumption/status.rs:2113 | C | a recovery reason that isn't text |
| resumption/status.rs:2191 | C | a form that isn't an id |
| resumption/words.rs:63 | C | a value an f-string would spell |
| resumption/words.rs:77 | C | a list that isn't one |
| resumption/words.rs:88 | C | a field that should be text |
| resumption/words.rs:154 | C | no work-resumed act of that id |
| resumption/words.rs:398 | C | a reply target that can't be shown |
| resumption/words.rs:531 | C | a referenced post that can't be shown |
| resumption/words.rs:694 | C | an interpretation with no passage |
| resumption/words.rs:776 | C | an interpretation proposing nothing |
| resumption/words.rs:836 | C | a returned artifact that isn't an id |
| resumption/words.rs:900 | C | no work-resumed act of that id |
| resumption/words.rs:932 | C | a detached report handed over with none |
| resumption/words.rs:935 | C | a detached report with no detail |
| resumption/words.rs:1008 | C | a resumption with no required list |
| resumption.rs:101 | C | a list of ids holding something else |
| resumption.rs:104 | C | ids that aren't a list |
| resumption.rs:350 | C | a detached operation handed over with no report |
| resumption.rs:354 | C | a detached report whose result isn't text |
| resumption.rs:444 | C | work naming something that is not a request |
| resumption.rs:524 | C | a lapse that isn't an object |
| resumption.rs:551 | C | a wait naming its set by something odd |
| resumption.rs:562 | C | a marked-ready whose answers aren't a list |
| resumption.rs:617 | C | a run end whose terminal isn't text |
| resumption.rs:672 | C | a wait on something that isn't an id |
| resumption.rs:850 | C | a detached report naming no operation |
| resumption.rs:860 | C | a detached deadline this can't read |
| resumption.rs:862 | C | a detached deadline Python reads as a number |
| resumption.rs:1074 | C | a claim with no actor |
| resumption.rs:1097 | C | a form named by something that isn't an id |
| resumption.rs:1140 | C | a form named by something that isn't an id |
| resumption.rs:1168 | C | a decision form asked under no request |
| resumption.rs:1177 | C | a question index too large |
| resumption.rs:1179 | C | a question index that isn't a whole number |
| resumption.rs:1218 | C | a decision form closed with no time Python can compare |
| resumption.rs:1280 | C | a decision with no Turn |
| resumption.rs:1284 | O | a reply link from nothing |
| resumption.rs:1287 | C | a reply the record does not hold |
| resumption.rs:1374 | C | a wait naming its set by something odd |
| resumption.rs:1380 | C | an input whose set the record does not hold |
| resumption.rs:1386 | C | own words that aren't text |
| resumption.rs:1393 | C | own words replacing something that isn't an id |
| resumption.rs:1398 | C | own words replacing something odd |
| resumption.rs:1411 | C | a reply to no interpretation |
| resumption.rs:1419 | C | an interpretation of words the set does not hold |
| resumption.rs:1424 | C | an interpretation reply with no outcome |
| resumption.rs:1442 | C | a pending interpretation read against the form's fields |
| resumption.rs:1566 | C | a handed-over report this can't read |
| resumption.rs:1570 | C | handed-over reports that aren't a list |
| resumption.rs:1710 | C | denied actions that aren't a list |
| resumption.rs:1718 | C | a denied action `str()` would spell |
| resumption.rs:1773 | C | a claim by an execution with no run of this work |
| resumption.rs:1786 | C | a claim made after its run ended, which the end reconciles |
| resumption.rs:1863 | C | a delegation naming something that isn't an id |
| resumption.rs:2086 | C | a handed-over report this can't read |
| resumption.rs:2090 | C | handed-over reports that aren't a list |
| resumption.rs:2132 | C | a handed-over input this can't read |
| resumption.rs:2136 | C | handed-over inputs that aren't a list |
| resumption.rs:2341 | C | a claim the record does not hold |
| resumption.rs:2344 | C | a claim about something that is not a request |
| resumption.rs:2539 | C | an answer whose parts Python reads |
| review_writes.rs:52 | C | `lacks` Python iterates in a shape Rust doesn't hold |
| review_writes.rs:153 | C | a pending claim whose run recorded no end |
| review_writes.rs:268 | C | a claim's results that aren't a list |
| session_grant.rs:335 | G | a Participant this can't read |
| session_grant.rs:363 | G | a renamed Participant this can't present |
| session_grant.rs:373 | G | a Participant with no text alias |
| session_grant.rs:396 | G | an act whose `about` isn't text |
| session_grant.rs:399 | G | an act whose `about` isn't a list |
| session_grant.rs:435 | G | a reference to an act that isn't there |
| session_grant.rs:464 | G | an act this can't read |
| session_grant.rs:500 | G | an assignment whose `at` isn't a number |
| session_grant.rs:519 | G | a default that is not an entry |
| session_grant.rs:526 | G | a default not created for CLI sessions |
| session_grant.rs:529 | G | a default that has acted outside its sessions |
| session_grant.rs:532 | G | a default with a runtime declared |
| session_grant.rs:535 | G | a default with a designation |
| session_grant.rs:538 | G | a default carrying somebody else's work |
| session_grant.rs:563 | G | a Participant alias outside ASCII |
| session_grant.rs:575 | G | a former default Participant alias |
| session_grant.rs:578 | G | a Brain without the Participant Kind |
| session_grant.rs:618 | G | the owner's Participant as a default |
| session_grant.rs:624 | G | an alias the owner must rename |
| session_grant.rs:648 | G | a renewal Python refuses |
| session_grant.rs:660 | G | a hostname this can't read |
| session_grant.rs:705 | U | why |
| session_work.rs:240 | G | a version line with a superseded link (history's own walk) |
| session_work.rs:264 | G | record_request outside a hand-started session |
| session_work.rs:305 | G | an authorization naming no request |
| session_work.rs:308 | G | an authorization source this can't word |
| session_work.rs:374 | G | a follow-up depth too large to hold |
| session_work.rs:480 | G | an act whose `at` isn't a number |
| session_work.rs:509 | G | a carrier that isn't a reference |
| session_work.rs:543 | G | a revocation naming something odd |
| session_work.rs:608 | G | `under` granted on a request the record doesn't hold |
| session_work.rs:636 | G | a decision asked of something odd |
| session_work.rs:646 | G | an act whose `detail` isn't an object |
| session_work.rs:661 | G | a resolution whose selections aren't an object |
| session_work.rs:711 | G | an offer whose findings aren't a list |
| session_work.rs:719 | G | an offer naming no decision |
| session_work.rs:748 | G | a pursuit naming something odd |
| session_work.rs:782 | G | governed material that isn't a list |
| session_work.rs:845 | G | take_up outside a hand-started session |
| session_work.rs:872 | G | a question of a decision form (asked_on) |
| session_work.rs:875 | G | a request on no Turn |
| session_work.rs:923 | G | an argument `str()` would spell |
| source_write.rs:308 | C | a refusal body that can't be read back |
| summon_participant.rs:53 | R | summon_participant not admitted by the authority in force |
| summon_participant.rs:87 | C | an alias Python diagnoses |
| summon_participant.rs:102 | C | a reserved participant Python diagnoses |
| summon_participant.rs:105 | C | an alias problem Python diagnoses |
| summon_participant.rs:128 | G | a non-session grant with no Conversation |
| summon_participant.rs:190 | C | a Participant about value Python diagnoses |
| summon_participant.rs:193 | C | a Brain without the Participant Kind |
| thread_placement.rs:39 | C | a record reference that isn't text |
| thread_placement.rs:49 | C | lineage that isn't an object |
| thread_placement.rs:80 | C | an act whose `at` isn't a number |
| thread_placement.rs:150 | C | lineage refs that aren't a list |
| thread_placement.rs:316 | C | addressees that aren't a list |
| thread_placement.rs:471 | C | an act whose `about` isn't a list |
| thread_placement.rs:476 | C | a delegation about something that isn't an id |
| thread_placement.rs:637 | C | a basis shape Python words |
| turns.rs:237 | C | a definition this can't read |
| turns.rs:270 | C | a relation the record doesn't define |
| turns.rs:371 | C | an act's detail that isn't an object |
| turns.rs:415 | C | a because that isn't text |
| turns.rs:460 | C | a later version of a Conversation |
| turns.rs:600 | C | a part that isn't plain text |
| turns.rs:605 | C | no contribution Kind |
| turns.rs:612 | C | a Kind whose fields don't hold a Turn |
| turns.rs:616 | C | a Kind's fields this can't read |
| turns.rs:679 | C | a Topic of the request that isn't of this Conversation |
| turns.rs:706 | C | a Topic of another Conversation, whose home Python asks first |
| turns.rs:732 | C | a follow-up the record does not hold |
| turns.rs:803 | C | an outcome result `str()` would spell |
| turns.rs:806 | C | an outcome result outside ASCII |
| turns.rs:847 | C | an outcome that isn't an object |
| turns.rs:862 | C | an outcome's extra words `str()` would spell |
| turns.rs:867 | C | an outcome's extra words `str()` would spell |
| turns.rs:904 | C | an outcome's words `str()` would spell |
| turns.rs:916 | C | evidence `str()` would spell |
| turns.rs:920 | C | evidence that isn't a list |
| turns.rs:1033 | C | an outcome block's result this can't read |
| turns.rs:1104 | C | a claim's `because` or `result_kind` that isn't text |
| turns.rs:1352 | C | a follow-up depth too large to hold |
| turns.rs:1385 | C | an act whose `detail` isn't an object |
| turns.rs:1431 | C | a follow-up whose request isn't an id |
| turns.rs:1508 | G | a grant naming no participant |
| turns.rs:1596 | G | a grant naming no Conversation |
| turns.rs:1688 | C | an authority naming an operation that isn't text |
| turns.rs:1699 | C | an authority whose operations aren't a list |
| turns.rs:1705 | C | an authority source that isn't text |
| turns.rs:1774 | C | a native start whose request is not an expectation |
| turns.rs:1787 | C | an authority origin that isn't text |
| turns.rs:1859 | R | open_conversation not admitted by the authority in force |
| turns.rs:1863 | C | a Conversation name Python diagnoses |
| turns.rs:1867 | C | a blank Conversation name Python diagnoses |
| turns.rs:1872 | C | a Conversation about value Python diagnoses |
| turns.rs:1875 | C | a Brain without the Conversation Kind |
| turns.rs:1908 | R | open_topic not admitted by the authority in force |
| turns.rs:1916 | G | a session Topic with no Conversation |
| turns.rs:1922 | G | a Conversation this session did not open |
| turns.rs:1927 | C | a carried Topic with no Conversation |
| turns.rs:1932 | C | a Topic destination Python diagnoses |
| turns.rs:1935 | C | a Topic destination Python diagnoses |
| turns.rs:1938 | C | a Topic name Python diagnoses |
| turns.rs:1942 | C | a blank Topic name Python diagnoses |
| turns.rs:1947 | C | a Topic about value Python diagnoses |
| turns.rs:1950 | C | a Brain without the Topic Kind |
| turns.rs:1993 | R | respond, not admitted by the authority in force |
| turns.rs:2048 | C | a run identity in no Conversation |
| turns.rs:2084 | C | parts that aren't a list |
| turns.rs:2107 | C | a part that isn't an object |
| turns.rs:2115 | C | a part naming something `str()` spells |
| turns.rs:2118 | C | a part naming no type |
| turns.rs:2123 | C | a text part whose text isn't text |
| turns.rs:2129 | C | a Turn reference naming nothing |
| turns.rs:2135 | C | parts that are an empty list |
| turns.rs:2205 | C | a cited Turn that is deleted or not material (inert_refusal) |
| turns.rs:2220 | C | a result `str()` would spell |
| turns.rs:2224 | C | results that aren't a list |
| turns.rs:2228 | C | a result that is deleted, or is not held material (inert_refusal) |
| turns.rs:2248 | C | an object refusal without words |
| turns.rs:2277 | C | an anchor refusal without words |
| turns.rs:2287 | C | a reply whose written choices only Python reads (prose_decisions) |
| turns.rs:2521 | C | not a Turn op this answers |
| versions.rs:95 | C | an entry body this can't read |
| versions.rs:376 | C | a Kind the record doesn't define |
| versions.rs:409 | C | a relation the record doesn't define |
| versions.rs:506 | C | no lineage for Turn |
| versions.rs:511 | C | unreadable deletion body |
| versions.rs:532 | C | unreadable version body |
| versions.rs:614 | C | editing something other than a Turn |
| versions.rs:642 | C | no lineage for Turn |
| versions.rs:645 | O | empty lineage for Turn |
| versions.rs:649 | C | unreadable head body |
| versions.rs:654 | C | head parts not a list |
| versions.rs:666 | C | addressed_to not a list |
| waits.rs:42 | C | a wait on something that isn't an id |
| work_api.rs:269 | C | a met time this can't read |
| work_api.rs:272 | C | a met time that isn't text |
| work_api.rs:299 | C | an activity time this can't read |
| work_api.rs:301 | C | an activity time that isn't text |
| work_api.rs:335 | C | an obligation Python words |
| work_api.rs:349 | C | a trunk with no item kept |
| work_api.rs:352 | C | a run no end names, in a model that observes no runs |
| work_api.rs:368 | C | an item Python words |
| work_api.rs:400 | C | an item in no group this knows |
| work_api.rs:408 | C | an item at a stage this doesn't know |
| work_api.rs:491 | C | a result index with no groups |
| work_api.rs:503 | C | a result group with no items |
| work_api.rs:515 | C | a result group that isn't an object |
| work_api.rs:567 | C | a held file this can't stat |
| work_api.rs:582 | C | a held file this can't read |
| work_api.rs:604 | C | an admission body that isn't an object |
| work_api.rs:616 | C | an envelope that isn't an object |
| work_api.rs:621 | C | a held admission whose digest this doesn't read |
| work_api.rs:635 | C | a purged file (its bytes_remain is Python's) |
| work_api.rs:657 | C | a page with no groups |
| work_api.rs:662 | C | a page group with no items |
| work_api.rs:668 | C | a result with no ref |
| work_api.rs:687 | C | a result with no ref |
| work_api.rs:738 | C | an item that isn't an object |
| work_api.rs:766 | C | a detail that isn't an object |
| work_api.rs:769 | C | a detail with no result index |
| work_items/drawer.rs:127 | C | an option label that isn't text |
| work_items/drawer.rs:133 | C | an option that isn't text |
| work_items/drawer.rs:138 | C | options that aren't a list |
| work_items/drawer.rs:220 | C | a decision under the work whose state this does not word |
| work_items/drawer.rs:224 | C | a question that isn't text |
| work_items/drawer.rs:236 | C | options this can't read |
| work_items/drawer.rs:272 | C | a result text that isn't text |
| work_items/kept.rs:207 | C | an act about something that isn't an id |
| work_items/kept.rs:267 | C | a trunk the record doesn't hold |
| work_items/kept.rs:401 | C | a trunk the record doesn't hold |
| work_items/project.rs:385 | C | a detached report naming no operation |
| work_items/project.rs:394 | C | a deadline this can't read |
| work_items/project.rs:401 | C | a deadline Python reads as a number |
| work_items/project.rs:407 | C | an armed helper missing what it is |
| work_items/project.rs:420 | C | a detached report whose result isn't text |
| work_items/project.rs:576 | C | the pick-ups and carried completions aren't read here |
| work_items/project.rs:649 | C | a decision under the work whose state this does not word |
| work_items/project.rs:795 | C | a child whose carrier this does not word |
| work_items/project.rs:1029 | C | a Turn body this can't read |
| work_items/project.rs:1042 | C | a Persona name that isn't text |
| work_items/results.rs:55 | C | a reply Turn that isn't an id |
| work_items/results.rs:125 | C | a delegation of something that isn't an id |
| work_items/results.rs:141 | C | a follow-up request that isn't an id |
| work_items/results.rs:308 | C | returned artifacts that aren't a list |
| work_items/results.rs:365 | C | Turn parts that aren't a list |
| work_items/results.rs:418 | C | claimed results that aren't a list |
| work_items/workflow.rs:60 | C | a reference that isn't an id |
| work_items/workflow.rs:64 | C | references that aren't a list |
| work_items/workflow.rs:75 | C | an act whose `at` isn't a number |
| work_items/workflow.rs:108 | C | a request the record doesn't hold |
| work_items/workflow.rs:134 | C | a workflow change that isn't an object |
| work_items/workflow.rs:206 | C | governing material this does not word |
| work_items/workflow.rs:280 | C | a Discipline reference that isn't an id |
| work_items/workflow.rs:327 | C | a Persona that isn't an id |
| work_items/workflow.rs:371 | C | an activity label that isn't text |
| work_items/workflow.rs:388 | C | an activity key that isn't text |
| work_items/workflow.rs:409 | C | an activity's `who` that isn't an object |
| work_items/workflow.rs:429 | C | disciplines that aren't a list |
| work_items/workflow.rs:466 | C | a question that isn't text |
| work_items/workflow.rs:469 | C | a Turn body this can't read |
| work_items/workflow.rs:488 | C | decisions that aren't a list |
| work_items.rs:224 | C | words that aren't text |
| work_items.rs:241 | C | a Conversation's Turns this can't read |
| work_items.rs:327 | C | a Turn body this can't read |
| work_items.rs:380 | C | not a request |
| work_routing.rs:54 | C | a value Rust can't quote as Python does |
| work_routing.rs:455 | C | a routing record that isn't an object |
| work_routing.rs:528 | U | why |
| work_routing.rs:638 | U | why |
| work_routing.rs:737 | C | a Persona whose name isn't text |
| work_stage.rs:50 | C | a recorded commit that isn't text |
| work_stage.rs:398 | C | an act whose `detail` isn't an object |
| work_stage.rs:629 | C | a repository that isn't text |
| work_stage.rs:728 | C | an integration target that isn't text |
| work_stage.rs:782 | C | every open tip superseded (Python's max() of nothing) |
| work_stage.rs:799 | C | the commit this server runs isn't known here |
| work_stage.rs:832 | C | a reviewed commit that isn't text |
| work_stage.rs:1157 | C | a verdict that isn't text |
| work_stage.rs:1175 | C | a review's lacks that aren't text |
| work_stage.rs:1181 | C | a review's lacks that aren't a list |
| workspace_objects.rs:832 | C | a read carrying an op_key |
| workspace_objects.rs:835 | R | workspace_objects not admitted by the authority in force |
| workspace_objects.rs:869 | C | a saved workspace Python has to read |
| workspace_objects.rs:902 | C | a selection that isn't a list of digests |
| workspace_objects.rs:908 | C | a selection larger than a workspace |
| workspace_objects.rs:912 | C | a selection that isn't a list of digests |
