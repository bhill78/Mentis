# External activity (External Coordinator)

The Operations **External Coordinator** surface shows what happens on the fleet's machines
outside Mentis Work: development lanes, node job logs and scripts, CLI sessions and release
folders. It is the port of the Antigravity original's `collect_external_coordinator_records`
(`reference-exact/prototype/server.py`), which read these from Legion-local files. External
observations never become Work, never create Work and never stand in for native records.

## How it is collected (2026-12-07)
It uses the established bounded node-collection approach: the same path as a node's machine
measurement (`mars/machine.rs`), with freshness measured on the exported data itself (below).
freshness rules as a node's machine measurement (`mars/machine.rs`).

1. **Producer (separate process, per machine).** `mentis-server external-export` reads the
   machine's own files, the same ones the original read, and writes up to four fixed-name,
   metadata-only exports into one export directory (`mars/external/export.rs`). It is the only
   part that writes, and it writes only those exports (temporary beside each, then rename).
2. **Collector (node or server, read-only).** A machine is given that directory as its
   external-activity root: `mentis-server node ... --external-root <dir>` on a linked node, or
   `MENTIS_EXTERNAL_ROOT=<dir>` for the server's own machine. Every `machine::REFRESH` (60 s) it
   reads the four exports through the bounded, no-follow, size-capped readers
   (`mars/external/paths.rs`, `manifests.rs`) within one cycle budget, and makes one validated
   report (`external::collect_root`).
3. **Carriage.** A node reads its root in the background, each read bounded (12 s; a read still
   blocked after that is reported `{"rejected": "timeout"}` and no second read starts until it
   ends), and puts the latest report in the hello it already re-sends every 60 s over its existing
   link (`"external"` in `_mentis/node`). The first hello of a link waits at most 2 s for the first
   read; an optional observation never gates the link. No new listener, method, port or
   credential. A node with no root says `"external": null`; before its first read, and from a node
   of an earlier build, the key is absent ("unknown").
4. **Server.** On each hello the server keeps the report only if it validates whole and fits
   256 KiB (`external::admit`), else `{"rejected": ...}`; never part of one. It keeps the time it
   arrived. The server's own machine is read by a background task of the front, off the async
   workers, when `MENTIS_EXTERNAL_ROOT` is set.
5. **View.** `GET /fluid/api/operations/board` (behind its existing owner door) carries
   `external` (`handlers/ops_board.rs::external_view`): per machine a `state` —
   `reported`, `not_configured`, `unknown` (that build reports none, or none arrived),
   `offline` (not linked; nothing held), `rejected` — and each reported source with the age of
   its **data**: the hello's age plus the export's own age when the node read it (its producer's
   `written_at`, else the file's modification time; both on the node's clock). `fresh` under
   300 s, else `stale`; a machine is as fresh as its oldest source. A stopped producer therefore
   shows stale however often its node says hello. Sources past 1 MiB in one snapshot are left out
   and the view says how many (`truncated`, `omitted_sources`). Nothing is
   read at request time. `External.tsx` shows the machines, then lanes, job logs and scripts,
   CLI sessions and releases, each row naming its machine; the signal strip, rail place, dock
   button and Monitor tile open or summarise it. A machine that did not report is shown as
   such, never as zero.

## Producers on the fleet

Source inspection of the original on Legion (`C:\Work\mentis-kanban-observer\server.py`,
2026-12-07) found these producers. None writes the exports itself; `external-export` converts:

| Original read | Machine / where | `external-export` flag | Export |
| --- | --- | --- | --- |
| `\\wsl.localhost\mentis-test\home\dev\src\lanes\*` (40 Git lanes: `.git/HEAD`, tail of `.git/logs/HEAD`) | Legion, WSL distro `mentis-test`, `/home/dev/src/lanes` | `--lanes /home/dev/src/lanes` | `lanes-v1.json` |
| `C:\MentisTest\jobs\logs\opr-*.log`, `C:\MentisTest\jobs\laptop-job-*.sh` | Legion Windows node's `--job-root` | `--job-root C:\MentisTest\jobs` | `jobs-v1.json` |
| `\\wsl.localhost\mentis-test\home\dev\mentis-node-test\jobs\logs\opr-*.log` | Legion WSL node | `--job-root /home/dev/mentis-node-test/jobs` | `jobs-v1.json` |
| `C:\MentisTest\releases\*` (folder names) | Legion Windows | `--releases C:\MentisTest\releases` | `releases-v1.json` |
| `%USERPROFILE%\.claude\sessions\*.json` (Claude Code live sessions) | Legion Windows (the original's own machine) | `--claude-sessions %USERPROFILE%\.claude\sessions` | `cli-v1.json` |
| `node.log` tails of the two Legion nodes | Legion | not carried | — |

The same sources exist on R11 (the server host: `%USERPROFILE%\.claude\sessions`,
`C:\Work\Mentis-env\releases`) and can be exported for the server's own machine. Other nodes
(e.g. R7) report `not_configured` until given a root.

What the original showed that is deliberately not carried: node log tails (log text; link
state is already native in Machines), the reflog message (only its action word, e.g.
`checkout`, is kept), a commit found in a job log's first bytes (logs are never opened), and a
CLI session's working directory, name/title, host domain and socket path.

## What each export holds

`external-export` reads all sources read-only and bounded. Every file is opened beneath its
configured source root without following a link at **any** component (`paths::open_beneath`:
POSIX `openat` with `O_NOFOLLOW|O_NONBLOCK` from `/` step by step; Windows reparse points refused
at each step with ancestor handles held) and must be a regular, singly linked file; a directory
is checked the same way before it is listed, and only names, kinds and times are taken from a
listing (a swap between that check and the listing can change only names and times). The
configured root's own path must contain no link. Names that are not safe ids are left out and
counted, never rewritten. On Windows these reads never get in the way of the machine's own
writers: held directory handles share read and write (files inside may be created, renamed and
removed; only the directory's own rename or deletion is refused), and files share read, write
and delete (a writer may rewrite or replace one while it is read; a torn read fails the size
caps or the strict parse and is counted, never shown). The collector's export reads use the same
handles.

Each export carries its own standing: `written_at` (seconds), `source_state` (`ready`, or
`unavailable`/`denied` when the source directory is missing or unreadable — then with no
records, read back as that state, never as an empty success), and `truncated`/`more` when its
caps (or unsafe names, unreadable entries, folders naming no commit) left entries out; `more` is
absent when that count is unknown (a listing cap of 4096 entries, a partly unreadable source).
The collector carries these as the source's `truncated`/`more` (the UI says "N of M") and its
`export_age_s`. One export that cannot be written (a leftover temporary, a rename refused) does
not stop the others; a temporary an interrupted run left behind is removed after 10 minutes.

- **Lanes** (`--lanes <dir>`): each subdirectory with a `.git` *directory* (a worktree's `.git`
  file is not followed), at most 128: `.git/HEAD` (at most 256 bytes) for the branch or the
  detached commit, and the last 4 KiB of `.git/logs/HEAD` for the commit HEAD moved to, when,
  and the action word. No Git command runs; the working tree is never listed (no dirty count).
- **Jobs** (`--job-root <dir>`, repeatable): names and modification times of the newest 12
  `logs/*.log` and 8 `*.sh` directly in it (the original took only `opr-*.log` and
  `laptop-job-*.sh`). Nothing is opened, so status is `unknown` (a node job's outcome is Mentis's
  own record, `front/jobs.rs`). A missing `logs` folder is no jobs yet; a job root that cannot be
  read makes the export `unavailable` when it is the only one, else partial.
- **Releases** (`--releases <dir>`): the newest 8 folders, with only the commit from
  `RELEASE.json` (`source.commit`) or `bin/FRONT-PROVENANCE.json` (`commit`); a folder naming
  no commit is skipped. Status `built`, producer-reported; never `serving`.
- **CLI sessions** (`--claude-sessions <dir>`): Claude Code's `<pid>.json` files (at most 32,
  16 KiB each; `.key` files are never read): session id, pid, process start (`procStart`, the
  Windows creation FILETIME; on Linux start ticks with this machine's boot id and PID
  namespace), version and update time. Status `running` because the file exists while the
  session is open; the **collector** shows it running only when the live process with that pid
  has that same start (`process.rs`); otherwise `unknown` with the process state
  (`unavailable`, `mismatch`, `exited`, `denied`).

`external-export --to <dir> [...] [--every <30..3600 s>]` runs once, or repeatedly. Each export
is checked against the collector's own strict parse before it is written; rows past 256 or
64 KiB are dropped from the end.

## Configuring a machine

Per machine: an export directory outside any Brain and outside the source trees, the exporter
running every 60 s, and the node (or server) given that directory. For example on Legion:

```
REM Legion Windows (scheduled task or beside run-node.cmd):
mentis-server.exe external-export --to C:\MentisTest\external --job-root C:\MentisTest\jobs ^
    --releases C:\MentisTest\releases --claude-sessions %USERPROFILE%\.claude\sessions --every 60
REM ...and in run-node.cmd, after `--`:  --external-root C:\MentisTest\external

# Legion WSL mentis-test (in wsl-node-run.sh, before `exec`):
$N/bin/mentis-server external-export --to $N/external --lanes $HOME/src/lanes \
    --job-root $N/jobs --every 60 >> $N/external.log 2>&1 &
# ...and on the node command line:  --external-root /home/dev/mentis-node-test/external
```

For the server's own machine: `MENTIS_EXTERNAL_ROOT=<export dir>` in the server's environment.

## Exact JSON schema

This single Draft 2020-12 schema defines the union of the four files. Each adapter accepts
only its corresponding branch. All objects reject additional properties, even when the
unknown field is called `summary`, `token` or `log`. Optional fields may be absent or null.
No arbitrary message/summary text is accepted. `producer` is a declared interface, not
authenticated provenance: `mentis_export_v1` (this repository's converter) is accepted for
every schema; `external_launcher_v1` for jobs and CLI, `release_tool_v1` for releases.

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "oneOf": [{"$ref":"#/$defs/lanes"},{"$ref":"#/$defs/jobs"},{"$ref":"#/$defs/clis"},{"$ref":"#/$defs/releases"}],
  "$defs": {
    "id": {"type":"string","minLength":1,"maxLength":96,"pattern":"^[A-Za-z0-9_-]+$"},
    "u32": {"type":"integer","minimum":0,"maximum":4294967295},
    "u64": {"type":"integer","minimum":0,"maximum":18446744073709551615},
    "time": {"anyOf":[{"type":"null"},{"$ref":"#/$defs/u64"}]},
    "commit": {"type":"string","pattern":"^([a-fA-F0-9]{40}|[a-fA-F0-9]{64})$"},
    "counts": {
      "type":"object","additionalProperties":false,
      "required":["passed","failed","skipped","errors"],
      "properties":{"passed":{"$ref":"#/$defs/u32"},"failed":{"$ref":"#/$defs/u32"},"skipped":{"$ref":"#/$defs/u32"},"errors":{"$ref":"#/$defs/u32"}}
    },
    "identity": {
      "oneOf":[
        {"type":"object","additionalProperties":false,"required":["platform","created_filetime"],
         "properties":{"platform":{"const":"windows"},"created_filetime":{"$ref":"#/$defs/u64"}}},
        {"type":"object","additionalProperties":false,"required":["platform","boot_id","pid_namespace","start_ticks"],
         "properties":{"platform":{"const":"linux"},"boot_id":{"type":"string"},"pid_namespace":{"$ref":"#/$defs/u64"},"start_ticks":{"$ref":"#/$defs/u64"}}}
      ]
    },
    "process": {
      "type":"object","additionalProperties":false,"required":["pid"],
      "properties":{"pid":{"$ref":"#/$defs/u32"},"identity":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/identity"}]}}
    },
    "lane": {
      "type":"object","additionalProperties":false,"required":["id","detached"],
      "properties":{
        "id":{"$ref":"#/$defs/id"},
        "branch":{"anyOf":[{"type":"null"},{"type":"string","maxLength":200,"pattern":"^[A-Za-z0-9_][A-Za-z0-9._/-]*$"}]},
        "head":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/commit"}]},
        "detached":{"type":"boolean"},
        "moved_at":{"$ref":"#/$defs/time"},
        "last_action":{"anyOf":[{"type":"null"},{"type":"string","pattern":"^[a-z][a-z ()_-]{0,31}$"}]}
      }
    },
    "job": {
      "type":"object","additionalProperties":false,"required":["id","status"],
      "properties":{
        "id":{"$ref":"#/$defs/id"},
        "status":{"enum":["unknown","queued","running","succeeded","failed","cancelled"]},
        "process":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/process"}]},
        "exit_code":{"type":["integer","null"],"minimum":-2147483648,"maximum":2147483647},
        "duration_ms":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/u64"}]},
        "checks":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/counts"}]},
        "diagnostic":{"enum":[null,"exit_failure","checks_failed"]},
        "updated_at":{"$ref":"#/$defs/time"}
      }
    },
    "cli": {
      "type":"object","additionalProperties":false,"required":["id","runtime","status"],
      "properties":{
        "id":{"$ref":"#/$defs/id"},"runtime":{"enum":["claude","codex","antigravity","kimi","other"]},
        "status":{"enum":["unknown","running","succeeded","failed","cancelled"]},
        "process":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/process"}]},
        "version":{"anyOf":[{"type":"null"},{"type":"string","pattern":"^[0-9A-Za-z.+_-]{1,32}$"}]},
        "updated_at":{"$ref":"#/$defs/time"}
      }
    },
    "release": {
      "type":"object","additionalProperties":false,"required":["id","commit","status"],
      "properties":{
        "id":{"$ref":"#/$defs/id"},"commit":{"$ref":"#/$defs/commit"},
        "status":{"enum":["built","installed"]},
        "updated_at":{"$ref":"#/$defs/time"}
      }
    },
    "index": {
      "type":"object","additionalProperties":false,"required":["format","schema","producer","records"],
      "properties":{"format":{"const":1},"schema":{"type":"string"},
        "producer":{"enum":["mentis_export_v1","external_launcher_v1","release_tool_v1"]},
        "written_at":{"$ref":"#/$defs/time"},
        "source_state":{"enum":[null,"ready","unavailable","denied"]},
        "truncated":{"type":["boolean","null"]},
        "more":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/u32"}]},
        "records":{"type":"array","maxItems":256}}
    },
    "lanes": {"allOf":[{"$ref":"#/$defs/index"}],"properties":{"schema":{"const":"lane-index-v1"},"producer":{"const":"mentis_export_v1"},"records":{"items":{"$ref":"#/$defs/lane"}}}},
    "jobs": {"allOf":[{"$ref":"#/$defs/index"}],"properties":{"schema":{"const":"job-index-v1"},"producer":{"enum":["mentis_export_v1","external_launcher_v1"]},"records":{"items":{"$ref":"#/$defs/job"}}}},
    "clis": {"allOf":[{"$ref":"#/$defs/index"}],"properties":{"schema":{"const":"cli-index-v1"},"producer":{"enum":["mentis_export_v1","external_launcher_v1"]},"records":{"items":{"$ref":"#/$defs/cli"}}}},
    "releases": {"allOf":[{"$ref":"#/$defs/index"}],"properties":{"schema":{"const":"release-index-v1"},"producer":{"enum":["mentis_export_v1","release_tool_v1"]},"records":{"items":{"$ref":"#/$defs/release"}}}}
  }
}
```

Fixed filenames per adapter: `git_v1` → `lanes-v1.json`, `job_index_v1` → `jobs-v1.json`,
`cli_index_v1` → `cli-v1.json`, `release_index_v1` → `releases-v1.json`. No filename,
arbitrary JSON selector, command, URL, glob, environment discovery or fallback path is accepted.

Additional semantic constraints: ids must be unique within each file. A `source_state` other
than `ready` carries no records and is not `truncated`; a nonzero `more` needs `truncated`. A detached lane has no
branch. A succeeded job cannot have a nonzero exit code or nonzero failed/error count. Producers
may supply only `exit_failure` and `checks_failed` diagnostics; process diagnostics are
collector-owned. Unknown fields/versions, duplicate JSON fields, malformed numbers and recursive
input over serde_json's default depth bound fail closed with no parser text or source bytes
logged. Safe opaque ids must never encode credentials, free text, session titles or paths.

Example `lanes-v1.json`:

```json
{"format":1,"schema":"lane-index-v1","producer":"mentis_export_v1","written_at":1796600000,"source_state":"ready","truncated":false,"more":null,"records":[{"id":"coord","branch":null,"head":"de6a506453b242c14a031301a6b5eb68e5b3e64e","detached":true,"moved_at":1796522974,"last_action":"checkout"}]}
```

## Evidence and bounds

Producer status never proves liveness. A running job or CLI session needs a matching observed
process identity (pid plus start) to show running; otherwise its status is unknown with the
process state. PID reuse is mismatch; missing start identity is unavailable; platform mismatch
is unsupported; access denied stays denied. PID/start references stay local and are stripped
from reports. No arguments, environment, open files, process enumeration or signals.
Release `built`/`installed` stay `producer_reported`; `serving` is rejected.

The collector's no-follow handles confine each root/leaf read; symlinks, reparse points, hard
links, devices and non-regular exports are `denied`. A root or export that is not there is
`unavailable` ("not exported on this machine"); the names are fixed, so this reveals nothing of
other paths. There is no enumeration. Each file is at most 64 KiB; the cycle reserves 64 KiB
per export before reading (at most 256 KiB for the four), at most 256 rows in all, and a 10 s
cooperative deadline. A failing source discards its rows atomically: limit failures yield
`truncated` with no rows and unknown `more`; deadline failures `timeout`; schema errors
`malformed`. The report (at most 256 KiB) is validated on the node and again on the server.
Labels are the server's own words (`Lanes`, `Job logs and scripts`, `CLI sessions`,
`Releases`); machine names are the node's hostname from its hello.

The EC1 foundation's separate `_mentis/external` frame, `Store`, `Outbox` and `read_frame`
remain in `mars/external/mod.rs` with their tests but are not wired: the hello carries the
same validated `Report`. The earlier fail-closed direct-Git adapter (`git.rs`) is removed:
lanes come only from the lanes export, and nothing runs Git.

## Verification

- Rust: `cargo test -p mentis-server --test external_collection` (incl. a missing source never an
  empty success, a stopped producer stale, links inside a source not followed, a blocked read
  bounded, one failed export not stopping the others), `--test external_metadata
  --test external_reporting --test ops_board_reads`, and in `--test exec_nodes`
  `a_nodes_external_activity_rides_its_hello_and_carries_no_path` (a real node linked to a
  front: the hello carries the report, no path, and `null` without a root).
- UI: `node tests/ops_external_unit.mjs` (apps/fluid-web).
- `tests/front/test_wrote_nothing.py` declares the producer's and the collector's file opens.
