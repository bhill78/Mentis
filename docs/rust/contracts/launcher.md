# Contract: the launcher

Code: `crates/mentis-server/src/launch.rs`, the names and the state file. P1.5 builds `mentis-launch` and the Python side. The installer package (branch `installer-from-main`) consumes this contract and builds nothing of it.

## M1: the front is MARS's parent (2026-11-28)

What changes from the order below (`crates/mentis-server/src/mars`, `MIGRATION-PLAN.md` M1):

- **The front gets `--mars <command>`** (the given `--mars`, else `MENTIS_MARS_COMMAND`, else
  `mars stdio`). Python no longer gets `--mars`; it gets `MENTIS_MARS_RELAY=http://127.0.0.1:<public
  port>/private/mars` and reaches MARS through the front (`POST /private/mars`, loopback with the
  boot secret, `Upgrade: mentis-acp`, then ACP as on `mars stdio`).
- **Order (integration line, with M2):** the front is started first, so the relay is there when
  Python first asks for MARS; with `MENTIS_WRITE_DOOR=rust` its write door is waited for too, since
  Python's start writes through it. Then Python, with `MENTIS_MARS_RELAY` and, door on,
  `MENTIS_WRITE_DOOR_AT`; then Python is waited for (240 s) and `GET /api/server` through the front
  in its status-only `X-Mentis-Readiness: 1` form
  (30 s). A failure of either stops both; with the door on, a front that refuses starts no Python.
- **MARS is started once per relay connection when none is running**, never by a timer. If it exits,
  every relay closes and Python's next call opens a new connection, which starts it once.
- **A front stop now ends active runs:** MARS's stdin closes with the front. `deploy-front.ps1`'s
  standing yes for a front-only release (no run active) still holds; with runs active it asks, and the
  owner must know the runs end. (Before M1 a front restart cost a run only the calls in the gap.)
- **M4:** with `MENTIS_DISPATCH=rust`, Rust owns production dispatch and publishes its live marks
  directly. Python's `_mentis/live` sender is deleted and stale notifications are ignored.
- **`--mars` is required of the front** (2026-11-28): a front without it refuses to start, exit 3, in
  words. MARS is started only when a relay client connects, so a front nobody relays to (a test's,
  a tool's) never runs the command it was given. Step 4 below gives `--mars` always.
- **The snapshot poller is removed (done, 2026-11-28).** The front holds live run state itself and
  never asks Python for it, so Python has no `/private/live` route any more
  (`contracts/live-snapshot.md`).

## What it is

`mentis-launch` starts both processes **as siblings,** says they answer, and exits. **Nothing restarts either one,** and no process watches the other, with the one exception R3 adds (below, "R3: the watch and the claim"). If Python dies, owned routes keep answering, forwarded routes answer 503 with the reason, and the owner restarts it. That is why this isn't the supervision `AGENTS.md` rules out, and why Python running beside the front needs no exception to it.

```
mentis-launch <brain>
    --port 8760 [--host 127.0.0.1] [--private-port 18760]
    --workspace <dir> [--writable-root <dir>]... [--mars <command>]
    --python <python.exe> --code <dir holding mentis/>
    [--front <mentis-server.exe>] [--dist <Fluid's dist>] [--route-table <file>]
    [--run-dir <dir>]
    [--attached | --foreground] [--upstream <loopback url>]
    [--only front|python]
mentis-launch stop [--run-dir <dir>] --front
mentis-launch recover [--run-dir <dir>]
```

| Argument | Rule |
|---|---|
| `<brain>`, `--port`, `--host`, `--workspace`, `--writable-root`, `--mars` | As `python -m mentis.web` takes them. `--host` and `--port` are the **public** address, which `tailscale serve` and every bridge already point at |
| `--private-port` | Default public + 10000. Always bound on 127.0.0.1. In use: refuse, don't pick another |
| `--front` | Default: `mentis-server.exe` beside `mentis-launch.exe` |
| `--dist` | Fluid's build. Default `MENTIS_FLUID_DIST`, else `<code>/apps/fluid-web/dist`, as `conversation/render_check.py:47` |
| `--run-dir` | Default `%LOCALAPPDATA%\Mentis\run\<port>`; on POSIX, with no LOCALAPPDATA, `$XDG_STATE_HOME/Mentis/run/<port>` (else `~/.local/state/...`). **Never in the Brain** |
| `--attached` | Stays running as both processes' parent, until killed, doing nothing else. For tests and the bench only: their process accounting works by tree |
| `--foreground` | **POSIX only** (refused on Windows, and with `--attached` or `--only`). Stays as a service manager's main process: see "`--foreground`" below. For `packaging/linux/mentis@.service` |
| `--upstream` | **For row J's J6 and J7 only.** What step 4 gives the front as `--upstream`, in place of the private port, so `tools/r1/door_recorder.py` can stand between the front and Python. Only `http://127.0.0.1:<port>`; anything else is refused. Python, the wait in step 3 and the state file don't change, and it isn't remembered: `--only front` takes it again or goes direct. Installers and deploy scripts never pass it. P1.5 builds it, and it changes nothing without it |
| `--only` | Start one side, using the existing state file's secret and ports. For a front-only deploy, or restarting a dead Python |

Absolute paths only: nothing is found through `PATH`, because the bench strips `PATH`. Both processes inherit the launcher's environment, so what DAY-TO-DAY's launcher sets today (`MENTIS_MARS_COMMAND`, `MARS_BACKENDS_FILE`, `PYTHONIOENCODING`) reaches Python as it does now.

## The order

1. **Look.** Public or private port in use: refuse, exit 3, in words. No state is written.
2. **Secret.** `secrets.token_urlsafe(32)`'s equivalent, unless `--only`.
3. **Python:** `<python> -m mentis.web <brain> --host 127.0.0.1 --port <private> --answers-at http://<host>:<port> --workspace ... [--mars ...]`, cwd `<code>`, with `MENTIS_BOOT_SECRET` in its environment. It refuses as it always has, exit 3, and `.mentis.serve.lock` stays Python's to write and to hold for its life; from R3 the front's tail also holds it shared, for moments (below). From R3 it can also refuse because it couldn't claim the Brain (below). Wait for `GET /api/server` with `X-Mentis-Readiness: 1` on the private port, up to 240 s, the bench's own limit: a large Brain's start is slow. This status-only form answers `{"ready": true}` without computing checkout identity; an ordinary `/api/server` request keeps the full observed diagnostic.
4. **Front:** `<front> <brain> --host <host> --port <port> --upstream http://127.0.0.1:<private> --dist <dist> --mars <command> [--route-table <file>]`, with `MENTIS_BOOT_SECRET` and `MENTIS_CODE_ROOT` (`<code>`, from which the front reads once what the server runs: `BUILD.json`'s commit, else the checkout's HEAD) in its environment. Wait for the same status-only `GET /api/server` through it, up to 30 s; because this route is forwarded, that still proves Python answers behind the front.
5. **Say so.** Write `<run dir>/launch.json` (below), atomically, readable by this user alone (`mentis/readonly.py:259`'s `keep_to_user`, before any secret goes in). If that can't be done: refuse. Print one line, `Mentis on http://<host>:<port>`, and exit 0.

**A start that fails stops what this invocation started,** then exits 3 with the reason. It isn't recovery: nothing has been handed over yet, and no half-server is left behind. After step 5 it touches nothing.

**Surviving the launcher.** Both processes must outlive the launcher and whatever started it, with no console attached and output appended to `<run dir>/front.log` and `<run dir>/python.log`, each through its log writer ("Logs", below). On Windows, `deploy-front.ps1`, `rollback-to-python.ps1` and `cutover.ps1` start what they leave running through `Win32_Process.Create`, as `mars-switch` does, to leave any job the caller is in (`Start-Outside`, `docs/cutover/launch-common.ps1`). `CREATE_NEW_PROCESS_GROUP` doesn't do that: **the launcher run directly stays in its caller's job, and so do both processes.** Whatever may be in a job starts it the same way. The POSIX path is `setsid`.

## `--foreground`

For a POSIX service manager (systemd, `packaging/linux/mentis@.service`), which owns the process tree and decides about restarts. The order, the refusals, the journal and `launch.json` are as above. What differs:

- **Where they run.** Both processes, and their log writers, stay in the launcher's session (as `--attached`), each in **its own process group,** so a terminal's Ctrl-C reaches the launcher alone and a group kill of Python takes what Python started (MARS) with it. `NOTIFY_SOCKET` is removed from their environment: only the launcher talks to the service manager.
- **Ready** is said three ways at step 5: the one line on stdout, and `READY=1` (with `MAINPID` and a `STATUS`) to `$NOTIFY_SOCKET` when there is one, so `Type=notify` returns from `systemctl start` once both answer.
- **Logs** still go to `front.log` and `python.log`, bounded; each log writer also echoes them to the launcher's stdout, the journal. The log writers ignore SIGTERM, SIGINT and SIGHUP: they end with their pipes.
- **Asked to stop** (SIGTERM, SIGINT or SIGHUP): `STOPPING=1`; the front's planned stop (`POST /private/stop`, draining up to `DRAIN_LIMIT`), then SIGTERM to Python, which closes the store and gives up the Brain's locks as on Ctrl-C (`mentis.web.main`, POSIX), up to 30 s; whatever of either is left then is ended with its group. `launch.json` is removed and the launcher exits 0. Asked while still starting, it is a start that fails: what it started is stopped, exit 3.
- **Either process exits by itself:** the other is stopped the same way and the launcher exits **1**, which is not 3, so the service manager can tell a crash from a refusal.
- **It restarts nothing.** It wakes only on a signal (a stop, or SIGCHLD), never on a timer, and looks at no record. Whether anything is started again is the service manager's `Restart=` policy, which is the owner's decision; the unit bounds it (`StartLimitBurst`) and never restarts a refusal (`RestartPreventExitStatus=3`).
- **Python under it is unbuffered** (`PYTHONUNBUFFERED=1`, POSIX, every mode): through a pipe its stdout was block-buffered, and a Python ended by a signal lost its last lines.

## Logs

`front.log` and `python.log` are bounded (2026-11-25; before, they grew without limit: 231 MB and 173 MB in production). Code: `src/logs.rs`; tests `logs::tests`.

- **A process's stdout and stderr go to a pipe, not the file.** Before starting it, the launcher starts itself as `mentis-launch log-pipe <log>`, with the pipe's reading end as its stdin, detached the same way as the process (`--attached`: in the launcher's tree). That writer is the only one writing the file.
- **Rotation:** once the file has reached 20 MiB (`MOST_LOG_BYTES`), at the next line's end, `<log>` becomes `<log>.1`, each older one moves up one, and `<log>.3` (`OLD_LOGS_KEPT`) is the last kept. A file that can't be renamed (held open without sharing delete) is copied to `.1` and emptied. Because it rotates between lines and is the file's only writer, no line is split or lost; a line that never ends is cut at twice the size, so the bound holds whatever is written: at most four files of about 20 MiB.
- **It never holds the server up.** It reads its pipe to the end whatever happens to the file: a write that fails is dropped and the file opened again on the next one, and a log it can't open at all is read into nothing.
- **What it is not.** It watches nothing and restarts nothing. It isn't in the journal or `launch.json`: it holds no port and no lock, and it ends by itself when the last process that can write to its pipe has ended (the process and anything of its own that inherited its output), or, if the launcher dies before starting the process, when the launcher's end closes. A refusal that quotes a process's log waits up to 2 s for its writer to finish once the process has exited.
- **Cost:** one small process per log, one pipe hop per write.

## The state: `launch.json`

`<run dir>/launch.json`, `LaunchState` in `launch.rs`. It is the only state a later `--only`, `stop` or script needs: what used to be a second file, `launch-args.json`, is its `started_with`, so the two can't disagree and there is no moment when one is written and the other isn't.

| Field | What |
|---|---|
| `format` | 1. Any other is refused by whoever reads it. There is no reading of older forms: nothing has shipped with this file |
| `brain`, `public_host`, `public_port`, `private_port`, `answers_at` | As started |
| `secret` | See "The secret" |
| `front`, `python` | Each `{pid, start_time, executable, log}`. **`pid` and `start_time` together identify the process,** because a pid can be reused and a reused one can be the same interpreter: nothing is stopped by pid without comparing `start_time`. Windows: its creation time as a FILETIME, as `Process.StartTime.ToFileTimeUtc()` reads it. Linux: `/proc/<pid>/stat`'s field 22 |
| `started_with` | `{python, code, workspace, writable_roots, mars, dist, route_table}`, what a later start needs. An `--only` overrides what it is given and rewrites the file. `--upstream` is deliberately not here |

**Permissions:** this user alone, set before anything is written to the temporary file that's renamed over it. **Written** whole by step 5 and by each `--only`, and removed by a rollback. Installers don't depend on its fields.

## A launcher killed part way

Python and the front are detached before `launch.json` can say so, so a launcher killed in between would leave a process that may hold the Brain and that nothing has a record of. So from before the first process until `launch.json` is written there is a journal, `<run dir>/launch.starting.json`, this user's alone. It is lines of JSON, appended to one file held open: `{format, launcher: {pid, start_time}}`, then a `{pid, start_time}` for each process. A line a kill cut short says nothing, and neither does a file with no first line.

- **Each process is on record before it runs.** On Windows it's created suspended, added to the journal, then let run. A kill between those leaves a suspended process that nobody has a record of, and which holds no port and no lock. On POSIX the journal is written just after the process starts, with nothing to hold it, so a kill exactly there leaves it unrecorded.
- **Creating the journal is the claim on the run directory:** it's made only if it isn't there. A launcher finding one written by a launcher still alive refuses, by name.
- **It goes when the start ends,** by publishing `launch.json` or by a start that fails stopping what it started.
- **What finds one, from a launcher that has died:** every recorded process gone, or all of them already in `launch.json`, because the kill landed between saying so and tidying up: it is cleared, and the command goes on. Otherwise a full start, `--only`, `stop` and both scripts refuse, naming what's still running and this command.
- **`mentis-launch recover`** stops the journal's processes that are still themselves, each with its tree, and removes it. **It doesn't start anything,** and nothing runs it by itself: stopping a Python is the owner's decision each time, and the front may already have answered somebody. A start is the next thing they run.

Under `--attached` the journal is the same. A killed tree leaves it with nothing alive, and the next start clears it.

## The secret

- **One per full launch.** It travels in `MENTIS_BOOT_SECRET`, **never on a command line,** where any local user could read it from the process list.
- **It outlives a front restart.** Python keeps it for life, so a restarted front takes it from `launch.json`. `--only python` also reuses it, so a Python restart doesn't strand a running front. `stop --front` reads it there too. These are why it is on disk: each is a new process with nowhere else to get it. It leaves Python's environment once read, so nothing Python starts inherits it.
- **What it proves:** that the sender could read `launch.json`, or was given it by the launcher. It doesn't prove the sender is the front. It guards `/private/*` and the trust in `X-Mentis-Peer`. Reading the run directory grants access to the private Magnet-extract protocol. A holder of its secret can cause validated append-only Magnet-extract writes naming any existing Participant, and Python cannot verify that valid submitted page content came from an actual M1 retrieval. The secret grants no other record operation: every other effect still passes the grant check, which looks at neither header.
- **What it gates (`docs/magnets/M1-contract.md`, "Manual activation").** The boot secret gates a narrowly defined append-only Magnet-extract write protocol, not merely front-process control. Anyone who can read the run directory and obtain that secret can submit a forged private Magnet extraction and cause validated record writes naming **any existing Participant** as author. Python still applies the private protocol's structural, semantic, identity-existence, and atomic-write validation. It cannot, however, verify that otherwise valid page content was produced by a real Rust M1 retrieval rather than forged by the secret holder. The secret grants no other record operation and no general record API. Protecting run-directory readability is nevertheless required because possession of the secret independently conveys this Magnet-extract write authority.
- **Since round 4 (C1) the secret alone writes nothing.** Both private activation steps also need the owner's live session (`mentis.owner_auth`), which the front carries on from the public request's `Cookie` and `Authorization` and Python checks before anything else (`docs/magnets/M1-contract.md`, "The owner's authentication"). A holder of the secret without an owner session is refused 401 and nothing is read or written. What is said above about forged page content still holds for a caller that has both: the secret and a live owner session.

| Against | Can it hold the secret? | So |
|---|---|---|
| **Anyone through the public port** | No: the front strips any inbound copy | It can't claim a peer or reach `/private/*` |
| **Anyone off this machine, at the private port** | No, and it can't connect: always bound on 127.0.0.1 | |
| **Another Windows user on this machine** | No: `launch.json` is this user's alone, and the environment of this user's processes isn't theirs to read. An administrator is not held off | It can't claim a peer, read the snapshot or stop the front. It can connect to the private port and is a loopback peer there, as on Python alone |
| **Any process running as this user** | **Yes. This is not defended, and the secret can't defend it** | It can present the secret, claim any peer, stop the front and forge Magnet-extract writes naming any existing Participant |

**Why the last row is out of scope and not a hole.** Holding the secret gets a process of this user nothing it doesn't already have. A claimed peer reaches one thing, `sources/picker.py`'s loopback check, which that process's own socket already passes, and any other claim only refuses the caller. `/private/stop` ends a front it could `taskkill`. It can read the Brain's files too, whoever serves them, and write them, so a forged Magnet extract is a write it could already make. `tests/front/test_python_side.py` holds the part that can be run: the same picker answer and the same 403 from `/api/worker`, with the secret and without. One limit follows: an agent sandboxed to less than this user's rights gets from the secret whatever its sandbox lets it read. The agent's grant still decides its ordinary public operations. Possession of the boot secret separately grants the narrowly bounded Magnet-extract write authority described above; it grants no other record operation. So if that agent can read the run directory it can forge such a write as well as stop the front, which is why the run directory stays out of workspaces.

## The peer

| Who | Does |
|---|---|
| **Front, on every forwarded request** | Removes any inbound `X-Mentis-Peer` and `X-Mentis-Boot-Secret`. Adds `X-Mentis-Peer: <socket peer>` and `X-Mentis-Boot-Secret: <secret>`. The value is the peer IP alone, as `self.client_address[0]` is |
| **Python** | Believes `X-Mentis-Peer` only when `X-Mentis-Boot-Secret` equals its secret, by constant-time compare, and only when it has one. Otherwise it uses the socket peer and ignores the header. Python alone has no secret and behaves exactly as today. In all cases the value goes where `self.client_address[0]` goes today (`web/__init__.py:6914-6926`), and that is the only place |
| **Picker** | `sources/picker.py:103-108` is unchanged. It gets the true peer |

## `answers_at`

`python -m mentis.web` gains `--answers-at <url>`, default today's `http://{host}:{port}`, passed to `_State` at `web/__init__.py:7135`. So agents are told the public address and their calls pass through the front. `/api/server` keeps reporting the public host and port, because it reads `answers_at` (`:2054`). So does the picker's loopback check on `answers_at` (`sources/picker.py:105`).

**`.mentis.serve.json` will say the private port** (`:7129`). It is only ever used for the second-server refusal message (`spine/brainlock.py:216`), so nothing breaks. The message will name 18760; leave it.

## `/private/*`

| Where | What |
|---|---|
| **Public port** | The front answers `/private/*` itself and **never forwards it**. `POST /private/stop` is honoured only from a loopback peer with the secret. Everything else is 404 `{"error": "no such semantic surface"}`. That is a listed difference from Python alone, where such a GET returns `index.html` |
| **Private port** | Python answers, only with the secret, the grant pull (from R3) and a Magnet's activation: exactly `POST /private/magnets/<id>/activate/preflight` and `POST /private/magnets/<id>/activate/commit`. Without the secret they answer 403 `{"error", "kind": "PermissionError"}`, and Python alone has none of them, so there they keep their 404. `/private/live` is gone (M1): it is 404 with or without the secret. On the methods Python handles, OPTIONS, GET and POST, anything else under `/private/` is 404. HEAD, PUT and DELETE have no handler in Python at all, and keep their 501 |

## Stopping

- **Planned front stop:** `mentis-launch stop --front` sends `POST /private/stop` with the secret. The front stops accepting at once, finishes what it has forwarded, up to `DRAIN_LIMIT` (35 s; the worker's own limit is 30 s), and exits 0. **Processes survive; a run may be affected:** a call in the gap fails, and the agent may change course (`docs/rust-front-restart.md`).
- **Python:** as today, by `taskkill` of its tree. Ends live runs. **Owner's decision each time** (Turn #1025).
- **The Brain's locks** die with their process in every case.

## Deploying (P1.5)

`docs/cutover/deploy-front.ps1` replaces the front, and `docs/cutover/rollback-to-python.ps1` goes back to Python alone. Both are scripts a person or agent runs: nothing watches or retries.

**`deploy-front.ps1 -Front <binary> [-RunDir <dir>] [-YesWhenIdle]`:**

1. **Lists active runs,** from `GET /fluid/api/runs` through the running server.
2. **None active:** with `-YesWhenIdle` it goes on, which is how the owner's standing yes for an accepted front-only release is used (Turn `ent-a60e9f7e22b4`). Otherwise it asks.
3. **Any active, or the list can't be read:** it prints them, or says it couldn't read them, and **asks,** with `-YesWhenIdle` or without. Answered no, or with nobody to answer, it changes nothing and exits 3.
4. **Lists again** immediately before stopping, and goes back to step 3 if a run started since. A run can still start after that: the list is a moment, not a lock.
5. **Stops the front** with `mentis-launch stop --front`, then starts the new one with `--only front`, and waits for it to answer.
6. **Says what changed,** in a line for the owner's report: old and new binary digest, and the gap.

It never restarts Python. A release that needs that isn't front-only, and goes back to the owner (Turn `ent-9a3dff0b382f`, item 4). Whether a release is accepted isn't something the script can know: whoever runs it answers for that. **A front that is already dead:** it refuses, having changed nothing. It isn't a recovery path, and `--only front` is. **A new front that won't start:** it says the front is down and how to start the previous binary, with Python and `launch.json` as they were.

**`rollback-to-python.ps1`** stops only the Python `launch.json` identifies by pid and start time. A pid that isn't that process is left alone and said so. If something else holds the private port, it refuses before stopping anything, because Python alone couldn't then be what answers.

## The worker's transport (P1.5)

Telling apart what `_over` can already tell apart (`worker.py:6693-6737`). **No retry is added:** `docs/rust-front-restart.md`, cases A and B. The exact words are frozen in `tests/front/restart_messages.json`, and `R1-acceptance.md` names the run before they change, P1.5-J4-before.

| What the call meets | Answer |
|---|---|
| Connection refused, or the request couldn't be sent: a `URLError` | Unchanged, `NoOwner`. Nothing was done, so it is true |
| Reset after sending, or a reply cut short: a bare `OSError`, `http.client.IncompleteRead`, or a reply cut in its head (below) | The result is unknown, in the frozen words of entries `B-sent` and `B-reply`, which take the timeout's "It may still have done it". Never "nobody answered" |

**A reply cut in its head is told apart by its framing.** A status line with no end of line raises `BadStatusLine`. Headers with no end raise nothing, because `http.client` takes the end of the stream for the end of the headers, so what arrives is a status, no `Content-Length`, no chunking, and nothing in the body. Those are the cut. A reply with bytes in its body, or whose head said how long the body is, or whose status line ended and made no sense, isn't: it says what it always did, and is pinned, so a whole 200 that isn't JSON still raises `JSONDecodeError`. A complete head saying `Content-Length: 0` looks the same as one cut just after that header, and is not called a cut. Neither server sends it here, since a worker's reply is never empty.

## What the installer takes from this

1. **Ship** `mentis-launch.exe` and `mentis-server.exe` side by side, with `mentis/` and Fluid's `dist/`, and a Python to run it until R8.
2. **Start** by the one command above. It needs nothing else on `PATH`.
3. **Ready** when the launcher exits 0. Exit 3 means refused, with the reason on stderr.
4. **Don't depend on** the private port's value, `launch.json`'s fields, or either log's contents.
5. **New-Brain setup** stays the installer's and runs before this, as now: `python -m mentis.bootstrap` (`mentis/bootstrap/README.md:73-78`). Startup seeds nothing.

Until the launcher exists, a build from main still starts by `python -m mentis.web`, and that keeps working: Python alone stays a complete server until the first retirement, and the first retirement waits for every launch path to move (plan, section 3).

## R1's Python changes, all of them, all P1.5's

1. `--answers-at`.
2. The trusted peer.
3. `GET /private/live` (removed in M1: the front holds live state itself), and a route guard for `/private/`.
4. The worker's transport wording. No retry.

Each leaves Python alone behaving exactly as it does today.

## R3: the watch and the claim

`docs/rust/R3-mirror.md`, section 4, has the design. The launcher's own code, arguments and `launch.json` don't change for either.

**The watch: the exception to "no process watches the other", in the owner's terms (Turn `ent-35d399218b85`).** The front may hold and inspect a Python process handle or pidfd **solely to validate the lifetime of mirrored authorization state.**

| | |
|---|---|
| **What it may do** | Open the handle (`PROCESS_SYNCHRONIZE`, or `pidfd_open`), hold it for one boot, ask without blocking whether the process has ended, and on that answer forward a read and discard the mirror |
| **What it may never do** | Restart, signal, recover or supervise Python. It doesn't wait on the handle or report on it, and starts nothing from it |
| **Nothing else may use it** | No route, log, health report or other decision reads it. If mirrored authorization goes, the handle goes |

**The claim.** Three more of Python's files beside `.mentis.serve.lock`: `.mentis.sole.lock` and `.mentis.owner.lock`, each held exclusive for a Python's life, and `.mentis.claim`, which says whose boot owns the Brain. A Python of this build on a mirrored Brain holds `.mentis.serve.lock` shared rather than exclusive, and takes the others before it binds anything. The front opens `.mentis.claim`, `.mentis.serve.lock` and `.mentis.owner.lock` read-only, and holds the first two shared from before its last check until the whole answer has been handed to the socket, or the connection aborted.

- **It isn't a watch.** It has no handle on a process, and all a lock tells the front is whether a read may be answered from the mirror.
- **It isn't supervision.** Neither process signals, starts, stops or reports on the other, and neither retries anything.
- **It is one way the front can affect Python.** A starting Python of this build waits, up to `CLAIM_WAIT`, for tails to finish or the last owner's handles to close, then exits 3 in words. A front stopped in a tail, or a last server that won't finish dying, can reach that limit. So can file-access failures and lock starvation, which aren't addressed (`R3-mirror.md`, section 4, the costs). The owner resumes or ends it and starts again, and no process is touched by the other.
- **`CLAIM_WAIT`, `CLAIM_POLL` and `SEND_BOUND` aren't part of this contract.** They are implementation constants set from measurement (`R3-mirror.md`, Timings), with `CLAIM_WAIT` longer than `SEND_BOUND`.
- **A client can be cut off.** A mirrored answer the client doesn't take within `SEND_BOUND` ends in a reset, so it never sees a complete success, which is new beside Python alone. Handing an answer to the socket isn't the client having received it.
- **A Python from before R3 under a running R3 front.** It takes only `.mentis.serve.lock`, exclusive. A tail in progress makes it refuse at once, as for a second server. Once it holds the lock, every tail forwards, so the old token is never answered from the mirror, and nothing depends on the order of steps. Stopping the front first, as `rollback-to-python.ps1` does, still gives the clean start. A release that takes no lock at all, from before `brainlock`, isn't covered by this, and isn't a rollback target.
- **Python alone:** on a Brain never mirrored, nothing changes. Once `.mentis.claim` exists, a Python of this build claims at each start, with nobody to wait for.

**R3's Python changes, beside R1's above:** the grant mirror's push, its two private routes, the claim, the serve lock's shared mode on a mirrored Brain. R1 and R2 change nothing for any of them.
