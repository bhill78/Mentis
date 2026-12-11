"""Row I: Rust wrote nothing. `R1-acceptance.md`, "I: Rust wrote nothing, 3". A fresh BRAIN-COPY.

Not "Brain byte-identical", which Python's own startup can make false: so the front-only session
has no Python in it, and the restart compares what a restart adds.
"""

from __future__ import annotations

import functools
import json
import re
import sqlite3
import subprocess
import time

from tests.front import test_sqlite as pair
from tools.r1 import common, copy_brain

#: What `retire_unconsumable` writes (`mentis/operational/runs.py`).
RETIRED_ACT = "expectation-met"
#: What `runs.interrupted_by_restart` writes for a run the killed server left open.
INTERRUPTED_ACT = "delivery-failed"

#: Whatever opens a file, or reads or writes one by path, in Rust.
FILE_DOOR = re.compile(
    r"\bFile\s*::\s*(?:open|create|create_new|options|from_raw_\w+)\b"
    r"|\bOpenOptions\s*::\s*new\b"
    r"|\bfs\s*::\s*(?:read|read_to_string|write|copy|rename|remove_file|hard_link|soft_link)\s*\("
    r"|\b(?:CreateFile\w*|NtCreateFile|NtOpenFile|OpenFileById|ReOpenFile)\b"
    r"|\blibc\s*::\s*(?:open\w*|fopen\w*|creat\w*)\b"
    r"|\bmmap\w*\b"
    r'|\bextern\s+"')

#: Every door in what ships, by file, with how many it may have and where its path comes from. A
#: file may have fewer. A new one is a person's decision that its path can't be the database.
FILE_DOORS = {
    "mentis-server/src/source_reads/read.rs": (3, "`read_source`, read-only: a held file under the Brain's `artifacts/sha256/<two hex>/<digest>` (the digest 64 hex from the Admission's locator), digest-checked, the three files of a stored extraction under `derived/extractions/<digest>/<validated extractor id>/`, and, for `resolve` of an acquired observation, the first bytes of the same held file"),
    "mentis-record/src/write/checkpoint.rs": (1, "no file: the `extern \"C\"` WAL hook SQLite calls after each commit; the log's size is a `metadata` of the path `write/mod.rs` joins"),
    "mentis-record/examples/write_sequence.rs": (1, "the ops file its command line names, read-only, for the parity proof"),
    "mentis-record/src/lock.rs": (3, "`.mentis.lock`, `root.join(OPEN_LOCK)`, through its shared and exclusive lock constructors, and the writer's `.mentis.writer.lock`, `root.join(WRITER_LOCK)`, for locking only"),
    "mentis-install/src/bootstrap.rs": (2, "`brain bootstrap`'s screenshots, written as held files `artifacts/sha256/<2>/<digest>` under the Brain through a temporary beside them and a rename; the digest is of the built-in bytes"),
    "mentis-install/src/lib.rs": (19, "installer configuration and package manifests, staged application payloads, release activation/rollback paths, node configuration (and, read only, its token, to keep it out of the service log), payload digests and atomic state files; application and configuration roots are separate from every Brain"),
    "mentis-install/src/logs.rs": (3, "the installed Windows service's log, `service.log` and its numbered earlier files in `<data>/logs`, beside the Brain and never in it: written, moved back and removed"),
    "mentis-install/src/owner_auth.rs": (9, "the owner credential and one-time setup-code files beside the Brain, written through private temporaries and removed only after successful setup or failed replacement, and the credential's own lock file `<credential file>.lock` beside it (created 0600 on POSIX, opened only to hold a lock across a credential write)"),
    "mentis-install/src/runtime.rs": (1, "the optional agent runtime's declarations, `etc/runtime.env` and `etc/local-model.env` in the runtime directory the installation's configuration names, read only"),
    "mentis-install/src/service.rs": (
        11,"the generated platform service unit and its atomic temporary, plus the Windows "
            "service-runtime state reserved, read, rewritten and removed only under the "
            "installer-selected service configuration path"),
    "mentis-install/src/updater.rs": (6, "the updater's recovery-backup directory, update journal/history and exclusive update lock, all under installer configuration rather than inside a Brain"),
    "mentis-record/src/ledger.rs": (7, "the permanent deletion's ledger beside the Brain, `<brain dir>.erasures.jsonl` (read, written beside as `.partial`, fsynced and renamed over; removed when a deletion that did not commit leaves none), and its erase set `<brain dir>.erasures/<deletion act>.json` (written as `.partial`, fsynced, renamed)"),
    "mentis-server/src/conversation_erasure.rs": (2, "a permanent deletion's physical cleanup: unlinks a held file `artifacts/sha256/<two hex>/<digest>` (digest 64 hex from the deletion act's own `files`) no live Admission holds, and removes the erase set `<brain dir>.erasures/<deletion act>.json` of a deletion whose commit did not happen"),
    "mentis-record/src/deletions.rs": (3, "the deletion ledger beside the Brain, `<brain dir>.erasures.jsonl`, and its erase sets in `<brain dir>.erasures/` (listed, and each read), read-only"),
    "mentis-record/src/beside.rs": (2, "`mentis brain status|verify|inspect`, read-only: `.mentis.restoring` and the `mentis-corpus.json` markers under the Brain, by fixed name, never the database"),
    "mentis-record/src/probe.rs": (3, "`ROW_H_PROBE_DIR`'s own files, with `row-h-probe`"),
    "mentis-record/src/trace.rs": (1, "`trace-<pid>.log` in `WORKLOAD_TRACE_DIR`, with `sql-trace`"),
    "mentis-server/src/summary_writes.rs": (5, "`presentation/record-summaries.json` under the Brain, the owner's kept record summaries: read, copied aside when it can't be read, and replaced whole through a new `.incoming-*.json` temporary beside it and a rename; the path is `root.join(\"presentation\")` and a fixed name, never the database"),
    "mentis-server/src/needs_progress.rs": (4, "`presentation/needs-progress.json` under the Brain, the owner's kept Needs You progress (drafts, deferrals, selections, discussions): read, and replaced whole through a `needs-progress.<pid>.tmp` temporary beside it and a rename (removed if the write fails); the path is `root.join(\"presentation\")` and a fixed name, never the database"),
    "mentis-server/src/front/held.rs": (1, "`.mentis.claim`, `.mentis.serve.lock` and `.mentis.owner.lock`, by name in `grants.rs` and `tail.rs`, read-only, never created"),
    "mentis-server/src/front/probe.rs": (7, "`trace.jsonl`, the stops and the limits, all in `MENTIS_TAIL_DIR`, with `tail-probe`"),
    "mentis-server/src/session_grant.rs": (1, "`/dev/urandom`, read-only, on unix, for a session grant's token bytes"),
    "mentis-server/src/route_table.rs": (2, "`--route-table`'s file"),
    "mentis-server/src/front/mod.rs": (1, "the digest of `--route-table`'s file"),
    "mentis-server/src/front/release.rs": (6, "`initiate_release`'s kept op_keys (E-19): `<MENTIS_RELEASE_LOGS>/op-keys/<sha256 of the key>.json` (read, written to a `.partial-<pid>` beside it and renamed, removed when the deploy could not start), in the test environment's governed-releases folder, never in the Brain; and the governed integration's log `<MENTIS_RELEASE_LOGS>/integrate-test-<commit>-<stamp>.log` (created for the tool's output, read back for its answer), in the same folder"),
    "mentis-server/src/handlers/brain.rs": (1, "`mentis-corpus.json`, the manifest beside the record, `root.join(MARKER)`, read-only"),
    "mentis-server/src/handlers/presentation.rs": (
        2, "`presentation/looks.json` and a selected look's lowercase SHA-256-named file under "
           "`presentation/pictures/`, both below the Brain and read-only; the picture's name, "
           "digest and media signature are all verified before its bytes are served"),
    "mentis-server/src/handlers/magnet.rs": (1, "`presentation/magnets/<id>.json` under the Brain, `<id>` checked against `mag-[A-Za-z0-9_-]`, read-only"),
    "mentis-server/src/magnet_scope.rs": (1, "`presentation/magnets/<id>.json` under the Brain, `<id>` checked against `mag-[A-Za-z0-9_-]{1,60}` (`read_definition`), read-only: the Magnet a confined run's scope is read from, and the definition `message_context` checks a managed request's saved question or collected record against"),
    "mentis-server/src/front/activate.rs": (
        5, "`presentation/magnets/<id>.json` under the Brain: a validated Magnet definition's "
           "reads, and its correction through a new temporary, replacement and failure cleanup"),
    "mentis-server/src/magnet_due.rs": (
        1, "a validated `presentation/magnets/<id>.json` definition under the Brain, read-only, "
           "for the bounded scheduled-collection pass"),
    "mentis-server/src/handlers/magnet_collection.rs": (
        2, "a validated `presentation/magnets/<id>.json` definition and an admitted held artifact "
           "at `artifacts/sha256/<2>/<digest>`, both under the Brain and read-only"),
    "mentis-server/src/handlers/magnet_perspective.rs": (
        3, "a validated `presentation/magnets/<id>.json` definition and a digest-verified held "
           "Perspective intent snapshot, both under the Brain and read-only, for indexed reads, "
           "summary freshness and immutable intent reconstruction"),
    "mentis-server/src/front/perspective.rs": (
        2, "a validated `presentation/magnets/<id>.json` definition and a lowercase SHA-256-named "
           "held artifact under `artifacts/sha256/<2>/<digest>`, both under the Brain and read-only, "
           "for owner-authorized Perspective writes and bounded immutable-input verification"),
    "mentis-server/src/source_acquisition.rs": (
        5, "digest-named files in the verified private Source preview staging directory, and "
           "admitted held Source artifacts at `artifacts/sha256/<2>/<digest>` for relational "
           "preview/diffing and extraction, all read-only"),
    "mentis-server/src/source_bindings.rs": (
        4, "the machine-local Source bindings JSON (`MENTIS_SOURCE_BINDINGS`, else "
           "`<brain>.source-bindings.json` beside the Brain): read, and atomically saved through a "
           "temporary beside it, rename and failure cleanup"),
    "mentis-server/src/source_extraction.rs": (
        5, "derived extraction `text`, `map` and `manifest` files under "
           "`derived/extractions/<source digest>/<extractor id>`: read, or created in a private "
           "incoming directory that is atomically renamed into place"),
    "mentis-server/src/source_filesystem.rs": (
        2, "an ordinary file under the explicitly bound Source folder, opened read-only without "
           "following links, and a digest-named spill created exclusively in the private Source "
           "preview staging directory"),
    "mentis-server/src/source_service.rs": (
        2, "the `.owner` marker read and written only inside a verified private Source preview "
           "staging directory outside the Brain"),
    "mentis-server/src/handlers/static_files.rs": (1, "under `--dist`, from the route's own check"),
    "mentis-server/src/handlers/export.rs": (
        2, "exchange export reads digest-validated held blobs under the Brain's "
           "`artifacts/sha256/<2>/<digest>` and writes one newly reserved ZIP in the system "
           "temporary directory for bounded response streaming; neither path can name the database"),
    "mentis-server/src/front/connection.rs": (
        3, "the export handler's newly reserved system-temporary ZIP is opened read-only for "
           "bounded socket streaming and removed after the response or a failed send; it is never "
           "a caller path or inside the Brain; and a node binary of the serving release (a file "
           "its RELEASE.json `nodes` lists, inside the release folder, `mars/node_update.rs`) "
           "opened read-only for a node token's download"),
    "mentis-server/src/mars/node_update.rs": (
        11, "the serving release's own RELEASE.json read and its listed node binaries' metadata "
           "(inside the release folder); on a node, only under its own `--binaries-root`: "
           "`current`/`previous`/`rejected` read, written and (current, previous) removed for a "
           "rollback, downloaded files written into "
           "`.incoming-<commit>` and read back for their SHA-256 and embedded commit"),
    "mentis-server/src/mars/machine.rs": (
        1, "an execution node's own machine measurement reads `/proc/meminfo` (Linux only) for its "
           "total and available memory; a fixed kernel path, never a caller path or the Brain"),
    "mentis-server/build.rs": (
        5, "build-time only: the checkout's `.git` indirection, HEAD, loose ref and packed refs "
           "are read to embed the exact build commit; build scripts cannot receive a Brain path"),
    "mentis-server/src/bin/mentis-launch.rs": (
        19, "`launch.json`, its temporary, `launch.starting.json` and the logs, all in `--run-dir`; "
            "`/dev/urandom` and `/proc/<pid>/stat`; the `extern` block of Win32 process calls; and "
            "`--foreground`'s POSIX signal handlers (`extern \"C\"`) and its removal of `launch.json` "
            "once both have stopped"),
    "mentis-server/src/front/owner.rs": (1, "the owner credential file, `MENTIS_OWNER_AUTH_FILE` else `<brain>.owner-auth.json` beside the Brain, read-only, never written"),
    "mentis-server/src/front/oidc.rs": (4, "the configured OIDC provider's JWKS cache beside the owner credential: read, then atomically replaced through a create-new temporary with failed-temporary cleanup"),
    "mentis-server/src/front/native_grants.rs": (
        1, "the Brain-local `mcp-policy.json`, read-only, after the record root is supplied by the "
           "native dispatcher; malformed or missing policy fails closed or uses the documented default"),
    "mentis-server/src/session_grant.rs": (1, "`/dev/urandom`, for a session grant's token, read-only"),
    "mentis-server/src/mars/permissions.rs": (1, "the `package.json`, by that fixed name, of a directory at or above a run's working directory, read only, to see whether a package manager's `run <name>` names a script of it"),
    "mentis-server/src/mars/links.rs": (5, "the owner credential file (`MENTIS_OWNER_AUTH_FILE`, else `<brain>.owner-auth.json`): its stamp and text read, and node pairing written by a temporary beside it (created 0600 on POSIX, as Python's `owner_auth._write`) and a rename, the temporary removed on a failed write or rename"),
    "mentis-server/src/mars/node_jobs.rs": (5, "finished jobs' logs under the node's own `--job-root`/logs, listed and the oldest removed only below the disk floor (a running slot's log never); each slot checkout's source marker `slot-<k>/ws/.<repo>.source` under `--job-root`, read and written so a redeclared `--job-repo` resets its kept checkout; and a finished job's declared artifacts and records, read only, each a file inside that job's own checkout under the node's `--job-root` (a path leaving the checkout is refused, never read): an artifact hashed, a small UTF-8 record carried back in the report"),
    "mentis-server/src/mars/node_jobs/tests.rs": (10, "the job tests' scratch files, written inside a temporary job root the test makes and removes: a workspace file, a CI result record, a text record, a binary one, finished-job log files for the pruning case, and local fixture git repos for redeclared-source checks"),
    "mentis-server/src/mars/node.rs": (2, "a node's own `--token-file`: read, and written once at `node join` (mode 0600 on POSIX)"),
    "mentis-server/src/mars/external/paths.rs": (4, "Ops metadata sources (`MetadataRoot`): a machine's external-activity root (a node's `--external-root` or the server's `MENTIS_EXTERNAL_ROOT`, absolute, checked by `valid_root`) opened directory by directory without following links, then one fixed-name producer export beneath it, `lanes-v1.json`, `jobs-v1.json`, `cli-v1.json` or `releases-v1.json`, read only and size-capped; and `open_beneath`/`dir_beneath`, the same step-by-step no-follow opens of a file or directory beneath a configured source root, for the external-activity producer (`export.rs`); on POSIX `File::open(\"/\")`, `libc::openat` (`O_RDONLY|O_NOFOLLOW`) and `File::from_raw_fd` of its result, on Windows one `OpenOptions` read open (reparse points refused); the leaf is one of those four names, so never the database"),
    "mentis-server/src/mars/external/export.rs": (
        4, "`mentis-server external-export`, the machine operator's producer of the external-activity "
           "exports, a separate process from the node and the server. It opens no source file itself: "
           "every source read goes through `paths::open_beneath` (no link followed at any component, "
           "size-capped): a lane's `.git/HEAD` and the tail of its `.git/logs/HEAD` under `--lanes`, a "
           "release folder's `RELEASE.json` or `bin/FRONT-PROVENANCE.json` under `--releases` (only the "
           "commit kept), Claude Code's `<pid>.json` session files under `--claude-sessions` (only pid, "
           "process start, session id, version and update time kept) and, on Linux, "
           "`/proc/sys/kernel/random/boot_id`; job logs and scripts under `--job-root` are only "
           "listed. Its own doors are the four fixed-name exports written in `--to`: a create-new, "
           "uniquely named temporary beside each, a rename, the temporary's removal if that fails, and "
           "the removal of a temporary an interrupted earlier run left there; no path can be the "
           "database"),
    "mentis-server/src/mars/external/process.rs": (1, "on Linux only, a referenced PID's `/proc/<pid>/stat` and `/proc/sys/kernel/random/boot_id`, read only and size-capped, for the Ops process-identity check"),
    "mentis-extract/src/lib.rs": (1, "`Bundle::read`: `render-check.js` under `--dist`, joined in `window/mod.rs`, read-only"),
    "mentis-ops/src/window/objects.rs": (1, "`artifacts/sha256/<2>/<digest>` under the Brain, the name checked by `is_digest`, read-only"),
    "mentis-ops/src/magnet/held_file.rs": (1, "a held file, `artifacts/sha256/<2>/<digest>` by `Window::held_path`, read-only"),
    "mentis-ops/src/object_reads.rs": (1, "a held file, `artifacts/sha256/<2>/<digest>` by `Window::held_path`, read-only"),
    "mentis-ops/src/render_report.rs": (1, "the bundle's build identity beside `render-check.js` (`Window::beside_bundle`), read-only"),
    "mentis-ops/src/brain_overview.rs": (
        2, "`mentis-corpus.json` under the Brain and the machine-local Source bindings JSON "
           "(`MENTIS_SOURCE_BINDINGS`, else `<brain>.source-bindings.json` beside the Brain), "
           "both read-only for the owner's Brain overview; database and SQLite-sidecar names "
           "come only from `mentis-record`"),
    "mentis-server/src/artifacts.rs": (
        9, "held files under the Brain's `artifacts/sha256/` (`Rec::blob_path`): read and digest-checked; "
           "an acquired file's first 16 bytes read for its signature (`head_of`, `artifacts._head`); "
           "and a returned artifact's bytes written to a temporary there, hard-linked to its digest's name, "
           "the temporary removed"),
    "mentis-server/src/front/server.rs": (3, "the build stamps beside the program, `BUILD.json` and `MENTIS-PACKAGE.json` under its application root (or `MENTIS_CODE_ROOT`), read only; the third is its own test's"),
    "mentis-server/src/front/deployed.rs": (
        1, "`BUILD.json` in the code root the launcher names (`MENTIS_CODE_ROOT`), read-only, once "
           "at the front's start: an installed build's commit (`identity._installed`)"),
    "mentis-server/src/git_read/mod.rs": (
        1, "a recorded commit's repository's git files (`.git`/its `gitdir:` file, `commondir`, "
           "refs, `packed-refs`, `config`), read-only, never the Brain: `stage.py`'s git reads natively"),
    "mentis-server/src/git_read/objects.rs": (
        3, "that repository's `objects/`: loose objects, pack indexes and packs, read-only"),
    "mentis-server/src/inspect.rs": (
        1, "a held file's opening, `artifacts/sha256/<2>/<digest>` by `Rec::blob_path`, the name "
           "checked by `artifacts::is_digest`, read-only"),
    "mentis-server/src/work_api.rs": (
        1, "a held file, `artifacts/sha256/<2>/<digest>` by `Rec::blob_path`, the name checked by "
           "`artifacts::is_digest`, read-only, hashed once per version (`artifacts._state_cached`)"),
    "mentis-server/src/mars/managed.rs": (
        1, "a validated `presentation/magnets/<id>.json` definition under the Brain, read-only, "
           "rechecked transactionally by native managed-context admission"),
    "mentis-server/src/logs.rs": (6, "`front.log`/`python.log` in the run directory: appended to, rotated to numbered copies"),
    "mentis-ops/src/governance/summaries.rs": (
        1, "`presentation/record-summaries.json` under the Brain, the list rows' kept sentences, "
           "read-only"),
    "mentis-server/src/workspace_objects.rs": (
        1, "`presentation/fluid-workspaces/<id>.json` under the Brain, `<id>` checked as `wsp-[a-z0-9_-]`, "
           "a plain file (never a link) of at most 256 KiB, read-only"),
    "mentis-mcp/src/files.rs": (2, "the agent's workspace: a file it names for `return_artifact` (resolved and confined "
                                   "to its workroot), and an artifact's bytes saved there for `read_artifact`"),
    "mentis-mcp/src/lib.rs": (1, "`/etc/hostname`, read-only, for the session's claimed host"),
    "mentis-mcp/src/outbox.rs": (10, "a hand-started session's outbox file and its lock in the outbox directory: "
                                     "created, read, rewritten by a temporary and a rename, removed"),
    # Not in what ships: an example, for R2's JS gate, and only its command line names these.
    "mentis-extract/examples/gate.rs": (2, "its own `<inputs.jsonl>` and `<outputs.jsonl>`, from its arguments"),
    "mentis-record/examples/write_sequence.rs": (1, "its ops file, from its arguments"),
    "mentis-record/benches/writer_stress.rs": (1, "`M2_STRESS_OUT`'s summary file, appended to"),
}

#: Every way to get a connection on a database.
SQLITE_DOOR = re.compile(
    r"\bopen_with_flags\w*\b|\bopen_in_memory\w*\b|\bConnection\s*::\s*open\w*\b"
    r"|\bsqlite3_open\w*\b|\bsqlite3_deserialize\b|\bBackup\s*::\s*new\w*\b|\bfrom_handle\w*\b")

#: Every sanctioned SQLite/file door that may name `corpus.db`.  The first number is the exact
#: count of connection-opening expressions in the file; the second is the exact count of raw file
#: doors needed by the offline operation.  A zero is deliberate.  Live database connections are
#: opened only in `open.rs` and the writer; backup/new/migrate/restore call those typed doors while
#: holding the lock described here.  Closed backup copies may be hashed or moved as recovery files.
SQLITE_DOORS = {
    "mentis-record/src/open.rs": (5, 0, "the reader, exclusive create/migrate/restore maintenance, shared recovery read, and closed-backup inspection doors; every mode has a named explicit flag constant and lock lifetime"),
    "mentis-record/src/write/backup.rs": (1, 0, "the writer's stepped SQLite online-backup destination, a new file outside the Brain"),
    "mentis-record/src/write/mod.rs": (2, 0, "the one writer connection and its query-only checkpoint connection, both unable to create a Brain"),
    "mentis-record/src/backup.rs": (0, 11, "backup manifests, auxiliary trees and held payloads plus hashing a closed SQLite backup copy; the live Brain uses open.rs's shared recovery reader and the writer's stepped backup"),
    "mentis-record/src/health.rs": (0, 0, "`mentis brain status|verify|inspect` names the database to find it and say so; every connection is open.rs's reader and it opens no file"),
    "mentis-record/src/migration.rs": (0, 0, "migration calls open.rs's exclusive maintenance door, whose connection cannot outlive `.mentis.lock`"),
    "mentis-record/src/new_brain.rs": (0, 1, "failed-new-Brain cleanup removes only the database and SQLite sidecars created by open.rs's exclusive create door"),
    "mentis-record/src/restore.rs": (0, 18, "restore moves the exclusively locked live database into quarantine and places a verified closed backup copy; recording and verification use open.rs's exclusive maintenance connection"),
}

#: A connection opened properly can still get at the file by these, which are mostly in strings.
WAYS_ROUND_THE_FLAGS = re.compile(
    r"\bATTACH\b|(?i:\battach\s+database\b)|(?i:\bvacuum\s+into\b)|immutable\s*="
    r"|\bSQLITE_OPEN_URI\b|\bjournal_mode\b|\bwal_checkpoint\b")

#: In an import of `std::fs` or `rusqlite`: a new name, or a bare door, which the rest can't see.
DISGUISED_IMPORT = re.compile(
    r"\bas\b|\bfs\s*::\s*\{?[^;]*\b(?:read|read_to_string|write|copy|rename|remove_file|hard_link)\b")

NAMES_THE_DATABASE = re.compile(r'corpus\.db|CORPUS_DB|"[^"\n]*\.db\b[^"\n]*"|-wal\b|-shm\b')

#: Where naming it is the point: the constant, and the one join on it.
NAMES_THE_DATABASE_IN = {"mentis-record/src/lib.rs", *SQLITE_DOORS}

#: THE ONE WRITE DOOR (owner, 2026-11-28: Rust becomes the primary implementation, persistence
#: included; M2). The writer task's connection, opened read-write and never creating the database,
#: and the one file whose pragmas may set the journal mode, as `Store.__init__` does.
WRITER = "mentis-record/src/write/mod.rs"
#: and the writer's checkpoints (`write/checkpoint.rs`), the one place that runs them
WRITER_FILES = (WRITER, "mentis-record/src/write/checkpoint.rs")


def state_of(brain) -> dict:
    """Row counts per table and `advance()`, from `copy_brain`, on nothing holding it open."""
    held = copy_brain._positions(brain / "corpus.db")
    return {"rows": held["rows"], "advance": held["advance"]}


def digests_of(brain) -> dict:
    return copy_brain.digests(brain)


def sidecars_of(brain) -> dict:
    return {path.name: path.stat().st_size for path in brain.glob("corpus.db-*")}


def test_a_front_only_session_changes_nothing(pristine_brain_copy):
    state, digests = state_of(pristine_brain_copy), digests_of(pristine_brain_copy)
    assert sidecars_of(pristine_brain_copy) == {}, "a copy with sidecars would show nothing about them"
    with pair.running_front(pristine_brain_copy):
        for path in ("/api/pulse", "/fluid/api/topics?q=load", "/fluid/api/names?ids=ent-nothing", "/fluid/api/operations/board",
                     "/"):
            assert pair.get(path)[0] == 200, path
        # Something forwarded, with nothing behind the front to take it: the front only answers.
        assert pair.get("/api/server")[0] == 503
    # SQLite's, as for any reader of a WAL database (`contracts/record.md`, Sidecars). `-shm` holds
    # read marks, which readers move, so its size is what can be said of it. `-wal` holds records:
    # none may be there.
    left = sidecars_of(pristine_brain_copy)
    assert set(left) == {"corpus.db-shm", "corpus.db-wal"}, left
    assert left["corpus.db-wal"] == 0, "a frame in -wal: the front wrote"
    assert state_of(pristine_brain_copy) == state
    assert digests_of(pristine_brain_copy) == digests, "corpus.db or a sibling changed under a reader"

    # Python opens what the session left as it opens anything, and a last close takes them away.
    conn = sqlite3.connect(pristine_brain_copy / "corpus.db")
    try:
        assert conn.execute("PRAGMA quick_check").fetchone()[0] == "ok"
    finally:
        conn.close()
    assert sidecars_of(pristine_brain_copy) == {}
    with pair.running_pair(pristine_brain_copy):
        assert pair.get("/api/server")[0] == 200


def test_r3_s_reads_add_no_rows_and_leave_every_sibling_as_it_was(brain_seed, tmp_path):
    """Answered by the front from the mirror, with Python beside it writing nothing for them."""
    from tests.front.mirror_harness import read_as, world
    with world(brain_seed, tmp_path) as w:
        before = _record_position(w.brain)
        siblings = {path.name: path.read_bytes() for path in w.brain.iterdir()
                    if path.is_file() and not path.name.startswith((".mentis", "corpus.db"))}
        answered = len(w.front.events("last-byte"))
        for op, args in (("capabilities", {}), ("kinds", {}), ("history", {"limit": 5}),
                         ("governed", {}), ("resolve", {"ref": "ent-nothing"})):
            status, body = read_as(w.public, w.token, op, args)
            assert status == 200, (op, body[:200])
        assert len(w.front.events("last-byte")) > answered, "none of them was the front's"
        assert _record_position(w.brain) == before
        assert {path.name: path.read_bytes() for path in w.brain.iterdir()
                if path.is_file() and not path.name.startswith((".mentis", "corpus.db"))
                } == siblings


def test_a_python_restart_adds_only_retire_unconsumables_acts(pristine_brain_copy):
    with pair.running_pair(pristine_brain_copy) as running:
        before = _record_position(pristine_brain_copy)
        running.kill_python()
        filled = {"{brain}": str(pristine_brain_copy), "{port}": str(pair.PORT),
                  "{ws}": str(running.run / "ws"), "{mars}": pair.NO_MARS,
                  "{run}": str(running.run)}
        command = [filled.get(word, word) for word in pair.template() if word != "--attached"]
        restarted = subprocess.run(command + ["--only", "python"], cwd=running.run,
                                   env=pair.environment(), capture_output=True, text=True,
                                   encoding="utf-8", timeout=pair.START_LIMIT_S)
        assert restarted.returncode == 0, restarted.stdout + restarted.stderr
        pair.wait_for_server(pair.PORT + 10000)
        time.sleep(1)
        after = _record_position(pristine_brain_copy)
        added = _acts_after(pristine_brain_copy, before["operational"])
    assert after["entry"] == before["entry"], "an entry appeared"
    assert after["delivery"] == before["delivery"], "a delivery appeared"
    assert [a for a in added if a["act"] not in (RETIRED_ACT, INTERRUPTED_ACT)] == [], added
    assert len(added) == after["operational"] - before["operational"]
    # Each is listed, for the release report.
    (common.fixtures_root() / "row-I-restart.json").write_text(
        json.dumps(added, indent=1) + "\n", encoding="utf-8")


def _record_position(brain) -> dict:
    conn = sqlite3.connect(f"file:{(brain / 'corpus.db').as_posix()}?mode=ro", uri=True)
    try:
        return {t: conn.execute(f"SELECT COALESCE(MAX(seq), 0) FROM {t}").fetchone()[0]
                for t in ("entry", "operational", "delivery")}
    finally:
        conn.close()


def _acts_after(brain, seq: int) -> list[dict]:
    conn = sqlite3.connect(f"file:{(brain / 'corpus.db').as_posix()}?mode=ro", uri=True)
    try:
        return [{"seq": s, "id": i, "act": a, "because": b} for s, i, a, b in conn.execute(
            "SELECT seq, id, act, because FROM operational WHERE seq > ? ORDER BY seq", (seq,))]
    finally:
        conn.close()


RAW_STRING = re.compile(r'(?<![A-Za-z0-9_])b?r(#*)"')
CHAR_LITERAL = re.compile(r"'(?:\\.[^']*|[^\\'])'")
_TOKEN_START = re.compile(r'//|/\*|(?<![A-Za-z0-9_])b?r#*"|"|\'')
_BLOCK_MARK = re.compile(r"/\*|\*/")
_DQ_STRING = re.compile(r'"(?:\\(?:[\s\S]|$)|[^"\\])*"?')
_CFG_TEST = re.compile(r"#\[cfg\(test\)\]")
_BRACE_OR_SEMI = re.compile(r"[{;]")
_BRACE = re.compile(r"[{}]")
_USE_STMT = re.compile(r"\buse\s[^;]*;")
_FS_OR_RUSQLITE = re.compile(r"\bfs\b|\brusqlite\b")
_CONN_ALIAS = re.compile(r"\b(?:type|const|static)\s+\w+[^;]*=\s*[^;]*\bConnection\b")


@functools.lru_cache(maxsize=2048)
def _strip(source: str) -> tuple[str, str]:
    """A Rust file twice over, less its comments: with its string literals, and with them blanked,
    the two the same length. Comments and strings can each hide the other, so this reads them rather
    than splitting lines."""
    kept, code, at, n = [], [], 0, len(source)
    while at < n:
        match = _TOKEN_START.search(source, at)
        if match is None:
            tail = source[at:]
            kept.append(tail)
            code.append(tail)
            break
        pos = match.start()
        if pos > at:
            plain = source[at:pos]
            kept.append(plain)
            code.append(plain)
        tok = match.group(0)
        if tok == "//":
            found = source.find("\n", pos + 2)
            at = n if found < 0 else found
        elif tok == "/*":
            depth, cur = 1, pos + 2
            while cur < n and depth:
                mark = _BLOCK_MARK.search(source, cur)
                if mark is None:
                    cur = n
                    break
                depth += 1 if mark.group(0) == "/*" else -1
                cur = mark.end()
            kept.append(" ")
            code.append(" ")
            at = cur
        elif tok == "'":
            char = CHAR_LITERAL.match(source, pos)
            if char:
                blank = " " * (char.end() - pos)
                kept.append(blank)
                code.append(blank)
                at = char.end()
            else:
                kept.append("'")
                code.append("'")
                at = pos + 1
        elif tok == '"':
            end = _DQ_STRING.match(source, pos).end()
            kept.append(source[pos:end])
            code.append('"' + " " * max(end - pos - 2, 0) + '"' if end - pos >= 2 else '"')
            at = end
        else:
            closing = '"' + "#" * tok.count("#")
            found = source.find(closing, match.end())
            end = n if found < 0 else found + len(closing)
            kept.append(source[pos:end])
            code.append('"' + " " * max(end - pos - 2, 0) + '"' if end - pos >= 2 else '"')
            at = end
    return "".join(kept), "".join(code)


def _without_test_items(kept: str, code: str) -> tuple[str, str]:
    """Both, less each `#[cfg(test)]` item, which isn't in what ships. Braces are counted in `code`,
    where no string can hold one."""
    while found := _CFG_TEST.search(code):
        head = _BRACE_OR_SEMI.search(code, found.end())
        if head is None:
            at = len(code)
        elif head.group(0) == "{":
            depth, at = 0, len(code)
            for brace in _BRACE.finditer(code, head.start()):
                depth += 1 if brace.group(0) == "{" else -1
                if not depth:
                    at = brace.end()
                    break
        else:
            at = head.end()
        kept, code = kept[:found.start()] + kept[at:], code[:found.start()] + code[at:]
    return kept, code


@functools.lru_cache(maxsize=2048)
def _strip_production(source: str) -> tuple[str, str]:
    return _without_test_items(*_strip(source))


@functools.lru_cache(maxsize=2048)
def _scan_source_file(
    name: str,
    source: str,
    writer_files: frozenset[str],
    sqlite_doors_allow: tuple[tuple[str, int], ...],
    file_doors_allow: tuple[tuple[str, int], ...],
    names_the_database_in: frozenset[str],
) -> tuple[tuple[str, ...], tuple[tuple[str, str], ...]]:
    wrong: list[str] = []
    sqlite_doors: list[tuple[str, str]] = []
    if "/tests/" in name:
        kept, _ = _strip(source)
        for statement in kept.split(";"):
            if FILE_DOOR.search(statement) and NAMES_THE_DATABASE.search(statement):
                wrong.append(f"{name}: a test opens the database but through SQLite: "
                             f"{' '.join(statement.split())}")
        return tuple(wrong), ()
    kept, code = _strip_production(source)
    for found in SQLITE_DOOR.finditer(code):
        sqlite_doors.append((name, code[found.start():code.find(";", found.start())]))
    for found in WAYS_ROUND_THE_FLAGS.finditer(kept):
        if ((name in writer_files and found.group(0) in ("journal_mode", "wal_checkpoint"))
                or (name == "mentis-record/src/open.rs"
                    and found.group(0) == "journal_mode")):
            continue
        wrong.append(f"{name}: {found.group(0)}")
    for statement in _USE_STMT.findall(code):
        if _FS_OR_RUSQLITE.search(statement) and DISGUISED_IMPORT.search(statement):
            wrong.append(f"{name}: an import a door could hide behind: {statement}")
    if _CONN_ALIAS.search(code):
        wrong.append(f"{name}: another name for Connection")
    doors = len(FILE_DOOR.findall(code))
    sqlite_map = dict(sqlite_doors_allow)
    allowed = (sqlite_map[name] if name in sqlite_map
               else dict(file_doors_allow).get(name, 0))
    if doors > allowed:
        wrong.append(f"{name}: {doors} ways to open a file by path, and FILE_DOORS allows "
                     f"{allowed}")
    names = NAMES_THE_DATABASE.search(kept)
    if names and name not in names_the_database_in:
        wrong.append(f"{name}: names the database: {names.group(0)}")
    if names and doors and name not in sqlite_map:
        wrong.append(f"{name}: names the database and opens files")
    if name.split("/")[0] != "mentis-record" and "rusqlite" in code:
        wrong.append(f"{name}: reaches for rusqlite")
    return tuple(wrong), tuple(sqlite_doors)


def door_violations(sources: dict[str, str], manifests: dict[str, str]) -> list[str]:
    """Everything wrong with how `crates/` could reach a database, by path relative to `crates/`.

    What it looks at is what ships: every `.rs` under `crates/` but `tests/` directories and
    `#[cfg(test)]` items, which may keep scratch Brains of their own and are only held to not opening
    one but through SQLite. It doesn't trace a path's value: a helper's argument, or `--route-table`
    pointed at a database, is not seen. Which is why every door is listed, wherever its path comes
    from, and a new one fails until a person adds it to `FILE_DOORS` saying where that is.
    """
    wrong: list[str] = []
    sqlite_doors: list[tuple[str, str]] = []
    writer_files = frozenset(WRITER_FILES)
    sqlite_doors_allow = tuple(sorted((k, v[1]) for k, v in SQLITE_DOORS.items()))
    file_doors_allow = tuple(sorted((k, v[0]) for k, v in FILE_DOORS.items()))
    names_db_in = frozenset(NAMES_THE_DATABASE_IN)
    for name, source in sorted(sources.items()):
        file_wrong, file_sqlite = _scan_source_file(
            name, source, writer_files, sqlite_doors_allow, file_doors_allow, names_db_in
        )
        wrong.extend(file_wrong)
        sqlite_doors.extend(file_sqlite)

    # Connection-opening expressions exist only at the registered doors, in their exact counts.
    opened = {name: sum(found == name for found, _ in sqlite_doors) for name in SQLITE_DOORS}
    expected = {name: registered[0] for name, registered in SQLITE_DOORS.items()}
    unexpected = [(name, statement) for name, statement in sqlite_doors if name not in SQLITE_DOORS]
    if opened != expected or unexpected:
        wrong.append(f"not the registered SQLite doors: {sqlite_doors}")
    else:
        opening = _strip(sources["mentis-record/src/open.rs"])[1]
        for flag in ["OPEN_FLAGS", "MAINTENANCE_FLAGS", "CREATE_FLAGS",
                     "BACKUP_READ_FLAGS", "BACKUP_WRITE_FLAGS"]:
            if not re.search(rf"open_with_flags\s*\([^;]*,\s*{flag}\s*,?\s*\)", opening):
                wrong.append(f"open.rs does not open with {flag}")
        backup_opening = _strip(sources["mentis-record/src/write/backup.rs"])[1]
        if not re.search(r"open_with_flags\s*\(\s*path\s*,\s*BACKUP_FLAGS\s*\)", backup_opening):
            wrong.append("the writer's backup copy is not opened with BACKUP_FLAGS")
        writer_opening = _strip(sources[WRITER])[1]
        if len(re.findall(r"open_with_flags\s*\([^;]*,\s*WRITE_FLAGS\s*,?\s*\)",
                          writer_opening)) != 2:
            wrong.append("the writer's two connections are not opened with WRITE_FLAGS")
        writing = re.search(r"const WRITE_FLAGS[^;]*;", _strip(sources[WRITER])[1])
        if not writing or "SQLITE_OPEN_READ_WRITE" not in writing.group(0) or re.search(
                r"CREATE|URI|MEMORY", writing.group(0)):
            wrong.append(f"WRITE_FLAGS: {writing and writing.group(0)}")

        maintenance = re.search(r"const MAINTENANCE_FLAGS[^;]*;", opening)
        if not maintenance or "SQLITE_OPEN_READ_WRITE" not in maintenance.group(0) or re.search(
                r"CREATE|URI|MEMORY", maintenance.group(0)):
            wrong.append(f"MAINTENANCE_FLAGS: {maintenance and maintenance.group(0)}")
        creating = re.search(r"const CREATE_FLAGS[^;]*;", opening)
        if not creating or "SQLITE_OPEN_CREATE" not in creating.group(0):
            wrong.append(f"CREATE_FLAGS: {creating and creating.group(0)}")
        for flag in ["BACKUP_READ_FLAGS", "BACKUP_WRITE_FLAGS"]:
            defined = re.search(rf"const {flag}[^;]*;", opening)
            if not defined or re.search(r"CREATE|URI|MEMORY", defined.group(0)):
                wrong.append(f"{flag}: {defined and defined.group(0)}")
        backup_read = re.search(r"const BACKUP_READ_FLAGS[^;]*;", opening)
        if not backup_read or "SQLITE_OPEN_READ_ONLY" not in backup_read.group(0) or re.search(
                r"READ_WRITE", backup_read.group(0)):
            wrong.append(f"BACKUP_READ_FLAGS: {backup_read and backup_read.group(0)}")

    contract = _strip(sources["mentis-record/src/lib.rs"])[1]
    flags = re.search(r"const OPEN_FLAGS[^;]*;", contract)
    if not flags or "SQLITE_OPEN_READ_ONLY" not in flags.group(0) or re.search(
            r"READ_WRITE|CREATE|URI", flags.group(0)):
        wrong.append(f"OPEN_FLAGS: {flags and flags.group(0)}")
    pragmas = re.search(r"const OPEN_PRAGMAS[^;]*;[^;]*;[^;]*;", _strip(
        sources["mentis-record/src/lib.rs"])[0])
    if not pragmas or "query_only=ON" not in pragmas.group(0):
        wrong.append(f"OPEN_PRAGMAS: {pragmas and pragmas.group(0)}")

    # And only this crate can reach a connection at all.
    wrong += [f"{name} depends on rusqlite" for name, text in sorted(manifests.items())
              if name.split("/")[0] != "mentis-record" and "rusqlite" in text]
    return wrong


def _workspace() -> tuple[dict[str, str], dict[str, str]]:
    crates = common.REPO / "crates"
    relative = lambda path: path.relative_to(crates).as_posix()
    return ({relative(path): path.read_text(encoding="utf-8") for path in crates.rglob("*.rs")},
            {relative(path): path.read_text(encoding="utf-8")
             for path in crates.glob("*/Cargo.toml")})


def _with(sources: dict[str, str], name: str, old: str, new: str) -> dict[str, str]:
    assert old in sources[name], f"{name} has no {old!r} to plant in"
    return {**sources, name: sources[name].replace(old, new, 1)}


def _planted(sources: dict[str, str]) -> dict[str, dict[str, str]]:
    """What the check must catch, each planted in the source as it stands."""
    open_rs, lock_rs = "mentis-record/src/open.rs", "mentis-record/src/lock.rs"
    helper = "mentis-server/src/slurp.rs"
    opening = "Connection::open_with_flags(db, OPEN_FLAGS)"
    return {
        "a helper reading a path from elsewhere": {
            **sources, helper: "pub fn slurp(p: &Path) -> Vec<u8> { std::fs::read(p).unwrap() }"},
        "the same, split over lines and through a comment": {
            **sources, helper: "fn s(p: &Path) { let _ = File /* no */\n  ::\n  open(p); }"},
        "the same, behind a renamed import": {
            **sources, helper: "use std::fs::read as slurp;\nfn s(p: &Path) { slurp(p); }"},
        "the same, behind a renamed module": {
            **sources, helper: "use std::fs as files;\nfn s(p: &Path) { files::read(p); }"},
        "the same, by Win32": {
            **sources, helper: "fn s(p: *const u16) { unsafe { CreateFileW(p, 0, 0) }; }"},
        "the same, after a string that looks like a comment": {
            **sources, helper: 'fn s(p: &Path) { let _ = ("//", File::open(p)); }'},
        "a second door in a file that has one": _with(
            sources, lock_rs, "os::lock_shared(&file)?;",
            'let _ = File::open(root.join("x"));\n        os::lock_shared(&file)?;'),
        "a second door beside the bundle's": _with(
            sources, "mentis-extract/src/lib.rs", "let bytes = std::fs::read(path)?;",
            "let bytes = std::fs::read(path)?;\n        let _ = std::fs::read(path);"),
        "a second door beside the held file's": _with(
            sources, "mentis-ops/src/window/objects.rs", "let path = self.held_path(digest);",
            "let path = self.held_path(digest);\n        let _ = std::fs::read(&self.root);"),
        "a third door in the gate": _with(
            sources, "mentis-extract/examples/gate.rs", "let engines = Engines::new();",
            "let engines = Engines::new();\n    let _ = std::fs::read(bundle);"),
        "another example opening a file": {
            **sources, "mentis-extract/examples/other.rs":
                "fn main() { let _ = std::fs::read(\"x\"); }"},
        "a held file's read naming the database": _with(
            sources, "mentis-ops/src/window/objects.rs", "let path = self.held_path(digest);",
            'let path = self.root.join("corpus.db");'),
        "a database named beside a door": {
            **sources, helper: 'fn s(r: &Path) { std::fs::read(r.join("corpus.db")); }'},
        "a sidecar named": {**sources, helper: 'const W: &str = "corpus.db-wal";'},
        "a test reading the database as a file": {
            **sources, "mentis-record/tests/x.rs": 'fn s() { std::fs::read("corpus.db"); }'},
        "a second connection": {
            **sources, helper: "fn c(p: &Path) { rusqlite::Connection::open(p); }"},
        "the writer creating a database": _with(
            sources, WRITER, ".union(OpenFlags::SQLITE_OPEN_NO_MUTEX)",
            ".union(OpenFlags::SQLITE_OPEN_CREATE).union(OpenFlags::SQLITE_OPEN_NO_MUTEX)"),
        "the writer opening by other flags": _with(
            sources, WRITER, "Connection::open_with_flags(&db, WRITE_FLAGS)",
            "Connection::open_with_flags(&db, OpenFlags::default())"),
        "a journal mode set outside the writer": {
            **sources, helper: 'const J: &str = "PRAGMA journal_mode=DELETE";'},
        "a second connection in the crate": _with(
            sources, open_rs, "let mut conn = open_connection(&self.db)?;",
            "let mut conn = Connection::open(&self.db)?;"),
        "a connection with other flags": _with(
            sources, open_rs, opening, "Connection::open_with_flags(db, OpenFlags::default())"),
        "flags that can write": _with(
            sources, "mentis-record/src/lib.rs", "SQLITE_OPEN_READ_ONLY",
            "SQLITE_OPEN_READ_WRITE"),
        "no query_only": _with(
            sources, "mentis-record/src/lib.rs", "PRAGMA query_only=ON; ", ""),
        "immutable": {**sources, helper: 'const U: &str = "file:x?immutable=1";'},
        "attaching another file": {**sources, helper: 'const A: &str = "ATTACH ? AS other";'},
        "another name for Connection": {
            **sources, helper: "type C = mentis::Connection;\nfn c(p: &Path) { C::new(p); }"},
    }


def _harmless(sources: dict[str, str]) -> dict[str, dict[str, str]]:
    """What the check must let by: tidying, and r1-bench's trace as `8ceb70a` has it."""
    open_rs = "mentis-record/src/open.rs"
    return {
        "the opening reworded and rewrapped": _with(
            sources, open_rs, "let conn = Connection::open_with_flags(db, OPEN_FLAGS)?;",
            "let opened = Connection::open_with_flags(\n        db,\n        OPEN_FLAGS,\n    );\n"
            "    let conn = opened?;"),
        "lines added after the opening": _with(
            sources, open_rs, "let conn = Connection::open_with_flags(db, OPEN_FLAGS)?;",
            "let conn = Connection::open_with_flags(db, OPEN_FLAGS)?;\n"
            '    #[cfg(feature = "sql-trace")]\n    let conn = crate::trace::switched_on(conn)?;'),
        "a door in a comment or a string": {
            **sources, "mentis-server/src/words.rs":
                '// std::fs::read(corpus.db)\nconst W: &str = "File::open is a way in";'},
        "a door in a test item": {
            **sources, "mentis-server/src/words.rs":
                "#[cfg(test)]\nmod tests { fn t(p: &Path) { std::fs::write(p, b\"x\"); } }"},
    }


def test_corpus_db_is_opened_read_only_and_only_through_sqlite():
    sources, manifests = _workspace()
    assert len(sources) > 5, "the workspace's source is where it was"
    assert door_violations(sources, manifests) == []
    for what, planted in _planted(sources).items():
        assert door_violations(planted, manifests), f"it didn't see {what}"
    for what, tidied in _harmless(sources).items():
        assert door_violations(tidied, manifests) == [], what
    with_another_dependency = {**manifests, "mentis-ops/Cargo.toml": 'rusqlite = "0.41"'}
    assert door_violations(sources, with_another_dependency), "it didn't see a second dependency"
