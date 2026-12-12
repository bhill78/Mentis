# Two environments, one release path

    Build -> TEST -> Accept -> DAY-TO-DAY

## "Deploy to DAY-TO-DAY" is the whole lifecycle

Owner decision, 2026-11-19, standing. A deployment to DAY-TO-DAY is **not complete** until all
eight hold for the release production runs:

1. All approved changes are committed.
2. They are integrated into the main branch of each repository they belong to (Mentis, MARS).
3. Main is pushed, and the remote confirms it.
4. The release's artifacts are built from those exact commits.
5. Required tests and independent review passed.
6. The release was verified on TEST.
7. It was promoted to DAY-TO-DAY without interrupting active work.
8. Production's health and the identity of what it runs were verified.

A request to deploy to DAY-TO-DAY is a request for all of it, integration and push included; it
is never permission to include anything but the approved change. One command does it and stops
at the first condition that does not hold:

    mentis_env.py production <id> --owner-approved "<the owner's words>"

and one command says where a release stands, from evidence read now (the remote itself, the
commit's own tree, the release folder, the records, the running server):

    mentis_env.py lifecycle <id>          exit 0 only when all eight hold

The four things the workflow keeps apart:

| | Command | Needs |
|---|---|---|
| Prepare and test a candidate | `build-binaries`, `build`, `deploy test`, `record` | a commit that contains what TEST serves (the integration branch); exact commits and hashes |
| Integrate and push | `production` (fast-forward only), or ordinary Git | the owner's words |
| Promote a verified candidate | `production`, or `promote` alone | every check below |
| Confirm a completed release | `lifecycle`, `status` | nothing: they only read |

**TEST** is a persistent integration environment (owner, 2026-11-19): it serves the integration
branch `test/integration`, into which accepted work is merged, and nothing integrated leaves it
because something else needs verifying. A candidate need not be on `main`, but it must CONTAIN what
TEST serves: `deploy test` asks Git whether the serving release's commit is an ancestor of the
candidate's and refuses, changing nothing, when it is not, listing the commits that would be
dropped. Removing integrated work is the owner's decision
(`--replaces-integration "what and why" --owner-approved "..."`, recorded). Since 2026-11-28 a
TEST deploy also needs the release's commit to be on the pushed `origin/test/integration` (a
local-only commit is refused: integrate and push first), refuses when that branch no longer
contains what TEST serves, holds `test/switch.lock` so two switches cannot interleave, and runs
only as the tool copy on `origin/test/integration`. `rollback test` that would drop commits that
are on the integration branch needs `--removes "what and why"`, recorded; going back from work
that was never integrated is recovery and needs nothing. `build` takes the front and MARS from
the release TEST serves unless named, and records which pushed branches held the commit and who
built it. To verify something in
isolation, use the rehearsal environments. A release still names the exact commit of its
code and of every binary in it, and their hashes. A TEST deploy stops for runs in flight;
ending them needs `--interrupt-runs` **and** `--owner-approved` with the words for that.

**DAY-TO-DAY** is refused unless:

- the release's commit, and the commit each binary was built from, are on the **remote** main of
  their repository (`sources` in `environments.json`), asked of the remote with `git ls-remote`
  at that moment. A local `main` or `origin/main` is not evidence;
- the release's `code/` is `git archive` of its commit, file for file; the interface was built
  from that commit by this tool (or is byte-for-byte one an intact release built from the same
  `apps/fluid-web` tree); each binary is one `build-binaries` built from a commit, or one the
  owner attested (`attest-binary`, reported as an attestation);
- review, tests, browser and owner gates are recorded as passed after TEST verified it, and
  TEST is serving it now;
- no run is in flight. A promotion cannot be told to interrupt runs: it waits.

**When main has advanced.** If the remote main of Mentis, or of MARS, has commits the release
does not, promotion stops and lists them: build a release from main as it is and verify that on TEST, or state why
the older commit is the one to run (`--main-ahead-ok "why"`, recorded). If the candidate
branched before main moved, `production` pushes nothing: integrating would need a merge, the
merge is a new commit nobody tested, so it is ordinary Git work followed by a new release and a
new verification. Nothing is ever merged into a release silently. Every repository is checked
before anything is pushed to any of them, and each push is recorded as it happens. A local
`main` that is checked out in a worktree is never moved by the tool: that is its owner's
`git merge --ff-only`.

**Every restart of the front ends runs (M1).** The front is MARS's parent, so a front-only
restart ends every active run, as a full one does. `stop` therefore takes the same gate as a
switch: refused with runs held, drained first with `--wait-for-runs SECONDS`, and ended only with
`--interrupt-runs` and `--owner-approved` words. `docs/cutover/deploy-front.ps1` refuses with a run
active unless `-InterruptRuns` is given; to wait instead, deploy through this tool.

**Runs in flight, and draining.** Runs are counted when a switch is prepared. At the last moment
before anything is stopped the server is asked to **drain** (`POST /api/server/drain`, the
owner's route: trusted-local mode, or `MENTIS_OWNER_TOKEN`): from that moment it starts no new
run, and it answers, in the same moment, how many dispatches it holds (`mentis/web/drain.py`).
Zero, and the last thing asked of it before the stop is to mark itself as **stopping**: it does
that only if it still holds nothing (decided in the same moment), and then stays draining for
longer than the stop can take to kill its backend. That duration (`STOP_DRAIN_S`, 306 s) is not
an estimate: every step of the stop before the backend is killed has its own named timeout (the
identity checks, the front's stop command, the wait for the front, each `taskkill`), their sum
is `STOP_BEFORE_KILL_MAX_S` (276 s), and the tool refuses to stop a server that states a shorter
duration. A step that runs out of its time fails the stop; it never waits on. The server
measures every duration on its monotonic clock, so a clock correction neither ends a drain
early nor keeps one late, and the tool reads the duration the server states (`lasts_s`), not
wall-clock stamps. So no run the server starts can begin before the process that starts runs is
gone, and "no run was interrupted" rests on that answer and on the stop having finished inside
it; the record says so in words (`runs_interrupted_rests_on`). Anything else, and the drain is cleared, work
goes on, and the switch is refused with nothing stopped. `--wait-for-runs SECONDS` waits that
long for held runs to finish (default 0: refuse at once); if they have not finished, the drain is
cleared, the switch refused, and no run is ended. The wait holds new work for `DRAIN_HOLD_MAX_S`
(180 s) at most: until its last 180 s it holds nothing and only looks at the runs in flight,
draining as soon as none is (owner 12-05: a production deploy's drain had held new owner work for
30 min). Every "runs in flight" refusal lists them with their runtime, state and last activity, so
the owner or the agent can decide. (`production` without a wait still refuses,
before it pushes anything, when runs are in flight at its start; with `--wait-for-runs` it goes on
and its switch waits.) Runs already going are never stopped by a drain: only `--interrupt-runs`
with the owner's words ends them.

**Graceful draining** (owner, 2026-11-28; servers whose drain flag says `holds: true`). While a
server drains, the **child work of the runs it is carrying still starts** -- their delegations and
other requests their agents record under them, a restart of the same work, and the resumption
of work whose child ended -- so the work in flight can finish. **Every other new dispatch is
accepted and held**: the owner's new posts, Ask Mentis requests and unrelated work are recorded
as usual, and their start is recorded on the request as `dispatch-held` and shown as "Held for a
deployment"; nothing is dropped. Held starts are released **once** (`dispatch.release_held`):
on the same server when the drain is cleared (a wait that ran out, or a deployment that gave up
before its stop -- the clear's answer and the tool's message say how many started) or passes
its bound; otherwise at the next server's start on that Brain, before it serves a request --
the new release, or the previous one after a failed start and rollback. A release starts at
most 50 per pass, claims a hold at most once per server process and twice in all, and ends
instead of starting a hold whose work the owner stopped, withdrew or met, or that was started
some other way since (`dispatch-hold-ended`, with why). In the stopping phase nothing is let
through. A server from before graceful draining refused such starts instead (recorded as
failures before start, `drain.starts_refused`), and nothing restarted them; rolling back to such
a release leaves holds recorded by a newer server unreleased until a newer one starts.

**A drain belongs to the deployment that set it.** The server gives each drain an id in the
answer to the call that set it (never in a read), and the tool names it on every later call:
extend, stopping, clear. A call that names another drain, or none, changes nothing, so a
request that arrives late from a deployment that gave up cannot end a newer drain or its
stopping phase, and a second deployment cannot take over a server that is already draining (it
is refused, and that drain is not touched). What ends a drain: a clear naming it; its bound
(120 s after the last call for it; the stopping phase after the duration it was given, at most
600 s); the process ending. The owner can also end an ORDINARY drain that is not theirs to
name, with `{"on": false, "force": true}` on the same route, logged as forced. A stopping drain
is never force-cleared: by then the tool is killing the server. `/api/working` and
`/api/server` report `draining`.

**When the stop itself fails** part way (a step ran out of its time, a port is still held), the
tool does not tell the server to take work again: what is still running is not known. It
reports FAILED, saying that a backend still alive stays draining until its stopping bound and
then takes work again by itself, and starts nothing. Look at `status`.

**What a drain does not cover.** A hand-started CLI session (`/api/worker/session`, the MCP
bridge) is not a run the server started: it is not counted as held and a drain does not wait
for it. A restart breaks the bridge call it has in flight and ends its grant; the CLI process
itself goes on, and its bridge resends the writes it kept in its outbox when the session next
acts.

**A server from before the drain** (it answers 404 to the request) is handled as it always was:
runs are counted again at the last moment before the stop, and the result says no drain was
available (`drain.used: false`). THE OLD RACE REMAINS for such a server: a run that begins in
the instant between that count and the stop cannot be prevented, and the tool never claims it
was:
after the restart it reads the record back, and a run the restart ended is listed
(`runs_ended_by_restart`), condition 7 does not hold, and the deployment is reported INCOMPLETE.
A run that was already open and unheld before the stop, and had started while the stopped
server process was alive, may have been a dispatch caught between being recorded and being
taken hold of: it is listed as not excluded, and condition 7 then does not hold either (only a
run older than that server process is excluded). The same when the environment was not
answering but processes of it were alive and were stopped. "No run was interrupted" is said
only when the record was read back and leaves no such doubt; otherwise it is reported as not
known, and the deployment as incomplete.

**A gate record** names who (`--by`) and what was run or read and where its output is
(`--evidence`); neither can be blank.

**Binaries.** `mentis_env.py build-binaries --component mars|front --commit <commit>` archives
that one commit, runs `cargo build --release --locked`, and records beside the releases
(`releases\BINARIES.json`) which commit each resulting file is. `build` refuses a binary it does
not know the commit of. Each component keeps a build cache (`<root>\build\cache\<component>`: a
source copy and its target dir), so what did not change is not compiled again. Each build still
compiles exactly its commit: the commit's archive is synced into the source copy, writing (with
the current time) only files whose bytes differ and removing files the commit lacks, so Cargo
reuses only crates none of whose files changed; the archive's commit times are never used, so an
older commit built after a newer one is rebuilt. The binaries are removed from the target dir
first. One build of a component at a time; `--cold` builds in a throwaway dir as before.

When the archived MARS commit declares the `agy-adapter` binary, its separate Cargo package is
built with the same commit and cache, recorded as its own MARS-sourced component and placed
beside `mars.exe`. Older prototype-only commits remain unchanged. A supplied linked-node package
must contain its platform's `agy-adapter` when the release carries the Windows adapter; its bytes
are recorded in the node manifest. If `PROVENANCE.json` supplies `agy_adapter_sha256`, packaging
also verifies that digest before copying. The node package's stated MARS commit is an operator
provenance assertion for both binaries, not independent proof of their build source. The node
updater verifies each offered file against its release-manifest digest before installation.
Packaging does not register an adapter or switch a node. The
existing node updater is keyed to the front commit, so a MARS-only release does not establish
that a linked node has received these files.

**Failure.** Nothing reports success for a partial deployment. `production` and `promote` end
non-zero and print the eight conditions with what is missing; each attempt is appended to
`<root>\lifecycle\<id>.json`. Source history is never rolled back, runs are never interrupted,
and a failed check is never skipped to finish.

**Emergency.** `promote <id> --owner-approved "..." --emergency "<the owner's words>"` waives
exactly one thing: that a source commit is not on its remote main yet. Gates, TEST and artifact
checks still apply. It is recorded with what it waived, the deployment stays INCOMPLETE in
`status` and `lifecycle`, and no ordinary release is promoted over it until main has the source.

| | DAY-TO-DAY (production) | TEST |
|---|---|---|
| Address | http://127.0.0.1:8760 | http://127.0.0.1:8780 |
| Brain | `%LOCALAPPDATA%\Mentis\Mark-IV\brain` | `C:\Work\Mentis-env\test\brain` |
| Processes | its own front, backend, MARS | its own front, backend (MARS only when agents are on) |
| Gets | releases the owner approved, already verified in TEST | candidate releases |

Development branches and worktrees are not environments. `environments.json` defines the two.
Everything below is `python tools\env\mentis_env.py <command>` (use `C:\Work\Mentis\.venv\Scripts\python.exe`).

## What is running where

    mentis_env.py status

This is the one authoritative answer. It asks each running server what it is, hashes what its
processes actually run from, and names the release whose components match **by content**. It never
reads a checkout's HEAD. It also shows the candidate under test, its four gates (review, tests, browser,
owner), whether its checks have passed, and what each environment can roll back to.

## Development and integration resource placement

Keep integration gates, whole test suites and other heavy regression work off the machine serving
DAY-TO-DAY. Run them in the devbox heavy slots, or in an explicitly stated quiet R11 window when a
Windows-only gate requires R11. R11 release builds and focused Windows checks go through
`builders/win-heavy.ps1`: it gives the child BelowNormal CPU priority and refuses to start below its
stated available-memory floor. Laptop cargo jobs go through `builders/laptop-heavy.sh`; it transports
only objects newer than that laptop checkout's known commit and constrains Git's pack memory. Neither
wrapper turns a development check into a release gate; the exact release head still receives the gates
described above.

## A release

One folder under `C:\Work\Mentis-env\releases\<id>\`, never changed after it is built:

- `code\` is `git archive` of one commit, with the built interface in `code\apps\fluid-web\dist`.
  `code\BUILD.json` makes the server itself report the release id at `/api/server`.
- `bin\` holds `mentis-launch.exe`, `mentis-server.exe`, `mars.exe` and where each came from.
- `RELEASE.json` is the identity: commit, each component's digest, the Brain schema it reads, and
  every file's sha256. `mentis_env.py verify <id>` checks the folder against it.

Build one (the description is required and is in plain words):

    mentis_env.py build --commit <commit> --describe "what this contains, in plain words"

Unless `--front-from` names one, the front is one `build-binaries` already built from a commit
with the same front inputs; otherwise TEST's front. A front's inputs are what its build recorded
from Cargo's dep-info (every file in the repository its binaries were compiled from, such as the
bootstrap screenshots `mentis-install` embeds), plus every manifest, the lock file, `.cargo/`,
`rust-toolchain.toml` and the build scripts. So a change to docs, tools, the interface or tests,
including tests under `crates/`, reuses it. A front built before inputs were recorded is
compared by trees instead (`crates/`, the manifests, `.cargo/`, `rust-toolchain.toml`,
`mentis/bootstrap/`). MARS is TEST's unless `--mars-from` names one. A reused front
is refused when any front input at the commit differs from what it was built from (the release
contract says the same), unless `--front-differs-ok "why"` says the older front is right. The interface is not rebuilt when an intact
release already built it clean from a commit with the same `apps/fluid-web` tree: its bytes are
taken and recorded as `reused` (the release and commit they came from), which is what the
contract accepts; `--rebuild-dist` builds it anyway.

## Candidate to TEST

    mentis_env.py deploy test <id>

Stops TEST, starts it from the release folder, checks that what answers **is** that release, and
records it. If it does not verify, TEST goes back to the release it was on. It never touches
TEST's data. A release that would migrate the Brain is refused without `--migrate`.

## The deployment sequence (every `deploy`, `promote`, `production`; one order)

1. **Preflight — refusals before anything changes:** ONE named list per kind of deploy,
   `PREFLIGHT` in mentis_env.py, versioned by `PREFLIGHT_VERSION` (change the list = bump it and
   this text). `deploy test`: release folder intact; on the pushed integration branch; this
   branch's release tool; reviewer acceptance and local CI (below); **qualified: passing tests
   recorded for this tree** (below); no dropped tests; no integrated work removed. `deploy` (other
   non-production roles): release folder intact; no integrated work removed. `promote`: release
   folder intact; reviewer acceptance and local CI; promotion gates (review, tests, browser, owner,
   TEST verification, deployment contract). `production`: those, then integrated and pushed to
   main, then the promotion gates again. A deploy switches only if exactly its list passed, in
   order; the serving entry's `deployment` records `preflight`, `preflight_version`,
   `preflight_passed` and `preflight_notes` (where the owner's recorded words stood in for a
   check). The switch itself also refuses when runs in flight cannot be read, the migration plan
   does not read, the search-index/erasure guard fails, or a migration lacks `--migrate`.
2. **Drain** (`--wait-for-runs SECONDS`): the server starts no new run and is stopped while it
   holds none.
3. **Stop.**
4. **Backup, when migrating** (`tools/release_modernize/bounded_backup.py`): corpus.db through
   SQLite's backup API, artifacts hard-linked, into the environment's own `backups/`; its restore
   is verified; this tool's older backups beyond `resources.backups_keep` go. A failed backup
   migrates nothing and the previous release is started again.
5. **Migration** (`mentis.migrate --apply`).
6. **Start** from the release folder, and **verify** that what answers IS that release.
7. **Record** serving.json, the acceptance record, the start-after-reboot script. The serving
   entry's `deployment` names this sequence's version (`SEQUENCE_VERSION` in mentis_env.py;
   change it with this list) and the preflight checks the deploy passed (and any owner override).
8. **Recovery:** any failure after the stop goes back to the release observed before it,
   verified; after a migration the previous release is not started over the migrated Brain: the
   environment is down and the failure names the backup to restore.

The integration scripts run `tools/env/test_smoke.py` after a TEST deploy.

## Qualify once, deploy a qualified release (owner section 8, 2026-12-04)

Qualifying a release is the comprehensive test gate, run ONCE on the merged tree by the
integration entry point (`integrate.coord.sh` / `integrate.sh`), whose log names the tree id. It
is recorded before TEST with

    mentis_env.py record <release> tests --result pass --by <who> --evidence <gate log>

(before TEST has verified a release, `record ... tests` is its qualification; after, it is the
promotion `tests` gate as before). The record is per TREE (`environments.json` → `qualification`
→ `records`, one `<tree>.jsonl` plus a kept copy of the log): the log must name the release's
tree, the latest record decides, and the kept log must be unchanged. An identical tree gated
before (`PRE_GATED_TREE`) is therefore qualified without a second gate run. `deploy test`
refuses a release without a passing record; it runs no tests itself (finite checks only) and
never waives a failure; only the owner's words (`--qualification-override "..."`, recorded in
`overrides.jsonl` first) stand in. A configuration with no `qualification` section, or one not
requiring it for the role, is not gated and says so on stderr every time.

**Focused qualification (demoE E2-5, 2026-12-06).** With `qualification.focused` configured,
`release-test --qualification-job OP` also accepts a node job that is not the full gate: it passed
on exactly the release's tree, and its steps cover every path changed since the nearest
first-parent ancestor whose tree has a passing, intact record (the base). `cargo test -p <package>`
covers that package's directory (by package name), `--workspace` everything including
`Cargo.toml`/`Cargo.lock` (less each `--exclude`d package named exactly, and then not those two files; an `--exclude` that is a glob or `name@version` covers nothing); a
`cargo test` that runs nothing (`--no-run`, `-- --list`, `-- --ignored`, help) covers nothing. A
filter (`--lib`, `--test t`, `-- name`) still covers the whole package, and a package's tests do
not cover its reverse dependencies: a focused job tests what the change touches, as directed. A
pytest step covers only the test files it runs: a named `test_*.py`/`*_test.py` file, the test files
and `conftest.py` beneath a named directory, less `--ignore`/`--deselect`; a named non-test module or
a Rust crate is not covered, and `--collect-only`, `--pyargs`, `--ignore-glob` and the like cover
nothing. So a Python source change is not focusable: it needs the full gate. A build, check or any
other program covers nothing. The record's `basis` names the job, its report, the base
commit/tree/record and what covers each changed path; a change the job did not cover is refused by
name. So the integration entry points should keep recording each integrated tree they gate: an
unrecorded tree cannot be a base.

**Mentis reviews (demoE E2-3/E2-4).** A refusal names every Mentis review verdict of an uncovered
commit the gate did not count, and why. A review request whose `review_of` names the
`work-delegated` act is read as the Work it handed out (`delegate` records it that way too). A
review placed on another node (its checkout not on the gate's machine, or none declared) counts
when its verdict names the full commit id; a checkout that is on this machine must hold the commit.

## Reviewer acceptance is mechanical (owner, 2026-12-04)

A commit reaches `test/integration`, `main`, TEST or DAY-TO-DAY only when it is covered by
current reviewer verdicts in the append-only record named by `environments.json` →
`acceptance` (`tools/env/acceptance.py`, which says exactly what "covered" means):

    acceptance.py record --head <sha> --lane <lane> --reviewer rev2 --verdict ACCEPT|"CHANGES NEEDED" --evidence <path> [--scope <slice>] [--needs-slice <slice>]...
    acceptance.py request-slice --head <sha> --lane <lane> --scope <slice> [--by <who>] [--note "..."]
    acceptance.py check <commit> [--exclude <already accepted ref>]
    acceptance.py install-hook          the fixed pre-push hook, in the repository's common hooks folder

The last lane verdict for a head is its current one, so a later CHANGES NEEDED withdraws an ACCEPT.
Slice verdicts (`--scope`/`--slice`, or `<lane>-slice` for scope `"slice"` on `<lane>`) are tracked
separately per `(head, lane, scope)`: a slice verdict never supersedes the lane reviewer's verdict,
and a lane verdict never supersedes a slice verdict. A head counts as accepted only when its current
lane verdict is ACCEPT AND every requested (`request-slice` or `--needs-slice`) or recorded slice
verdict on it is ACCEPT (a slice ACCEPT alone never covers a head). Each lane head needs a current
ACCEPT by its assigned reviewer; the integration's own clean merges are covered by the heads they
merge; anything else (a resolved conflict, an amended merge, a fix made during integration) needs a
verdict on it or on the batch head. The pre-push hook re-checks at the moment of the push; `deploy
test`, `promote` and `production` refuse a release whose commit is not covered. The only exception
is the owner's words, recorded first: `--acceptance-override "..."` here,
`MENTIS_ACCEPTANCE_OVERRIDE="..."` for a push.

**Bound to what was reviewed (maintenance 2026-12-06).**
- **Reviews from both Brains.** Mentis's review verdicts count from TEST's and DAY-TO-DAY's
  Brains (`mentis_reviews.environments`, read-only). Work coordinated in DAY-TO-DAY therefore
  deploys to TEST on its own review there. A review on the author's runtime counts only when the
  dispatcher recorded that no other runtime could take it.
- **Merge ACCEPTs.** An ACCEPT of a merge says what was reviewed: `record ... --base <the commit
  below everything it covered>` (it covers `base..head`), or `--whole-history`.
- **Merge ACCEPTs (continued).** `--whole-history` also vouches for commits an override waived.
- **Overrides.** An override waives exactly what the owner names: the candidate or its release, and
  every commit the refusal lists. Its record lists what it waived. A later review of anything built
  on top of a waived commit does not cover it. A review of the overridden candidate itself still
  covers that candidate's own line.
- **Stale hooks.** A clone's hook that is older than the installed gate, or than the environments
  file it was installed from, refuses until re-installed (`acceptance.py install-hook --repo
  <clone>`).

**Local CI** (owner, 2026-12-04: no GitHub-hosted compute and no other CI service; coverage is
preserved, never waived). MARS's `.github/workflows/ci.yml` is disabled and kept as the
description of its checks; `ci/local_ci.py run` (in MARS) runs exactly those steps on the machine
it starts on and appends a result record (commit, platform, each step's exit code and log) to
`acceptance` → `ci.records`. A push of a protected ref of MARS (`mars-integration`, `main`) and a
release whose MARS component was built from a commit both need, for that exact commit, a current
"passed" record from a clean tree with every configured step exit 0 on each required platform
(Windows x64). Linux x64 and macOS arm64 are readiness: shown by `acceptance.py ci <commit>`, not
required; a platform with no machine is recorded `local_ci.py not-run --reason "no machine"`, never
as passed. The commit under test never supplies its own judge: a pass counts only when its
`script_sha256` is `ci/local_ci.py` exactly as at a MARS head with a current reviewer ACCEPT
(`ci.repos[].script`), and the R11 runner always runs an installed copy
(`C:\Work\Mentis-env\local-ci\runner\local_ci.py`, never the checkout's):
`win-heavy.ps1 builders\opsmech-localci-win.cmd <clean MARS checkout>`. Each run builds a fresh
Python environment and a fresh user profile, as a hosted runner does. The Mentis
repository never had a hosted CI workflow; its checks are this release tool's gates.

    acceptance.py --repo C:\Work\MARS ci <commit>     the results recorded for it, and whether the gate is satisfied
    acceptance.py check <commit> --ci                 acceptance and local CI together (what a protected push requires)

## Acceptance

    mentis_env.py record <id> review  --result pass|fail --by <who> --evidence "<where>"
    mentis_env.py record <id> browser --result pass|fail --by <who> --evidence "<where>"
    mentis_env.py record <id> tests   --result pass|fail --by <who> --evidence "<what ran, and where its output is>"
    mentis_env.py record <id> owner   --result pass|fail --by owner --evidence "<the owner's words>"

- **tests**: the ordinary suite (plain `pytest` from the test venv; parallel, about 4 minutes)
  on the release's commit, with the release's `dist/` in place. The test venv is the runtime's
  packages plus pytest-xdist, kept apart from the runtime venv that the environments run from:

      py -3.12 -m venv C:\Work\Mentis-test-venv
      C:\Work\Mentis\.venv\Scripts\python -m pip freeze --exclude-editable > runtime.txt
      C:\Work\Mentis-test-venv\Scripts\python -m pip install -r runtime.txt pytest-xdist==3.8.0
 Add `-m installer --dist load` when `tools/installer` or a
  migration changed.

  Test tiers and setup notes (moved from `AGENTS.md`, 2026-12-03):
  - Run the ordinary suite without `MENTIS_R1_FIXTURES`: that variable opts in the Rust
    acceptance tier (`tests/front`), where each test copies the 3.4 GB master Brain; with it set
    the run took over 50 minutes (2026-11-28). The suite stops at once if the UI build or the
    UI's node modules are missing. `deploy test` refuses a release that drops a test the serving
    release has.
  - Never install test-only packages into `C:\Work\Mentis\.venv`: DAY-TO-DAY and TEST run from
    it, and the release tool treats a change there as an unverified runtime.
  - Load-sensitive under parallel runs; rerun alone before treating a failure as real:
    `test_result_destinations_scaling`.
  - Opt-in tiers: `-m installer --dist load` (install/update/rollback lifecycle, about 1 minute
    across the workers; the real build and install also needs `MENTIS_INSTALLER_BUILD=1`);
    `-m live` (needs a real MARS and logged-in runtimes); `MENTIS_QUIET_BROWSER=1` (browser
    tests of constructed edge cases).
  - Tests that read a real Brain take its copy from `MENTIS_TEST_BRAIN` and must leave it
    byte-for-byte unchanged (`tests/test_brain_compat.py` checks).
- **browser**: `python tools/env/test_smoke.py --out <evidence folder>` against TEST once it
  serves the release, plus whatever the change itself needs checked by hand.

The latest record of each gate decides it. A gate nobody recorded is `missing`, never passed.
Review is by a runtime other than the author's. Browser means a person or agent drove a real
browser; HTTP 200 is not that. Owner acceptance is the owner's own, never recorded for them.
Merging source and approving production are separate: nothing here merges, and no merge deploys.

## Promotion to DAY-TO-DAY

    mentis_env.py promote <id> --owner-approved "<the owner's words for this promotion>"

Promotion alone, with the same checks as `production` (it does not integrate or push). Refused
unless: all four gates passed; the release was served and verified in TEST; TEST is serving it
**now**; its source is on the remote main and its artifacts are its commits' (above); and
`--owner-approved` is given. It then starts DAY-TO-DAY from the same folder TEST ran. Nothing is
rebuilt. It refuses while runs are in flight and cannot be told to go on, and refuses a
migrating release without `--migrate`. It repoints `start-mentis.ps1`, keeping
the old one beside it.

DAY-TO-DAY is currently started the older way (its own run script and checkout). `status` already
identifies it by content as the baseline release. Its first promotion moves it onto release folders.

## Rollback

    mentis_env.py rollback test
    mentis_env.py rollback day-to-day --owner-approved "<the owner's words>"

Starts the environment's previous release folder. No Git history is rewritten and no interface
folder is reconstructed. It is refused when the Brain has since been migrated past what the older
release can read: that needs a forward fix.

**The search index and permanent deletion** (owner, 2026-11-30; `docs/rust/M5-erasure.md`). No
release that declares `0004-entry-fts` or `0005-entry-fts-plan` without `0006-entry-fts-upkeep` is
built, deployed, promoted, rolled back to or started, and a Brain left at schema 4 or 5 takes only
a release that brings 0006 (`--migrate`). Once a Brain has the index, rolling back to a release
from before 0006 is refused unless `--accept-incomplete-erasure "why"` is added: while it serves, a
permanent deletion would leave the erased words in the database file, and
`python -m mentis.brain remediate-erasure <brain>` is owed afterwards. DAY-TO-DAY's first promotion
past 0003 is such a step: a rollback from it needs those words.

## Start and stop

    mentis_env.py start test        (after a reboot; it outlives the session that ran it)
    mentis_env.py stop test

Nothing restarts either environment by itself. `start` and `stop` of `day-to-day` need
`--owner-approved`.

## What the tool will not be talked into

- An environment that uses DAY-TO-DAY's ports (8760, 18760) or anything under
  `%LOCALAPPDATA%\Mentis` or `%LOCALAPPDATA%\mars` is production whatever a configuration file
  calls it; a file that labels it `test` is refused.
- A release is named as served only when every observation agrees: backend code, the interface on
  disk **and** the page actually served, the front and MARS executables, the route table, the
  Brain, and the release the server itself reports. Anything that does not agree is the reason no
  release is named. The shared Python and its installed packages are hashed by content: TEST is
  where a release's runtime is established and recorded, and production must be on exactly what
  TEST last verified the release with.
- `status` never says an unconditional "ready". When every gate and every check that can be made
  without touching production has passed, it says so and lists what is still decided at promotion:
  the owner's approval, and the migration plan of the production Brain, which is made only then
  and can refuse. Readiness never runs a candidate's code against the production Brain.
- A rollback only goes back to a release that environment has actually served.
- A release folder is checked against a manifest digest kept outside it (`releases\INDEX.json`).
- Processes are stopped only while they are still the ones the launcher recorded (pid and start
  time, re-read immediately before each kill).
- Gates are recorded only for a release TEST has served and verified.

## TEST's data

TEST was populated once from production by `mentis_env.py snapshot`, using Mentis's own
`mentis.brain backup --portable` and `restore` (see `snapshot.py` for exactly what is changed in
the copy and why). `C:\Work\Mentis-env\test\SNAPSHOT.json` records when and how. A deploy never
refreshes it, and `snapshot` refuses while TEST has a Brain. A refresh is the owner's separate,
explicit decision.

TEST is independent of production:

- its own Brain folder, owner credential, run directory, ports, source bindings, source cache,
  MARS data and resume key; stored files are copies, not hardlinks;
- **agents are on** (`"agents": true`, the owner's decision of 2026-11-16): TEST starts its own
  MARS from the release's `bin\mars.exe` with TEST's own data folder, resume key and backends
  file, so its sessions and execution history are TEST's alone. Runs use the owner's runtime
  accounts and run on this machine as the owner's user. Nothing in TEST's configuration points
  at the production Brain or MARS data (`%LOCALAPPDATA%\Mentis`, `%LOCALAPPDATA%\mars`); a run
  keeping out of them is governance it is given (never edit Brain, Mentis or MARS data files),
  not a technical block (`docs/execution.md`).
  Setting `"agents": false` and restarting puts `agents_off.py` where MARS would be: no runtime
  is listed and anything dispatched fails and is recorded as failed;
- runs get no user-level MCP servers (`mcp-policy.json` in the copy).

## Rehearsing

`rehearsal_setup.py <C:\Work\Mentis-env\rehearsal> <release id>` makes three throwaway environments
on fixture Brains (one with the `production` role) so promote, rollback and snapshot can be proved
with `--config <root>\environments.json` without touching either real environment.
