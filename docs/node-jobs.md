# Bounded jobs on linked nodes

A Builder or Reviewer run often needs a build, a test suite or a verification that takes longer, or
needs another machine, than the run itself should hold open. A **job** is such a command set,
bounded and run on a linked execution node, whose outcome comes back to the work that asked for it.
It replaces, for Mentis-managed work, the external wrappers that did this until now (`~/bin/heavy`
on the devbox, the laptop's job slot).

It is a minimal extension of what exists (`docs/laptop-node.md` for nodes,
`docs/background-work.md` for detached operations), not a new orchestration system:

| Piece | Where | Reused |
|---|---|---|
| `submit_job` (agent op) | `crates/mentis-server/src/jobs.rs` | `arm_detached`'s checks and `detached-armed` act |
| The report and resumption | `jobs::report_job` | `detached::write_report`, `resumption::claim` |
| The scheduler | `crates/mentis-server/src/front/jobs.rs` | node hellos, `Mars::ask_job` over the node link |
| Placement on the node | `crates/mentis-server/src/mars/node_jobs.rs` | the node's line rewriting (as its secret-file deny) |
| Running it | MARS `_mars/job` (MARS `docs/API.md`, "Bounded jobs") | MARS's process groups |

## Submitting a job and waiting for it

A run calls `submit_job` (MCP tool) with:

- `what`: one line saying what the job is;
- `arming_post` (optional): the run's own promise post in its request's thread (checked as for
  `arm_detached`); without one the job is armed under the carried request's own asking post (as
  `initiate_release` always is), never under a post the run chose (B4a);
- `steps`: up to 28 of `{argv, cwd?, name?}`, run in order until one exits non-zero; `cwd` is
  relative to the job's workspace (no `..`, no absolute path);
- `workspace` (optional): `{repo, commit}`: a repository the node declares, checked out at that
  commit (it must be pushed where the node fetches from);
- `wall_clock_s`: the job is stopped there (default 1800, at most 14400);
- `artifacts` (optional): up to 20 relative paths whose size and SHA-256 are reported;
- `records` (optional): up to 4 relative paths of small UTF-8 files (16 KiB each, 48 KiB
  together), such as a verification's result record, whose **text** comes back with its SHA-256
  in the reply and in the `detached-reported` act; a larger or binary one is named with why not;
- `platform` (optional): `<os>-<arch>` the node must declare (`windows-x86_64`,
  `linux-x86_64`, `macos-aarch64`), for a check that is required on one platform;
- `requires`, `node`, `cpus` (default 1), `memory_mb` (default 0): where it may run and what it
  needs; `env` (optional): variables for its steps. A value that is an absolute path is a path of
  one kind of machine: a Windows path (`C:\...`, `\\server\...`) goes only to a node declaring a
  `windows-*` platform, a POSIX one (`/...`) only to another, and neither to a node that declares
  no platform. A path of the submitting machine is seldom right on another: where the job needs
  a place of the node (an oracle interpreter, fixtures), it `requires` the node's own variable
  (`env:NAME`, below) instead of sending one.

**Authority (rev2 F1).** A job runs commands on a node, so nothing about it may widen what the
submitting run may do. Two checks, both required:

1. **The Work's explicit grant.** `submit_job` is a governed operation (`worker.GOVERNED`, with
   longrun's `initiate_release`): it is offered only when the owner's authority on the carried
   Work names it, and the door re-reads the authority in force before acting (never the minted
   grant). Ordinary dispatched runs and hand-started sessions do not hold it. The owner grants it
   on the Work; that grant is the consent to submit at all. An explicit authority list is the
   whole of what the Work may organise (it replaces the ordinary organising operations, it does
   not add to them). A Work granted only `submit_job` holds no `respond`, so its run cannot post a
   promise of its own; it submits without `arming_post` and the job is armed on the request it
   carries (B4a; before that fix such a Work never submitted, live on TEST 12-04 and in demoE's
   probe P3). Grant `respond` too where the run should also say things in the thread.
2. **Each step judged as the run's own shell command.** `jobs/judged.rs` spells each step's argv
   (with the job's `env` as `NAME=value` assignments before it) as one command and reads it with
   the run's own permission reader (`permissions::judge_shell`: the same classifier and verdict a
   live permission request gets), under the consent the record holds for the submitting run now,
   inside the job's workspace (`${CARGO_TARGET_DIR}`, `${MENTIS_JOB_CACHE}`,
   `${MENTIS_JOB_WORKSPACE}` are the job's slot, so inside). Because the server can't see the
   node's filesystem, a step is also held to its job's places: a word naming a place by itself
   (absolute, `~`, a drive, a `$`/`%` variable, a `..` climb) is outside, and so is any `env`
   entry other than a few output, locale and test-harness settings (`QUIET_ENV`: `CI`,
   `RUST_BACKTRACE`, `RUST_LOG`, `CARGO_TERM_COLOR`, `PYTHONUNBUFFERED`, ...): `env` may not do
   what argv may not. Then:
   - every step allowed (e.g. an inside build/test under task consent): queued as below;
   - never-wait consent and a step not allowed: refused, nothing armed or asked;
   - otherwise **the owner is asked once for the job** (one Needs You permission question naming
     every asked step, opened in the same transaction as the job; offers "Allow once" / "Deny").
     The answer says `held_for_owner`. The scheduler holds the job (never placed) and waits on the
     writer's commits, not by polling, at most an hour: allowed → queued; denied, lapsed or
     unanswered → reported `failed` ("not run") and the request resumes. A stop of the request
     retires the question and reports the job `unknown`; a server restart lapses the question
     (as every permission question) and reports the job `unknown`.

The carrier checks of `arm_detached` apply as well: only the current carrier of the request its
run carries, from its own post in that request's thread, on a request still open. The job runs on
the node under the node's own containment, and the node runs only what it places itself.

The answer is immediate: the job is recorded as a detached operation of the request (`detached-
armed` with `detail.job`) and handed to the scheduler once that is durable. The run may then end.
The request counts as continuing until the job reports, or for its wall-clock limit plus two hours
of queueing (never more than the six hours of any detached operation).

When the job ends, **this server** writes its report (no token exists or is accepted for a job): a
reply under the arming post with the verdict, each step's exit and the last step's output, the
`detached-reported` act (`reported_by: mentis-job`, `detail.job`: each step's exit, duration and
sizes, the last step's output tails, where it ran) and the resumption it claims, in one
transaction. That report is the event that resumes the request: nothing polls. Verdicts:
`succeeded`; `failed` (a step failed, the wall-clock limit stopped it, it could not start, or no
linked node can take it); `unknown` (its node went, or this server restarted, while it was queued
or running: the request resumes and may submit it again).

## Placement and the queue

A node takes jobs only when started with `--job-root`; its hello then declares `jobs`:
`{slots, cpus, memoryMb, diskFloorGb, repos, env, platform}` (repository and variable names,
never a path or a value; `platform` is the node build's own `<os>-<arch>`, never configured). Each
name in `env` is also the node's capability `env:NAME`. The scheduler
places each job, in submission order, on a linked node that could ever take it (its repository,
its `platform`, the paths in its `env`, its `requires` among the node's capabilities, its cpus and memory within what the node declares,
the `node` asked for, and the node's binaries of this server's own release: a node whose hello
carries another `commit`, or none, takes no job, and a job only it could take is reported with
"update the node's binaries with this release", as for runs) and has room now (fewer jobs than its slots, their cpus and memory within
its declaration), preferring the node with most free slots. A job that has to wait is **queued,
not refused**: the queue moves when a job is submitted and when one ends. A job no linked node
could ever take is reported `failed` at once with each node's reason. A job a node turns away for
room (`busy`, `disk_floor`) goes back to the head of the queue and is tried again after 60 s, at
most 30 times.

**A commit a node's source lacks (distaccept E-9).** A node's checkout first fetches and then
checks that its source has the job's commit (`workspace: commit reachable`). Where it has not (a
local mirror the commit was never pushed to), the job is not reported failed: it goes back to the
head of the queue, never to be placed on that node again, and runs on another node that declares
the repository; where none is left it is reported `failed` with every node's reason, including
"`<node>`'s source of `<repo>` does not have commit `<commit>`".

**A node that went (distaccept E-10).** A node this server linked before whose link has ended is
listed with that reason ("not linked now: its link ended N minutes ago ... restart the node
there"): a job that only it could take (one naming it in `node`, say) is reported `failed` at once
saying so, and the Work it belongs to resumes with that report; other jobs go to the nodes that
are linked. A job running on a node when its link ends is reported `unknown` (below).

The queue is the server process's own. After a restart, every job armed among the latest 200
detached operations and not reported is reported `unknown` (a bounded read on the act index).

## The node's side

```
mentis-server node --server <url> --token-file <file> \
    --job-root <dir> [--job-slots N] [--job-cpus N] [--job-memory-mb N] \
    [--job-disk-floor-gb N] [--job-repo <name>=<source>]... [--job-env <NAME>=<value>]...
```

- `--job-root`: where jobs run on this machine (absolute). Without it the node takes no jobs and
  refuses each one itself.
- `--job-slots` (default 1, at most 16), `--job-cpus` (default: this machine's), `--job-memory-mb`
  (default 0: undeclared, so a job asking memory is not placed here): the capacity it declares.
- `--job-disk-floor-gb` (default 10): free space the root's volume keeps.
- `--job-repo name=source` (repeatable): the repositories it checks out and where it fetches them
  from (a URL or a path of this machine). Checking out needs `git` on this node: a development
  node's tool, declared here, never a requirement of a Mentis installation.
- `--job-env NAME=value` (repeatable, at most 32; an upper-case name, not one of the node's own
  places below): a variable every job here gets, whose value is a place of this machine — the
  Python oracle Mentis's integration tests read (`MENTIS_PARITY_PYTHON`), R1's fixtures
  (`MENTIS_R1_FIXTURES`). The hello declares the name only; the server reads it as the capability
  `env:NAME`, so a job that `requires: ["env:MENTIS_PARITY_PYTHON"]` is placed only on a node that
  provides the oracle (distaccept E-11). The node's value is the one the job gets, over any value
  the job sent for that name, and a step's argument may name it as `${NAME}`. Example (a Linux
  node with the oracle): `--job-env MENTIS_PARITY_PYTHON=/home/dev/venv/bin/python
  --job-env MENTIS_R1_FIXTURES=/home/dev/r1-fixtures`.
  A variable says only that the place is named, not what it holds: a node whose fixtures include
  R1's Brain data (`brain-copy-master`, `erasure`; Brain data never goes to a laptop) also declares
  `--capability fixtures:brain-data`, which the release qualification gate requires
  (`tools/env/environments.json` `qualification.job.requires`, B7a): the workspace's Brain-data
  tests pass only there.

Each slot keeps its workspace and build cache and reuses them: `slot-<k>/ws/<repo>` (cloned once,
then fetched, checked out detached at the job's commit and cleaned), `slot-<k>/target/<repo>`
(`CARGO_TARGET_DIR`), `slot-<k>/cache/<repo>` (`MENTIS_JOB_CACHE`: a folder outside the checkout
that its `git clean` leaves alone, for what a verification keeps between jobs, e.g. a virtual
environment), `slot-<k>/scratch` for a job with no repository (its cache folder is
`slot-<k>/cache/scratch`); each job's whole log is `logs/<operation>.log`. A step's argument may
name the node's places for the job, `${CARGO_TARGET_DIR}`, `${MENTIS_JOB_CACHE}`,
`${MENTIS_JOB_WORKSPACE}`, `${MENTIS_JOB_ID}`, and each `--job-env` name: the node writes its own
values in (never a value from the job's `env`, never any other variable; a job with no repository has no
`${CARGO_TARGET_DIR}`), so a script taking its places as arguments needs no shell and the job
names no path of the machine. Before a job starts, free space must be at least the floor: below it
the build caches and cache folders of idle slots are removed, oldest first, and never an active
slot's data; still below
it, the job is refused (`disk_floor`). A job that asks a repository the node does not declare, a
directory outside its workspace, or that carries no placement of the node's own is refused
(`unplaceable`, `invalid`) and never reaches MARS.

MARS runs the steps in the job's own process group: whatever a step leaves running is killed after
it, and the whole group at the wall-clock limit, on `_mars/job/cancel`, and when the node's link
ends. The answer comes back with where it ran (slot, log, workspace), each declared artifact's
size and SHA-256 (the bytes stay in the slot's workspace until its next job) and each declared
record's text.

## Stopping, and the owner's view

When the owner stops a request, the jobs of that request and of all work under it stop with it:
queued ones leave the queue unrun and are reported `unknown`; running ones are cancelled on their
nodes (`_mars/job/cancel`), and each is reported as its node says it ended. `GET /api/jobs` (an
owner read, as every API read on an exposed server) shows what is queued, what runs where, and
what each linked node declares for jobs.

## Keeping a node on the server's release

The server places no run or job on a linked node built from another commit than its own
(`build_differs`), so after a deploy every node is refused work until it has the new binaries. A
node started with `--binaries-root <dir>` takes them by itself, over the link it already has
(`crates/mentis-server/src/mars/node_update.rs`):

1. The release carries each platform's node binaries with their SHA-256 in `RELEASE.json`
   `nodes.<platform>` (`{commit, mars_commit, dir, files}`). The release's own platform
   (`windows-x86_64`) is its `bin/`; another is given at build time with
   `mentis_env.py build ... --node-from linux-x86_64=<dir>` (`mentis-server`, `mars`, `mentis-mcp`
   and a `PROVENANCE.json` `{"commit", "mars_commit", "how"}`; the commit must be the release's
   front and the MARS commit its MARS, and the server binary must embed the commit), or carried
   from the base release when its binaries are of the same commits.
2. When such a node links with another build, the server sends it `_mentis/update` (commit,
   platform, files), and serves each file at `GET /api/node/binaries/<platform>/<name>` to a live
   node token, over loopback or the tailnet, only from the serving release's folder. A platform
   the release does not carry is offered nothing: the node stays refused work, as before.
3. The node takes no new job, waits until the jobs it holds have ended (it never stops one),
   downloads into `<dir>/.incoming-<commit>`, checks every SHA-256 and that the new server binary
   says it is the offered commit (`mentis-server --build-commit`), moves it to
   `<dir>/bin-<commit12>`, writes `<dir>/current` (the one before becomes `<dir>/previous`; older
   folders are removed) and exits with code 4. Anything that does not check leaves it running as
   it was.
4. `mentis-server node-supervise --binaries-root <dir> -- <node arguments>` runs the node from
   `current` (its own folder until an update made one), starts it again after an update, and
   replaces `{bin}` in an argument with that folder (`--mars "{bin}/mars --log-level INFO stdio"`).
   A freshly installed build that ends otherwise within a minute is rolled back once, to
   `previous` (or, after a node's first update, to the supervisor's own folder), and listed in
   `<dir>/rejected`: the node never takes that build again, and stays on its own, refused work,
   until the server offers another. A rolled-back server offers its own, older build, and the node
   follows it the same way.

Nothing widens: the node already trusts this server and its token with the work it runs, and the
files are the release the owner deployed. Releases carry digests, not signatures; a signature
check would be a separate addition.

## A verification as a job (local CI)

Hosted CI is not used (owner, 2026-12-04): a repository's verification script (for MARS, the
local CI script that runs its former `ci.yml` steps per platform) runs as a job. The job checks
out the exact commit (`workspace`), names the platform the check is required on (`platform`),
runs the script as its step, and declares the script's result record as a `record`, so the
record (commit, platform, each step's exit) comes back as evidence on the Work, digest included.
Build caches persist per slot (`CARGO_TARGET_DIR`), as for any job. The script is the repository's
own: Mentis adds no CI logic of its own. But the commit under test never supplies its own judge
(rev2 r33 F2, the same rule the local runner follows): the job checks out an ACCEPTED commit of
the script beside the candidate (`git worktree add` into the slot's cache) and runs that copy
against the candidate's checkout.

For MARS (`ci/local_ci.py`, branch `mars-local-ci` onwards), on a node started with
`--job-repo mars=<fetch URL>` and a Python 3.12 the node's own; `<J>` is the 40-hex commit of the
accepted script (it must be on a branch or tag the node fetches):

```
submit_job {what: "MARS local CI <commit>", workspace: {repo: "mars", commit: "<40-hex>"},
  platform: "windows-x86_64",                       # the required platform; linux-x86_64 = readiness
  steps: [{name: "judge", argv: ["git", "worktree", "add", "--detach",
                                 "${MENTIS_JOB_CACHE}/judge/${MENTIS_JOB_ID}", "<J>"]},
          {name: "local-ci", argv: ["python", "${MENTIS_JOB_CACHE}/judge/${MENTIS_JOB_ID}/ci/local_ci.py",
          "run", "--tree", ".", "--work", "${MENTIS_JOB_CACHE}/local-ci", "--target-dir", "${CARGO_TARGET_DIR}",
          "--records", ".local-ci/ci-record.jsonl"]}],
  records: [".local-ci/ci-record.jsonl"], wall_clock_s: 5400, cpus: 6}
```

Both steps are judged inside the job's workspace (a local `git` write and a build/test script), so
under task consent the job runs without asking; under ask consent (a run whose owner set no mode) the owner is asked once for the job. The judge's checkout is per job (its id), in the
slot's cache folder, which the disk floor removes only while the slot is idle.

(`python` is a bare interpreter name the node finds on its own PATH -- `python`, `python3`,
`python3.12`, `py`, with or without `.exe` -- or `py -3.12` as two arguments on Windows; never a path,
so never a program from the checkout.) The script's virtual environment and run folders stay in the slot's cache folder and its
cargo target in the slot's build cache between jobs; `.local-ci/` is ignored by MARS's `.gitignore`,
so the record file in the checkout leaves the tree clean, and the checkout's `git clean -fdx` makes
it new for each job (exactly one record).

The acceptance gate reads a records file on the release machine (`acceptance.ci.records` in
`tools/env/environments.json`). `python tools/env/ci_from_job.py --brain <the server's Brain dir>`
(read-only) appends each job's record to it, only when the report is the server's own
(`reported_by: mentis-job`), the text matches the size and SHA-256 the node reported, the record's
commit is the commit the job checked out, its repo the job's repository, and its platform the
target triple of the platform the job was placed on (`windows-x86_64` = `x86_64-pc-windows-msvc`).
It also requires the pinned-judge form word for word (rev2 r33b F1: `local_ci.py`'s argparse takes
abbreviations such as `--rec` or `--allow-d`, and a `--python`): the two steps above and nothing else,
the second exactly `<python> <judge>/ci/local_ci.py run --tree . --work ${MENTIS_JOB_CACHE}/local-ci
--target-dir ${CARGO_TARGET_DIR} --records <record path>` with `<python>` as above, both steps in the
checkout (`cwd` `.`), the job's `env` only the quiet settings `jobs/judged.rs` lets through unasked,
and the candidate commit -- which must be in the local clone -- tracking no file at the record path
(a committed file there survives `git clean -fdx` and `.gitignore`). It reads the script at `<J>` from a local clone
(`--judge-repo mars=<dir>` or `acceptance.ci.repos[].judge_repo`): its SHA-256 must be the record's
`script_sha256` (over LF line endings) and that of the repository's CI script
(`acceptance.ci.repos[].script`) at a head with a current reviewer ACCEPT -- the gate's own judge,
`acceptance.accepted_scripts`, so a job-run record and an R11-run record pass the same test and
withdrawing the ACCEPT withdraws the script. With no script named or no accepted head nothing is
imported, so a record the candidate's own script wrote never counts. A record saying "passed" from a job that did not succeed
is appended as "failed". Each line keeps `via` (operation, report act, node, job result, record
SHA-256, judge commit, accepted head); an operation already imported is skipped. `--operation <id>` imports named jobs; `--dry-run` shows what it would append.

## Not in this release

- A verification job runs the candidate's own build and test code (that is what it checks), on the
  node as on the R11 runner: code that outlives its step could still touch the record file the judge
  wrote. The import checks hold the job to the accepted judge and its exact form; the reviewer's
  ACCEPT of the candidate head stays the gate's second requirement for that reason.

- Artifacts are reported by digest, not carried back: a later job on that slot, or the node's
  owner, reads them there. Only small text records come back whole.
- A hand-started CLI session is not offered `submit_job` (it is not resumed by a report); a
  dispatched Builder or Reviewer run is, when the owner's authority on its Work names `submit_job`.
- A step is judged on the server, which can't see the node's filesystem: links inside the node's
  checkout are not followed by the judgement (the reader's realpath sees no such files), and a
  program a step runs from the checkout (a script, a test) does what its code says, exactly as the
  same command in the run's own shell would.
