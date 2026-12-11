# Mentis: agent bootstrap

Mentis is the authoritative source of governance, agent behaviour, Instructions, Personas,
Workflows, Disciplines, established Decisions and operational policies. Consult Mentis for the
governing information relevant to your work. This file only bootstraps access to Mentis and meets
necessary runtime requirements; it is not an independent source of governance. Do not add,
duplicate or maintain governing or behavioural information outside Mentis when Mentis can
maintain it; changes to governing information use Mentis's established mechanisms and authority.
If Mentis is unavailable, report it and do not invent substitute governance or assume missing
authority. (Owner Decision "Authority lives in the Brain", `ent-2e7f73340655`.)

`README.md` says what this repository is and what Mentis, MARS, Git and the applications each
own.

## Reaching Mentis

- **Connection.** Each agent CLI registers one MCP server named `mentis`: the installed launcher
  `%LOCALAPPDATA%\Mentis\Mark-IV\mcp_bridge.py --session <runtime> --server <url>
  [--brain <corpus path>]`. The launcher asks the server which release it runs and hands over to
  that release's own launcher, so a registration never goes stale. `http://127.0.0.1:8760` is the
  default local server. `--brain` makes the bridge refuse a server holding any other Brain; name
  it by path, because a copy keeps its original's id. Per-CLI commands, the Python launcher route
  and the native `mentis-mcp`: `README.md`, "Connect an agent CLI". An agent started by Mentis is
  given its own `mentis` server automatically; for an agent started directly through MARS, put
  the same command in that ACP session's `mcpServers` (session-local, no machine-wide change).
- **What it offers.** The server's MCP `instructions` say what Mentis is and when each part
  helps. Native tools remain how the work is done; Mentis adds what one session cannot hold
  alone. Use it as the work needs, not as a ceremony:
  - `recall(work=<the task in plain words>)` when applicable governance or prior knowledge may
    matter. Applicable governance binds the work whether or not it was looked up; where it is
    missing, do not invent it.
  - `brief(conversation)` / `history(conversation)` when joining a Conversation or picking up
    Work.
  - `record_request` when the Work should be durable, coordinated, resumable or visible to
    others; coordinating acts then take `under=<that request>`, and `record_outcome` closes it.
    `record_material` keeps a durable lesson; `contribute` a finding outside any request.
- Seeing something in Mentis does not authorize acting on it: authority comes from the owner,
  applicable governance and the Work carried, and every call is checked at the door.

## Technical controls the code enforces

- **One door.** Every agent operation is checked at `/api/worker` against a grant
  (`mentis.worker.permitted`; Rust's door for what Rust owns). A capability is added as an
  operation there, never as a side route; reads stay reads.
- **Execution.** A run executes natively under its runtime and Execution Mode; Mentis does not
  approve a runtime's individual operations and adds no execution restriction of its own. The
  current architecture, and what is kept only as history: `docs/execution.md`. Run consent and the
  permission pipeline were retired (`docs/history/`); do not rebuild them.
- **Append-only record.** Entries are never rewritten or deleted. The one exception is attested
  erasure by the owner's permanent deletion of a Conversation in Trash (and its `reapply`):
  `docs/rust/M5-erasure.md`. The triggers refuse every other UPDATE and DELETE.
- **One writer.** Rust and Python write the Brain only through the writer in `mentis-record`
  (`docs/rust/README.md`, `docs/rust/contracts/writer.md`).
- **Brains.** Never open a live Brain (DAY-TO-DAY: `%LOCALAPPDATA%\Mentis\Mark-IV\brain`; TEST:
  `C:\Work\Mentis-env\test\brain`) from a development server or test. A copy is made with
  SQLite's backup API from a read-only connection (`file:...corpus.db?mode=ro`), plus
  `mentis-corpus.json`, `presentation/`, `derived/`.

## Development setup

Native Windows first; source and Git on the Windows filesystem outside the user profile (for
example `C:\Work\Mentis`). Docker (`compose.yaml`) is optional, for Linux checks. Building,
testing, test tiers and releasing: `README.md`, `tools/env/README.md`. Background mechanisms and
their bounds: `docs/background-work.md`. The Rust migration: `docs/rust/README.md`.
