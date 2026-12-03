# Contract: the route table

Code: `crates/mentis-server/src/route_table.rs`, with its tests. For P1.2, P1.3, and any later release that moves a route.

## Format

A UTF-8 JSON file. The launcher names it with `--route-table`. With none, the front uses the table built into the binary, `crates/mentis-server/route-table.default.json`, and never re-reads.

```json
{
  "format": 1,
  "routes": [
    {"id": "pulse",  "method": "GET", "path": "/api/pulse",    "owner": "rust"},
    {"id": "api",    "method": "GET", "path": "/api/*",        "owner": "python"},
    {"id": "fluid",  "method": "GET", "path": "/fluid/api/*",  "owner": "python"},
    {"id": "static", "method": "GET", "path": "*",             "owner": "rust"}
  ]
}
```

| Field | Rule |
|---|---|
| `id` | Unique. For `rust` it is the handler's name in `mentis_server::HANDLERS`. Logs name the rule by it |
| `method` | `GET`, `POST`, `OPTIONS`, or `*` |
| `path` | Exact `/api/pulse`; one-segment `/fluid/api/posts/{}/anchors`; prefix `/fluid/api/*`; or `*` |
| `owner` | `rust`, `python`, or `unavailable`. The last is for a deliberately omitted optional capability and answers a non-retryable `503` with `kind: CapabilityUnavailable`, naming the rule id as the capability |
| `python_handler` | Optional, default true. Set to `false` when Python's handler is retired, and `python` is then refused |

Unknown fields are refused, so a typo can't silently change nothing.

## Deciding

1. **Unknown means forwarded.** A request no rule matches goes to Python.
2. **The raw path, as sent, before `?`.** Nothing is decoded, trimmed or collapsed. An odd spelling of an owned route (`/api/pulse/`, `/api/%70ulse`, `/api/pulse;x`, `//api/pulse`) matches no `rust` rule and gets Python's answer. Python's own parsing decides what those mean, so the front never reinterprets them.
3. **Most specific wins, whatever order the file is in:** exact, then the most literal segments, then the longest prefix, then `*`. At one path, a rule naming the method beats `*`. Two rules with the same method and path are refused.
4. **`rust` may still forward.** A handler that meets a case it doesn't own returns `OpError::NotOwned` or its equivalent, and the request goes to Python unchanged. That is how `resolve` moves kind by kind.
5. **Python gone:** a request for a `rust` rule is answered. A forwarded one gets 503 with the reason.
6. **Optional host absent:** the self-contained package uses `route-table.no-python.json`. Its still-unported `/api/*` and `/fluid/api/*` routes are `unavailable`, so they never attempt a dead upstream and never imply the core crashed. Development's default table remains Python-compatible.

**A Magnet's activation (`docs/magnets/M1-contract.md`, "Manual activation"), in the built-in table:** `{"id": "magnet-activate", "method": "POST", "path": "/fluid/api/magnets/{}/activate", "owner": "rust"}`, listed in `handlers::WATCHES_ITS_CLIENT`. It is the front's first `rust` POST beside `/api/worker`, so it has a door of its own. By rule 2 the trailing-slash spelling matches no `rust` rule and goes to Python, which answers it as it answers the path itself on Python alone, and records nothing. Rolling the rule back gives the same answer on the exact path.

`/private/*` is decided before the table and is never in it (`contracts/launcher.md`). `static` must be written with the `/api/*` and `/fluid/api/*` rules above, because Python serves every other GET as a file or `index.html` (`web/__init__.py:6471`), and an unknown `/api/x` has to reach Python's own 404.

## Re-reading

- **Every second** (`REREAD_EVERY`), on a blocking thread, the front calls `LiveRouteTable::reread`, which compares the file's bytes to those last seen.
- **Changed and good:** in force from the next request. A request already started keeps the table it started with. Logged with the file's digest.
- **Changed and bad** (unreadable, malformed, wrong format, a rule refused): the table in force stays in force. Logged once per version of the file, naming the rule. A half-written file can't do harm, but write it to a temporary name and rename it anyway.
- **At start,** a bad file is a refusal to start: exit 3, in words.
- **Checked against this binary:** a `rust` rule naming a handler this build lacks is refused. So is the whole file, not only that rule, because a file half taken is a table nobody wrote.

**A route's rollback** is one edit to this file, with no restart and no runs lost, and it works until that route's Python handler is retired. Row J5 in `R1-acceptance.md` tests it, allowing 2 s for the change to take effect.

## What the front does for a forwarded request (P1.2)

- **The Host header, path and query go on byte for byte.** Python's own Host check and grant checks still run behind the front.
- **Inbound `X-Mentis-Peer` and `X-Mentis-Boot-Secret` are stripped,** then the real peer and the secret are added (`contracts/launcher.md`).
- **Bodies stream in both directions.** The export ZIP and a 200 MB upload must not be buffered (`R1-acceptance.md`, Streaming).
- **A client that leaves ends Python's request at once.** For a request with no body, the client's side is watched while Python works; its end (or a reset) drops the connection to Python then, not when the answer fails to write. Bytes the client sends ahead (a next request) count as still there. A half-close reads as leaving, as it does for the routes that watch their client.

## Forwarded reads (2026-11-25)

Code: `front/flights.rs`. Tests: `tests/forwarded_reads.rs`.

**Why.** A `rust` route forwards a case it can't answer. Until M0 that was most often because the live snapshot was stale (`contracts/live-snapshot.md`); since M0 a stale snapshot forwards nothing, and since 2026-11-29 nothing forwards for being slow ("Forwards, by class", below): what forwards is a form Rust has not ported, input Python might read differently, or a record Rust can't read. Until then a read still out of time after `READ_PATIENCE` forwarded too, which happens when Python is slow as well, so every client polling a view used to send Python its heaviest reads exactly when it had least to spare: on 2026-11-25, with Python overloaded, 642 of 669 `turns` reads forwarded, p95 52 s, and `conversation-fields` forwards had p95 210 s.

Only these forwards change: a `GET` that a `rust` route's handler returned as not owned. A request the table gives to Python, and every write, is forwarded as above, unchanged.

- **Identical reads in flight share one request.** A read joins one already on its way to Python when its request line (target and HTTP version), peer and headers are the same, credentials included, ignoring only headers Python doesn't answer by (`Connection`, `Keep-Alive`, `Priority`, `Referer`, `Cache-Control`, `Pragma`, `DNT`, `Sec-Fetch-*`, `Sec-CH-*`). Each gets Python's whole answer as Python sent it. A read with a body, `Content-Length` or `Transfer-Encoding` at all, `Expect`, or a worker grant (`X-Mentis-Worker`) is never shared.
- **Never an answer older than the read's own writes.** A read joins only if no request other than a `GET` or `HEAD` was in hand at any moment since the shared one was sent. So a read made after any write has been answered (the client's own, or anyone's through this front) gets an answer asked for after that write, as it would without sharing. Writes, authority checks and grants are never shared or held.
  **Limit: the fence sees only requests that pass through this front.** A change made any other way is invisible to it: for example an owner session revoked by rewriting the credential file (`owner_auth`'s command line) rather than through the front, or a write Python makes on its own. A read made after such a change may still join a read sent before it, with the same credentials. The window is only that shared read's time in flight (at most `SHARED_READ_GIVE_UP`), and the answer is one Python gave to an identical request sent within it: the same as if this read had been sent at that moment. Nothing is kept past it.
- **Not a cache.** Nothing is kept once it is answered: the next read asks Python again.
- **At most `MOST_FORWARDED_READS` (4) at once.** A read that can't be shared waits up to `WAIT_FOR_A_PLACE` (3 s) for a place. With none, nothing is sent, and it is answered `503` with `Retry-After: 2` and `{"error": "Mentis is busy: ...", "kind": "Busy"}`, the `kind` Fluid's Magnet answers already use for "nothing was done, ask again". Its time is filed as `<route>:busy`.
- **A client leaving.** A read's client that leaves lets its share go. The request to Python ends only when the last read waiting for it has gone, and at once then.
- **A shared read is given up after `SHARED_READ_GIVE_UP` (120 s)** from taking its place, and every request waiting for it is answered as Python gone (the front's 503, `Python-reached` words). So a Python that never answers can't hold the places, even when its waiters can no longer be watched for leaving (a client that has sent its next request ahead).
- **What can't be shared** (an answer not framed by `Content-Length`, a 1xx, a head over 1 MiB, or a body over 32 MiB) **goes to the request that asked for it**: the front hands it Python's connection and what has come so far, and it relays the rest as any forward does, without asking again. Only the requests that joined it ask Python for their own.
- **Freshness is unchanged.** These reads forward for the same reasons as before, and the pulse still says stale or unavailable as it did. Sharing changes only how many requests Python gets for them.

## Forwards, by class (owner, 2026-11-29)

Code: `src/pressure.rs`, `front/forwards.rs`, `front/lanes.rs` (read patience). Tests: `tests/no_latency_fallback.rs`, and the unit tests beside each.

**A slow Rust read never hands its work to Python.** Forwarding it shifts the queue onto Python's one interpreter and cascades: TEST's step-6 load run on a busy machine, at 16 agents, forwarded 892 requests instead of 542, Python's CPU went from 54% to 167%, agent p95 from 3.2 s to 14.3 s and UI p95 from 0.37 s to 4.2 s, and 7% of agent calls failed. So a request Rust owns goes to Python for one of two reasons only, and the types that carry the reason (`forwards::Class`, `handlers::Reply`, `worker_reads::Read`) have no third:

- **compatibility** (`Reply::NotOwned`, `Read::NotOwned`, a door's case): Rust can't give Python's exact answer to this case yet;
- **availability** (`Reply::Unavailable`, `Read::Unavailable`, a door's fence or writer reason): Rust can't read the Brain, reach the writer, or confirm the fence for it.

**Under pressure, a Rust-owned read waits on Rust, then says it is busy.** A full pool, a deadline or the scope's limit passing, or SQLite's lock wait (`pressure::under_pressure`) is tried again, each attempt a whole read on a fresh scope with the 2 s scope limit never raised: at most three attempts that ran out of time (one whose thread ran for under a quarter of its wall time was starved by the machine, not slow, and is not counted: `pressure::STARVED_SHARE`), never one that wouldn't fit, all within the asking lane's **read patience** (interactive 8 s, agent 25 s inside the worker's 30 s, background 10 s, external 8 s; `--lanes read.<lane>=<seconds>`). Then it is answered `503`, `Retry-After: 2`, `{"error": "Mentis is busy: the record could not answer this read in time, so nothing was done. Ask again shortly.", "kind": "Busy"}`: Python's own busy shape, which every client already retries. Nothing partial is ever answered. A write the writer can't take before it commits (queue full, writer lock held, its wait out) is answered busy the same way, with "nothing was done"; a write is still never forwarded after Rust commits it. Lanes stay as M1 has them, and the record's pools are per class, so agents (the `Agent` pool, through the door) can't take the person's (`Foreground`).

**Logged.** Every forward of a Rust-owned request is filed in the latency log as `<route>:forward:compat:<reason>` or `<route>:forward:availability:<reason>` (a handler's reason is `case` or `record`; a door's is its own words), and every busy answer as `<route>:busy:rust:<lane>`, or `:busy:rust:<reason>` at a door. `Shared::forwards()` counts both classes, and busy answers per lane. The load harness's `front_delta` groups by `:forwarded`, so it needs `:forward:` as well (`tools/load/run_load.py`, branch `load-harness`).

### Every path, classified (2026-11-29)

| # | Where | Reason | Class | Now | Goes in |
|---|---|---|---|---|---|
| C1 | every handler | a query or path segment Python decodes itself (`Query::parse`, `plain_id`, `ids_named`, an `int` Python reads) | compatibility | forwards | each route's port (M5 for the views) |
| C2 | handlers, through ops | `OpError::NotOwned`: a form not ported (a window around a Turn or Topic it hasn't, a thread or ids read under a Topic, `find` on a Brain with a source declared), erased content Python presents, a value whose `repr` isn't plain | compatibility | forwards | M5 (conversations, find on FTS5), M6 (sources) |
| C3 | `turn-view`, the conversation window | `NotFound`, which Python words | compatibility | forwards | M5 |
| C4 | `static` | a path or type it can't be sure of; a file it can't read mid-build (Windows path cases) | compatibility | forwards | M7 |
| C5 | `magnet-read`, `magnet-activate` | a definition malformed or of a later schema, an odd id | compatibility | forwards | M6 |
| C6 | `working`, `activity` | a drain in progress, which Python words | compatibility | forwards | M4 (the drain becomes the front's) |
| C7 | agent door | framing, body not whole, host, no grant, content type, json, op, args, corpus, transient scope, repr, `not owned` (`worker_reads`' cases), `a session's grant`, `no identity mirrored`, `no participant`, `a write with no op_key`, `arguments pyjson can't hold`, `a scope whose reach is Python's`, `a render bundle Python words` | compatibility | forwards | M3 (worker ops, family by family) |
| C8 | agent door, the grant mirror | `not held`, `behind`, `lease`, `unknown token`: the mirror can't speak for this grant, and Python holds the authority | compatibility | forwards | M3 end (authority at the door) |
| C9 | agent and session doors | `the write job forwarded`: the job's own refusal, rolled back, nothing written | compatibility | forwards | M3 (each write family) |
| C10 | session door | its first refusals, body not whole, a body it doesn't read | compatibility | forwards | M3 end |
| A1 | R4.1 routes, lists, working (`r41::failed`) | the record can't be read (a `RecordError` other than pressure) | availability | forwards | M7 (no Python to ask) |
| A2 | `/api/references`; `worker_reads`, `object_worker_reads` | the same: `record unreadable` | availability | forwards | M3 end |
| A3 | agent and session doors | `no writer` (the writer won't open), `the writer did not take it` (closed, SQLite), `the write job panicked` | availability | forwards | M7 |
| A4 | agent door, the tail's fence | `claim unreadable`, `claim busy`, `serve lock unreadable`, `serve lock held exclusive`, `owner lock unreadable`, `owner lock released`, `another claim`, `watch ended` | availability | forwards | M7 (one process) |
| A5 | `working`, `activity` | no dispatcher has said whether it is draining | availability | forwards | M4 |
| L1 | R4.1 routes, lists, working (`r41::read`, `failed`) | pool busy, or out of time after `READ_PATIENCE` with one retry for time | latency | **removed:** the lane's patience, then busy | -- |
| L2 | R4.2 views (`views::failed`) | busy or `ScopeExpired` after the patience | latency | **removed:** busy | -- |
| L3 | `worker_reads` (six ops) | every op's `Busy` and `ScopeExpired` forwarded at once, with no patience | latency | **removed:** the agent lane's patience, then busy | -- |
| L4 | `object_worker_reads` (`find`, `check_rendering`) | every failed read forwarded at once | latency | **removed:** as L3 | -- |
| L5 | `/api/references` | any failed `resolve` or `find` forwarded | latency | **removed:** busy; a record error is A2 | -- |
| L6 | agent door writes (leases, artifacts, Turns) | before commit, the writer's queue full, its lock held or the wait out: forwarded | resource | **removed:** busy, "nothing was done" | -- |
| L7 | session door | the same, for a session grant | resource | **removed:** busy | -- |

10 compatibility, 5 availability, 7 latency or resource (all removed). Not forwards, and unchanged: a stale overlay forwards nothing since M0 and M1 (tolerant, and marked); a lane with no place in Python's hands is busy (M1). The pulse, names, topics, post window and Magnet reads now spend the asking lane's bounded read patience too, retrying each whole read on a fresh scope, then use the front's `503` with `Retry-After` and `kind: Busy`; they never forward. Fluid object reads outside the post window still answer a busy record `503` at once through `query::from_error` (no patience yet, never forwarded). Routes the table gives to Python (`api`, `fluid-api` and the rest) aren't fallbacks: they go when their family moves.

## Warning for P1.2: framing is Python's answer, not the library's

`R1-acceptance.md`'s framing cases compare status, named headers and body against Python. Python's refusals are its own JSON and close the connection (`web/__init__.py:6276-6295`, `parse_request` from `:6323`). HTTP libraries reject some of the same requests before your code runs, with their own response: `Transfer-Encoding : chunked` is one such case. So check this before choosing a library, and record the choice and why.

Three more facts the contract cases depend on:

| Case | Python's answer | Where |
|---|---|---|
| A refused Host | **421**, not 403 | `web/__init__.py:6411` |
| HEAD, PUT, DELETE, any method with no `do_` method | 501 from `http.server`'s default error page | `:6432-6491` defines only OPTIONS, GET, POST |
| A grant on another route | 403, **in that door's own wording:** `_api` (`:6876`), Fluid GET (`fluid/__init__.py:362`), Fluid POST (`fluid/commands.py:1195`), and the artifact, picture and export doors (`:6580`, `:6620`, `:6673`, `:6700`, `:6729`) | An owned route takes the wording of the door it replaced: for R1, `_api` for pulse, Fluid GET for topics and names |

`_missing_client` lets a request presenting a grant through (`:6422`), so a grant reaches the grant refusal rather than a missing-header refusal. The order is Host, client header, grant.
