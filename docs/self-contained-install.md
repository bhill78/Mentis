# Self-contained installation

M7 replaces the platform-specific Python installers with the `mentis` Rust application. Packages
contain already-built `mentis`, `mentis-server`, and `mentis-mcp` binaries, Fluid's built assets, and
the route table. Installing or running a package requires none of Python, Rust, Node.js, or Git.

For an air-gapped Linux transfer, build those release binaries and Fluid once on a build machine,
then run `python tools/build_offline_package.py --out DIST --version VERSION`. The resulting
`mentis-offline-VERSION.tar.gz` and its `.sha256` sidecar are the transfer unit. After checking and
extracting it, run the archive's `bin/mentis install --package EXTRACTED_DIR ...`. A later archive is
the manual update unit and is applied with the installed `bin/mentis update --package
EXTRACTED_DIR --config FILE`. Neither operation has a download path. `OFFLINE-CONTENTS.json` records
the exact categories present and absent; `MENTIS-PACKAGE.json` records the SHA-256 of every byte the
installer will copy. The same archive can be used for a clean install or a manual update.

The installed layout has three explicit roots:

- `app`: immutable packaged binaries and built web assets;
- `config`: `mentis.json`, owner credentials, and (for a node) `node.json`;
- `data`: the Brain and mutable application data.

Portable mode places those three directories below one chosen folder. A conventional installation
may place configuration and data elsewhere; it never stores either under `app`.

The topology is one setting, not a collection of services assembled by hand:

- `standalone`: a loopback server with a local Brain;
- `central-server`: a server with a local Brain and an explicitly configured public origin;
- `execution-node`: a paired MARS execution node with no Brain;
- `hybrid`: an execution node whose browser uses the central server, also with no local Brain.

macOS uses the same paths and package contract but remains unverified until hardware is available.
During the migration, Rust-owned capabilities run without Python and remaining compatibility routes
answer unavailable when no optional capability host is installed. The no-Python acceptance test keeps
the exact remaining list until it is empty.

### Current no-Python capability report

The core acceptance path (start, open Quiet, read, plain-text Record-only post and read-back) is
Rust-owned. `POST /fluid/api/posts` owns the exact `action: "record-only"` shape with plain text,
an optional same-Conversation reply and Python-compatible operation-key replay. Rich parts,
addressing, choices and work actions remain the named `record-only-post-shape` capability; without
the compatibility host they answer a non-retryable 503 `CapabilityUnavailable`, never an absent or
crashed Python process. The broad
`python-capability-host-api` and `python-capability-host-fluid` rules are migration safety nets for
unknown compatibility requests, not names for accepted operations. Any further accepted operation
that reaches one must first receive its own named rule, so this report cannot silently become vague.

The optional, isolated Python capability host currently provides exactly five operations. Omitting
it does not prevent the core from starting or operating; only the dependent request reports
unavailable:

- `pdf-text`: mature PDF text extraction;
- `source-web-check`: checks of a public-web collection's options, without a fetch;
- `source-web-survey`: web, RSS/Atom and web-search acquisition;
- `source-local-survey`: mature Git and SQLite acquisition;
- `source-git-check`: Git binding validation before Rust changes the per-instance sidecar.

Their dependency and licensing details are in [Optional Source capabilities](sources/optional-capabilities.md).

`mentis service install --config ...` installs the same launcher flow as a per-user systemd unit on
Linux or a limited per-user Task Scheduler launch entry on Windows. Windows keeps the entry inert
until `mentis service start` explicitly runs it because Windows reserves logon-trigger creation for
administrators. Both platforms use `mentis service start|stop`;
the topology remains entirely in `mentis.json`. Linux replaces the launcher process with
`mentis-server`, so systemd's stop signal reaches the Rust front directly and uses its bounded drain.
Windows retains the installer product's per-user, no-administrator boundary. Neither platform
silently restarts a failed core (`Restart=no` on Linux); a recovery policy remains an owner choice.

### Service settings

A service has no operator's shell to take variables from, so `mentis service install` records its
settings in `mentis.json`. A setting not named on the command line stays as it is.

| Option | In `mentis.json` | What a start is given |
|---|---|---|
| `--runtime DIR` | `runtime` | the agent runtime in `DIR` (below) |
| `--native-dispatch on` | `native_dispatch: true` | `MENTIS_DISPATCH=rust` |
| `--node-links on` | `node_links: true` | `MENTIS_NODE_LINKS=1`: execution nodes may link on the server's port |

`off` removes a setting. A variable already set in the environment of `mentis start` wins over the
recorded setting, and an installation that names neither starts as it did without them. Only a
topology with a server (`standalone`, `central-server`) takes the last two. Settings take effect at
the next start.

A central server that runs no agents itself and dispatches only to linked nodes needs both, and no
runtime of its own (`mentis owner set` gives the credential node pairing needs):

```
mentis service install --config FILE --native-dispatch on --node-links on
```

An installation with its own MARS (below) dispatches natively without `--native-dispatch`, so
`--native-dispatch off` does not stop it dispatching.

### Service logs

On Linux the unit's output is in the journal (`journalctl --user -u NAME`). A Windows task keeps no
output, so where a Windows service is installed, `mentis start` writes the launcher's start-up notes,
the reason a start was refused, and everything the server (or the execution node and its MARS) says
on stdout and stderr to `<data>\logs\service.log`, each line with its UTC time, and still shows it
on the console (on stderr). The log is kept by a small process of its own (`mentis keep-log`, which
`mentis start` runs): it ends when the server does, and a server whose launcher alone was ended (as
Task Scheduler's End does) goes on being logged.

The log is bounded: at most 5 files of at most 4 MiB each. A start moves the last file to
`service.1.log` (the newest earlier one, through `service.4.log`), and so does a write that would
pass the size; the oldest is dropped. There is no timer or background service for it. A second start
refused because the installation is already running leaves the running one's log alone. A log that
cannot be opened is reported on the console and does not stop the start. A start that cannot read
`mentis.json` has no data directory to log to.

Secrets are written as `[redacted]`: the boot secret, a node's token, the values of environment
variables named like secrets (`SECRET`, `TOKEN`, `PASSWORD`, `PASSPHRASE`, `API_KEY`), and any
bearer token, node join code or owner setup code a line shows. So the one-time owner setup code is
not in the log: set the credential with `mentis owner set`, or run `mentis start` in a console.
An installation whose Windows service was registered by an earlier release logs from its next start
after the update, with no re-registration.

## Windows binaries

The Windows binaries (`mentis`, `mentis-server`, `mentis-mcp`, `mentis-launch`, and MARS) link the C
runtime statically (`.cargo/config.toml` of each repository), so a clean Windows needs no Visual
C++ redistributable. `tests/static_runtime.rs` reads their import tables, `build-binaries` refuses
one that loads the runtime, and so does the node kit builder. `RUSTFLAGS` in the environment would
replace the setting.

## Optional offline runtime packages

Agent execution is optional and travels separately from the application. Neither package below is
needed to install, start or read a Brain, and neither is part of the core archive.
`tools/build_offline_runtime_package.py` builds them on a connected machine; both unpack into
`/opt/mentis-runtime` (`tar --strip-components=1`) and each carries a `*SHA256SUMS` file to check
there with `sha256sum -c`.

| Package | Contents | Needs on the target | Licensing |
|---|---|---|---|
| `mentis-runtime-offline-*` | Rust MARS, the deterministic `mentis-test` stand-in (not a model), `etc/backends.json`, `etc/runtime.env` | Linux x86_64, Bookworm-compatible glibc | linked crates listed with texts under `share/licenses/rust`; no project license is declared for Mentis or MARS |
| `mentis-localmodel-offline-*` | relocatable CPython with MARS's local-worker packages, CPU-only Ollama, one model, `etc/local-model.env` | the runtime package; memory for the model and a 32768-token context | model license in `share/licenses/MODEL-LICENSE.txt`; Python distributions listed in `share/licenses/PYTHON-DISTRIBUTIONS.json` (the pinned set includes LGPL and MPL ones and one declaring a proprietary license, `lmnr-claude-code-proxy`: review before any redistribution); Ollama is MIT |

Python here is a dependency of the optional local runtime only.

`mentis start`, and so an installed service, runs the installation with its own agent runtime: the
directory `mentis.json` names as `runtime` (`mentis service install --config ... --runtime DIR`
records it; an absolute path), else `<installation root>/runtime`. Where that directory holds
`bin/mars` (`bin\mars.exe`), the core owns dispatch natively (`MENTIS_DISPATCH=rust`), starts that
MARS, keeps its data in `<data>/mars`, and takes the runtime's variables from `etc/runtime.env`
and `etc/local-model.env` where present: only `MENTIS_MARS_COMMAND`, `MENTIS_DISPATCH`, `MARS_*`
and `OLLAMA_*`. Where it holds no MARS, the core starts the same way and agent-shaped work answers
unavailable. A variable set in the environment of `mentis start` wins over the package's, and
`MENTIS_MARS_COMMAND` set there names the whole runtime (then nothing of the directory is read, and
`MENTIS_DISPATCH` is the operator's to set).

The Linux packages above are used with `--runtime /opt/mentis-runtime`. The local model also needs
`ollama serve` running with the variables of `etc/local-model.env`; Mentis does not start it.
Agent runs start in `<data>/workspace` unless `mentis.json` names another absolute `workspace`.

On a new Brain the owner brings an agent into a Conversation (`POST
/api/conversations/<id>/participants`) and asks it (`POST /fluid/api/posts`); the Python-free core
records both and dispatches natively. Post shapes it does not own yet answer unavailable.

## Acceptance of an installation

| Run | Command | What it shows |
|---|---|---|
| Offline packages and image | `tests/m7_offline_build.sh` (build host) | core, update, runtime and optional local-model packages from one commit; the air-gapped image |
| Air-gapped installation and agent | `tests/m7_offline_run.sh` (build host) | `m7_offline_accept.sh`, then `m7_offline_agent_accept.sh`: new Brain, add an agent, ask it, owner stop, nothing beyond loopback |
| Windows without Python | `tests/m7_windows_no_python.ps1` | install, new Brain, add an agent, ask it through the installed service with its own MARS, activity, result and completion, the reads Quiet Chat makes |
| A second Windows machine as a node | `docs/laptop-node.md` | pairing, a request run on it, and the Windows run there |
| Upgrade rehearsal | `tools/acceptance/upgrade_rehearsal.py` | one copy of a Brain upgraded with an interruption, then verified and deleted |
| Load | `tools/acceptance/load_check.py` | 1/4/8/16 agents and UI probes against the M0 baseline |

The scripts under `tests/` need only the build host's Docker (the offline runs) or Windows itself.

## Container

The root `Dockerfile` is the release image. Its build stages contain Cargo and Node; its final stage
contains neither of those nor Python. It runs as the unprivileged `mentis` user and declares
`/var/lib/mentis` as its volume. Mount a Brain at `/var/lib/mentis/brain`; configuration created by
the common launcher is kept at `/var/lib/mentis/config`. `MENTIS_MODE=central-server`,
`MENTIS_PUBLIC_ORIGIN`, `MENTIS_HOST`, and `MENTIS_PORT` select server exposure. The development
pytest image remains `Dockerfile.dev` and is what `compose.yaml` builds.

The owner credential is `config/owner-auth.json`, never in the Brain and never in immutable
application bytes. `mentis owner set --config ... --passphrase-env ...` creates or changes its
scrypt passphrase, and `mentis owner token` issues a bearer device session. The environment form is
for unattended installers and test rigs; interactive first-run setup remains the browser flow.

For a configuration that owns a Brain, `mentis brain create --config ...` explicitly creates a new
one at `data/brain`. Creation is implemented inside `mentis-record`, under the same maintenance lock
as readers and writers. It writes the current schema ledger, the five chained migration-evidence
acts, and the schema mirror in one transaction. The installed-product command then appends the
minimal local vocabulary, the `@owner` Participant and a `Welcome` Conversation through the one
Rust writer, so the new Brain can immediately accept a Record-only post and Find it; the full
optional baseline and welcome tour remain separate content. It refuses an existing Brain or an
interrupted restore and does not turn ordinary startup into an implicit creation path.

An existing adopted Brain is advanced explicitly with `mentis brain migrate --config ...` (or
`--brain ...` for an offline maintenance rig). The Rust runner holds the cross-language exclusive
maintenance lock and ports the frozen migration definitions: attested erasure and the reference
index, the operational-act index, both FTS indexes and their transactional triggers, and the query-
plan correction. Every pending ledger row, chained `schema-migrated` evidence act, index backfill,
and the schema mirror commits in one transaction; Python's verifier accepts the result. Ordinary
startup never migrates silently. The managed updater takes and verifies the required backup first.

`mentis update --package ... --config ...` verifies every package byte before changing the
installation. With an installed service it runs the durable common transaction: take the update
lock; stop through the platform boundary (the Rust front drains); create and verify a stepped
local-recovery backup; apply the Rust migrations; retain and activate application trees; start; and
wait for an HTTP health answer. `config/update-journal.json` resumes an interruption at the last
completed boundary. An interrupted `.partial` backup is retained and a fresh checked backup is
taken. If health fails without a migration, the verified previous reader is switched back and
checked. If this update migrated the Brain, compatibility is not guessed: the service stays stopped,
both releases and the backup remain, and explicit attention is required. Completed journals move to
`config/updates/`. The lower-level activation remains reversible, and `mentis rollback --config ...`
verifies and swaps retained trees without deleting either one.

`mentis backup create --config ... --dest ... [--portable]` takes the database through the
existing stepped Rust writer backup, then writes the established `BACKUP.json` format. A local
recovery backup carries the database and auxiliary Brain state while verifying referenced stored
files in the live Brain. A portable backup additionally carries every sound, non-purged stored
file—including unnamed files—and reports corrupt, misplaced, or unfinished store entries without
copying them. Both kinds are written as `.partial`, hash- and chain-checked, and renamed only after
verification. `mentis backup verify --backup ... [--config ...]` is read-only.

Restore is also explicit: `backup restore-plan` writes nothing and returns a digest covering the
backup and current target; `backup restore` requires that current digest. It takes the same
cross-language exclusive maintenance lock, writes `.mentis.restoring` before moving anything,
moves replaced state into a named quarantine, places `corpus.db` last without foreign SQLite
sidecars, records a chained `brain-restored` act, and keeps the quarantine. An interrupted Rust
restore is continued or reversed with `backup resume --id ... [--reverse]`; neither direction
deletes the state it moves aside.

`backup list` reads the corpus-specific backup tree beside Brain data under the shared maintenance
lock. `backup prune` is a dry run unless `--confirm` is present. It retains the newest usable backup
and recovery point, the newest five of each, every backup younger than 30 days, unfinished-restore
references and pins, live-store-damaged recovery points, and the last usable backup/recovery point
before each breaking migration. The owner releases a pre-migration hold explicitly with
`backup release --id ID --confirm ID`. Even an otherwise valid confirmed prune refuses to remove
the last complete backup unless `--allow-no-backups` is also present. Managed updater recovery
points use this same corpus-specific tree, so they participate in retention rather than living in
application bytes or an unlisted directory.
