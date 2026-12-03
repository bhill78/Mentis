# Working on Mentis (for agents and developers)

Read README.md first: it says what Mentis, MARS, Git and the future Fluid applications
each own. This file is how to work here without breaking those boundaries.

## Boundaries that must hold

- **Mentis never runs agents itself.** All agent execution goes through
  `mentis.execution` to MARS over ACP. Do not add runtime adapters, process
  supervision, watchdogs, wake checks, recovery heuristics or retry loops to Mentis:
  that machinery is what Mark IV accumulated and this repository deliberately left
  behind. If an agent misbehaves, the fix belongs in MARS or in the request, not in a
  Mentis-side handler. Three bounded mechanisms are approved (owner, O7, 2026-11-10;
  the third in round 4) and are not exceptions to this rule; see "Background work"
  below for what makes them acceptable and what remains prohibited.
- **A finished run is not finished work.** `RunResult` reports how a session ended.
  Whether work remains is decided from the record (the request, its stage, what was
  returned). Unfinished work is continued by addressing it to an agent again
  (re-addressing, `continues`, `delegate`), with the recorded context.
- **Authority goes through one door.** Every agent operation is checked by
  `/api/worker` against a grant, using `mentis.worker.permitted`. Add a capability by
  adding an operation there, never by a side route. Reads stay reads. During the Rust
  migration it is still one door, with two implementations (below).
- **The record is append-only.** Never rewrite or delete entries; Brain format, record
  ids and relationships must stay readable by Mark IV and by this build.
  **One sanctioned exception** (owner decision 2026-11-13, permanent deletion with
  epistemic preservation; schema `0002-erasure`): *attested erasure*. Only
  `mentis.conversation.erasure.delete` -- the owner permanently deleting a Conversation
  that is in Trash -- and its `reapply` (the owner re-applying, on a Brain restored from an
  earlier backup, a deletion the deletion ledger lists) may, in one transaction with its `conversation-deleted` act and one
  `erasure` row per changed row, replace exactly these content columns with the marker
  `{"erased":"<deletion act id>"}`: `entry.body`, `operational.detail` (with
  `operational.because` set to NULL) and `delivery.material`. Nothing else: no other
  column, no other table, no row deleted, no row erased twice. The triggers refuse every
  other UPDATE and every DELETE, and `verify_chain` (Python and Rust) accepts an erased
  row only as attested. Do not add another writer of erasure, and do not widen the
  erasable columns, without an owner decision.
- **Git belongs to the work.** Mentis does not manage worktrees, park branches, clean
  residue or make commits on anyone's behalf. Use ordinary Git.
- **Applications use the HTTP API.** Shared behaviour goes in `mentis/`, not in an app.

## Background work: what is approved and what is not

Approved by the owner (O7; the third in round 4). Keep each bounded exactly as described here:

- **Activity-bound runtime maintenance** (`mentis.core.service`: `keep_current`,
  `_backends`, `capacity_prime`). The server keeps MARS's catalogue held so a dispatch
  never waits on it. It primes once at start. After that it asks MARS again only while a
  dispatch happened within `ACTIVE_WINDOW_S`, every `KEEP_BACKENDS_S`. An idle server asks
  MARS nothing. Capacity is never read to keep anything warm: a dispatch starts one read
  when it begins. One keeper runs per service, and it ends when the service closes. A
  failed refresh keeps what is held. It never marks an exhausted runtime as available. An
  exhausted runtime (for example K3 without quota) must stay reported as exhausted, and
  quota-aware selection decides on what MARS reported. Tests:
  `tests/test_execution_continuity.py::test_keep_current_*` and
  `tests/test_bounded_maintenance.py`.
- **Client-side durable delivery** (`mentis.outbox`, the bridge in `mentis.worker.serve`).
  A hand-started session keeps each write in a local outbox file under its `op_key` until
  the server answers. It resends kept writes only when the session itself acts: at the
  session's start (writes from its own earlier, ended sessions) and before its next tool
  call. Resending stops at the first answer that is lost again. A refused resend is
  acknowledged and told to the agent. It is never tried again. A kept write is given up
  after `MAX_AGE_S` (7 days). The server records a keyed write once, however often it
  arrives (`mentis.opkeys`). There is no timer, thread or service behind any of this.
  A dispatched run's bridge follows the same rules with an in-memory outbox that ends
  with its process, and keys a write that makes a record by (execution, operation,
  arguments) (`worker.write_key`, round 4 C2).
- **Delegation recovery at server start** (owner, round 4 decision 3;
  `mentis.web.dispatch.recover_delegations`). What starts it: a server starting to
  serve a Brain, once, after it binds its port and before it serves a request. It reads
  only delegations recorded in the last `RECOVERY_WINDOW_S` (24 h) with no run of the
  child started or failed since. It starts at most `RECOVERY_LIMIT` (20) per start, and
  claims one delegation at most `RECOVERY_ATTEMPTS` (2) times over all starts. What it
  will not start (owner Stop on the delegating run, withdrawn or met work, an unread
  follow-up, a reassignment, over the limit) it resolves in the record, once. Tests:
  `tests/test_delegation_recovery.py`.
  **Also once when the front holding MARS comes back** (owner, 2026-11-28, M1): MARS is the
  front's child, so a front that stops ends every run in it. Each run Python held records its
  end as `interrupted` (`terminal: "interrupted"`, its work stays open), and when Python's relay
  reaches a front again, this pass and the release of held starts below run once, with every
  bound unchanged (`web.after_front_restart`; tests: `tests/test_front_restart_recovery.py`,
  `crates/mentis-server/tests/mars_relay.rs`, a killed front).
- **Release of starts held for a deployment** (owner, 2026-11-28, graceful draining;
  `mentis.web.dispatch.release_held`). While a server drains (`mentis.web.drain`), child work of
  the runs it carries starts, and every other dispatch is recorded as held (`dispatch-held`).
  What starts a release: the drain ending in that process (cleared, or past its bound), in the
  call that observes it, or a server starting to serve the Brain, once, before it serves a
  request (before delegation recovery, which leaves held delegations to it). It reads holds
  recorded in the last `HOLD_WINDOW_S` (24 h), starts at most `HOLD_RELEASE_LIMIT` (50) per
  pass, claims one hold at most once per server process and `HOLD_RELEASE_ATTEMPTS` (2) times
  over all, and ends instead (recorded, once) what the owner stopped, withdrew or met, what was
  started since, and what is over a limit. No timer or thread. Tests:
  `tests/test_graceful_drain.py`, `tests/test_server_drain.py`.
- **Scheduled Magnet collection** (owner request #802 `ent-d8b83ce78ac2` and its correction
  `ent-8a4357b5f7fc`; `mentis.magnet.due`). A Magnet whose `collection.mode` is `scheduled` is
  collected when its already-stored cadence says it is due. What starts it: a server starting to
  serve a Brain, once, after it binds its port and before it serves a request. It stops when the
  server stops, and its thread never outlives the process. One pass per `PASS_EVERY_S` (300 s),
  and a cadence shorter than `CADENCE_LEAST_S` (300 s) is read as that, so no configuration can
  ask for a faster pass. Per pass: at most `MAGNETS_MOST` (5) Magnets, at most `COLLECTIONS_MOST`
  (5) bound collections refreshed and `REFRESH_PER_COLLECTION_MOST` (1) refresh of each, counted
  over all of the pass's due Magnets together, so two Magnets naming one collection refresh it
  once between them -- one plan and the sweep that confirms it, the fetch an owner's sweep already
  makes, through `mentis.sources.registry`'s one door and no new acquisition path. Exactly one
  RECORDED collection per cadence slot, which the APPEND-ONLY RECORD enforces and not a timer:
  the slot is the operation key (`activation.DUE_OP_PREFIX`), so a collection that is recorded
  replays and records nothing a second time. An ATTEMPT that is refused or fails records nothing,
  so the record cannot bound attempts and the module does: at most `ATTEMPTS_PER_SLOT_MOST` (2)
  attempts at one Magnet's slot by one server process, at most one of them per pass, counted in
  memory (`attempts_of`, `forget_attempts`) and never written -- after that the slot is let alone
  until its cadence gives a new one, and nothing of it survives the process. It runs the
  collection through the ONE activation path there is (the public door, then preflight and
  commit), with every check on that path unchanged. It mints and reads no grant, never touches
  `/api/worker`, and presents no owner session: it carries the server's own scheduled-activity
  credential (owner decision 2026-11-28; `owner_auth.SCHEDULED_ACTIVITY`), made in memory by the
  serving process and admitted on the two private activation steps alone, for a due slot by the
  recorded author, so it works with no browser session and a logout does not stop it. The owner
  revokes it explicitly (`python -m mentis.owner_auth scheduled revoke`); revoked, nothing is
  fetched or asked. The author
  is read out of the Magnet's own record (the Participant its latest `magnet-extracted` names), so
  no Participant is introduced that the Magnet did not already carry. A failed pass changes
  nothing: no queue, no backoff, and no second try within the pass. An idle server with no
  scheduled Magnet reads the definition catalogue and does nothing else at all. Tests:
  `tests/test_magnet_due_runner.py`, `tests/test_scheduled_activity_authority.py`.

- **Native coordination** (owner, 2026-12-03 14:35 and 15:00; bounds and tests in
  `docs/background-work.md`): dependency release by events on the dependency's record (a run's
  end, a claim reconciled met, the owner's stop -- never a poll); routing a newly suspended
  work's dependency to its coordinator, once per wait; the liveness pass (start, then every 900 s;
  at most 200 requests read and 5 acted on per pass, 2 continuations per request ever; the owner
  turns it off with `POST /api/supervision`); and a bounded continuation contract
  (`assignment-bounded`: at most 20 continuations after the first run, 72 h, 60 s apart, acting
  only at a run's end).

Still prohibited: anything that wakes on its own to look for work or failures. That
includes watchdogs, wake checks, polling loops over runs or the record, timers that
retry dispatches or restart agents, unbounded resend or retry, and background services
added to keep something warm while nothing is happening. A new background mechanism
needs three things: an owner decision, a stated bound (what starts it, when it stops,
at most how often or how many), and a test of that bound. Restarting an execution after
a consent change (O2) is not a loop. It is one decision per owner action, with a restart
limit. It never overrides an owner's Stop.

## During the Rust migration

The destination is a fully Rust-owned backend, with the Brain unchanged and MARS separate
(`docs/rust/README.md`). Until it arrives:

- **Rust owns HTTP; Python temporarily keeps what hasn't moved.** A front on the public
  port answers what the route table gives it and forwards everything else to Python on a
  private loopback port. Python runs beside the front, not under it: a launcher starts
  both and nothing restarts either, so this is not the supervision ruled out above.
- **One door, two implementations, until the last write family moves.** Rust's door
  answers reads it owns; Python's checks everything else, and every write. A generated
  matrix covers every operation against every grant shape, and allow, refuse and the
  wording must match. A grant Rust doesn't hold is forwarded, never refused or served.
  Authority and one-door semantics don't change: no side route, no second rule, and a
  Rust check is never carried into a Python write.
- **Once Rust owns a responsibility, it changes in Rust.** The Python fallback stays
  compatible until it is retired. No permanent dual implementation, and no known semantic
  divergence: a difference between them is a defect to fix, not a difference to list.
- **Rust is the primary implementation and writes the Brain (owner, 2026-11-28).** Rust-first:
  persistence, business logic, agent tools, coordination and background work move to Rust,
  and the core must start and run without Python. Rust writes only through the one writer in
  `mentis-record` (`src/write/`): one writer task, one SQLite write connection,
  `BEGIN IMMEDIATE` transactions, the hash chain, `ref_index` and the deletion-ledger check
  byte for byte with Python's `Store`, and erasure only through the sanctioned erasure writer.
  While Python still writes, both go through that one writer, never two writers at once. Every
  integrity, authority, transaction and provenance guarantee in this file holds unchanged
  whichever language performs the write. The sequence is
  `C:\Work\evidence\rust-first-2026-11-28\MIGRATION-PLAN.md` (M0-M7).
- **Python boundary (owner, 2026-11-29).** Rust-first means the Mentis core runs without Python, not an all-Rust
  codebase. Never trade away functionality, parsing quality, retrieval accuracy or mature libraries to remove
  Python. Specialized capabilities that benefit from Python's ecosystem (Sources, document extraction, scientific
  processing, ML, local AI, future renderers) stay available through isolated, replaceable capability interfaces that
  declare their dependencies, licensing and installation needs and degrade clearly when absent. Agents remain free to
  use Python in their work.
- **Self-contained installation (owner, 2026-11-28; a standing product requirement).** Mentis
  installs and runs without the user installing Python, Rust, Node.js, Git or other development
  tooling: the installation bundles what the core needs. One core application serves standalone
  desktop, portable, dedicated-server and container deployments, packaged for Windows, Linux and
  macOS. External agent runtimes and their dependencies are optional capabilities, never
  prerequisites for Mentis to operate. Application binaries, configuration and Brain data stay
  separate. Each migration step keeps this true and, as Python leaves the core, removes bundled
  dependencies the core no longer needs and simplifies installation and start-up.

## Brains

- Never open the live Brain (`%LOCALAPPDATA%\Mentis\Mark-IV\brain`) from a development
  server or test. Make a copy with SQLite's backup API from a read-only connection
  (`file:...corpus.db?mode=ro`), plus `mentis-corpus.json`, `presentation/`, `derived/`.
- Tests that read a real Brain take its copy from `MENTIS_TEST_BRAIN` and must leave it
  byte-for-byte unchanged (`tests/test_brain_compat.py` checks).

## Developing

- Native Windows first; source and Git on the Windows filesystem, outside the user
  profile (e.g. `C:\Work\Mentis`). Docker (`compose.yaml`) is for Linux checks and
  isolated tooling against the same host checkout; it is never required.
- Several agents may work at once, each in its own plain clone or branch. Integrate with
  ordinary `git merge`. Codex's sandbox makes `.git` read-only: its work is committed by
  whoever integrates it.
- **Testing** (owner, 2026-11-27):
  - While developing, run the tests for what you changed (`pytest tests/test_x.py -n 0`), plus
    the execution-boundary tests when touching dispatch or `mentis.execution`.
  - Reviewing and integrating use focused tests too. The ordinary suite runs ONCE, on the final
    combined commit, as the release's tests gate: plain `pytest` from the test venv
    (`C:\Work\Mentis-test-venv`, the runtime's packages plus pytest-xdist; see
    `tools/env/README.md`). It runs in parallel by default and takes about 4 minutes. Run it without
    `MENTIS_R1_FIXTURES`: that variable opts in the Rust acceptance tier (`tests/front`), where each
    test copies the 3.4 GB master Brain; with it set the run took over 50 minutes (2026-11-28). It stops at
    once if the UI build or the UI's node modules are missing. Delivered behaviour is protected by
    its tests: `deploy test` refuses a release that drops a test the serving release has.
    - Never install test-only packages into `C:\Work\Mentis\.venv`: DAY-TO-DAY and TEST run
      from it, and the release tool treats a change there as an unverified runtime.
    - Load-sensitive under parallel runs; rerun alone before treating a failure as real:
      `test_result_destinations_scaling`.
  - Specialized tiers are opt-in:
    - `-m installer --dist load`: the install/update/rollback lifecycle, about 1 minute across
      the workers. Run it when `tools/installer` or a Brain migration changes. The real build and
      install also needs `MENTIS_INSTALLER_BUILD=1`.
    - `-m live`: needs a real MARS and logged-in runtimes.
    - `MENTIS_QUIET_BROWSER=1`: browser tests of constructed edge cases.
  - Product and integration behaviour is verified on TEST, against its real data:
    `tools/env/test_smoke.py` after each TEST deploy, then hands-on. Do not create disposable
    Brains, servers or environments to verify what TEST shows. An isolated environment is for
    destructive operations, migrations and clean installs only.
- Mark IV is the reference: when behaviour is unclear, read how Mark IV did it
  (`github.com/bhill78/Mentis-Mark-4`), and lift rather than reinvent.

## Deploying

"Deploy to DAY-TO-DAY" means the whole release lifecycle (owner, 2026-11-19, standing): the
approved changes committed, integrated into main of each repository they belong to, main pushed
and confirmed on the remote, artifacts built from those exact commits, tests and independent
review passed, the release verified on TEST, promoted without interrupting active work, and
production's health and running release verified. It is not complete, and is never reported as
done, until all eight hold. `tools/env/README.md` has the commands
(`mentis_env.py production <id> --owner-approved "..."`, `lifecycle <id>`). Permission to deploy
is permission for the approved change only, never for whatever else is on a branch or on main.
TEST takes candidates from branches; neither environment's runs are interrupted without the
owner's explicit words.

**TEST is a persistent integration environment, not a disposable candidate slot** (owner,
2026-11-19, standing). It serves one integration branch, `test/integration`, committed and
pushed, which holds everything accepted so far:

- New accepted work is merged INTO `test/integration` and that is what is built and deployed.
  A candidate is never built from `main`, or from a feature branch alone, while TEST serves
  something that has commits the candidate lacks: that is how integrated features disappear.
- The release tool enforces this (2026-11-28): `deploy test` refuses a release whose commit is
  not on the pushed `origin/test/integration`, refuses when that branch no longer contains what
  TEST serves, refuses a candidate that drops what TEST serves, takes one switch at a time, and
  runs only as the copy of the tool on `origin/test/integration`. `rollback test` that would drop
  integrated commits needs `--removes "what and why"` and is recorded. So: merge into
  `test/integration`, push, build from that commit, deploy. An experimental preview goes to a
  preview environment, never TEST.
- No feature leaves TEST because something else needs verifying. Verify on TEST as it is.
  Rehearsal environments (`tools/env/rehearsal_setup.py`) are only for what TEST must not undergo:
  destructive operations, migrations and clean installs.
- Removing an integrated feature needs the owner's explicit authorization.
- DAY-TO-DAY receives the approved integrated candidate through the whole eight-condition
  release above. Integrating into `test/integration` is not merging to `main`.

## Working with Mentis from a CLI

Attach `tools/mcp_bridge.py --session <runtime> --server <url>` to the CLI. For an
agent started directly through MARS, supply that command as the `mentis` MCP server in
the ACP session's `mcpServers`; keep it session-local rather than changing machine-wide
configuration.

At the start of a piece of work, call `orient` and `recall`, then `record_request` in
the Conversation carrying the work. `brief(conversation, expectation=…)` then gives the prepared orientation for that request -- Persona, Workflow,
condensed governance, Task Gravity and what the Brain knows -- as compact rendered blocks (`detail: true` for the
structured form). Pursue recorded side work yourself with `take_up` only where its Task Gravity allows. At the end call `record_outcome`; if the work
produced a durable finding or lesson, call `record_material` separately with the
outcome Turn as its basis. Record the work boundary and what was learned, not every Git
commit. Personal CLI memory is a useful cache, but durable cross-runtime lessons and
owner decisions belong in Mentis.

## Workspace hygiene

Development checkouts live under `C:\Work\Mentis-workspace\<environment>\<work>` (MARS beside
it), never in the checkout a server runs from or in the main clone. Reuse a suitable one before
creating another; one per piece of work, named for the work. Push what you want kept.

**Seven-day retention (owner, 2026-11-28).** Any temporary development resource inactive for more
than seven days is removed, whatever it holds: worktrees and clones (uncommitted or unpushed work
included), local branches, Brain copies and test databases, previews and temporary installations,
build output and dependencies, screenshots, reports, logs and intermediate files, release folders
other than serving and rollback targets, and scheduled tasks left by agents. An old registration,
an unfinished task or a suspended session is no reason to keep one. Completed work is removed at
once where practical. Only the permanent set is protected: DAY-TO-DAY, TEST, the canonical
repositories (`C:\Work\Mentis`, `MARS`, `homelab`), pushed work (it is on the remote), designated
backups (`C:\Work\Mentis-brains`), persistent development environments (`Mentis-test-venv`,
`MARS-venv`, `Mentis-workspace\r1-fixtures`) and anything a running process uses.

It is mechanical: `tools/reclaim.py sweep` (with `tools/prune_generated.py`) runs daily from a
scheduled task and after every deploy or promotion. It removes the expired resource and its
registration together (git worktree and branch, release index entry, ownership record), logs to
`C:\Work\Mentis-env\reclaim-log.jsonl`, and reports what Windows refuses as needing elevation.
`reclaim.py report` and `prune_generated.py report` show what would go. The tools are part of the
release tooling, not of Mentis or MARS.
