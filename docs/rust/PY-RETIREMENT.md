# Python compatibility retirement (lane pyretire, 2026-12-04)

Owner direction 2026-12-01 item 1 and 2026-12-04 07:05 item C. A **compatibility path** is retired once
(a) no-Python acceptance holds at the head and (b) the TEST forward counter for that path is zero. A path whose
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

## Obsolete paths

| Path | Evidence nothing reaches it | Decision |
|---|---|---|
| Quick Ask `transient-read` scope (`door.rs` "transient scope", `artifacts.rs` transient banner, `worker.TRANSIENT_SCOPE`) | Quick Ask (`Foundation.answer_once`) removed in `9ec81cff`; no native grant writer mints it (`front/native_grants.rs`, `session_grant.rs`); Python's scopes come from `authority._shape` and no caller sets `transient-read`. Door counter 0. | Door forward **retired** (above). The scope itself stays defined: it is in `mentis-rules`' permitted matrix, Python's `worker.py` and parity tests on both sides; removing it is Python cleanup outside this lane's scope. |

## Findings (not retired; for the coordinator)

- **F1 `an organising op the minted grant lacks` is a core dependency, not compatibility.** The door forwards an
  organising op the minted grant lacks so Python's `_authority_now` can admit it under authority the owner widened
  since the grant was minted. In the no-Python table this is a 422: work the owner authorised is refused. The door
  already reads the authority in force natively for `turns::admits_in_job` ops (`authority_now`); the same read
  should admit these. Kept forwarding until that is native.
- **F2 three read failures are classed compatibility.** `the authority in force could not be read`, `the objects a
  reply references could not be read`, `the Source step panicked` are the core failing to read, i.e. availability;
  in the no-Python table they answer 422 `UnsupportedShape` instead of the retryable 503 availability gives. Not
  retired; `forwards::AVAILABILITY` should name them.
- **F3 the release route table lags the binary's default on this line.** `tools/release_modernize/route-table.json`
  (104 routes) is not the default (196) plus the owner pages, so
  `tests/test_owner_auth.py::test_the_release_route_table_is_the_binary_default_plus_the_login_page` fails at
  3b0f3f52. A Python-attached release of this line would route 92 native routes to Python and would not carry any
  retirement made in the default table. Corrected here (separate commit).
- **F4 the agent door's `host` reason should be answered natively.** `door::asked` forwards a disallowed Host for
  Python's 421; the front's own doors already answer exactly that (`answers::refused_host`). In the no-Python table it
  is a 422 today. Answering it with `refused_host` in the door would retire it correctly in both tables.
