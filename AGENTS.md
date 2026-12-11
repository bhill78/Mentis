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

- Attach the MCP bridge to your CLI: `python -I tools/mcp_bridge.py --session <runtime> --server <url>`
  (per-runtime commands in `README.md`, "Connect an agent CLI"). An agent started by Mentis gets
  it automatically. For an agent started directly through MARS, supply that command as the
  `mentis` MCP server in the ACP session's `mcpServers`; keep it session-local rather than
  changing machine-wide configuration.
  Optional `--brain <corpus id or path>`: the bridge refuses a server holding any other Brain.
- At the start of a piece of work call `orient` and `recall`, then `record_request` in the
  Conversation carrying it (any Conversation id, including one the owner uses from Quiet Chat; or
  carry the owner's request once the owner grants it to your session). `brief(conversation,
  expectation=<request>)` gives what a dispatched run of that request is given: Persona, Workflow,
  governance, Conversation instructions and what the Brain knows about it. Coordinating acts
  (`delegate`, `summon_participant`, `record_discovered_work`, `take_up`, ...) take
  `under=<that request>` and act in its Conversation.
- At the end call `record_outcome`, and `record_material` for a durable finding or lesson; a
  finding outside your request goes through `contribute`. To ask the owner (Needs You), end with
  `record_outcome(result=partial|blocked, approval={mode:"create", questions:[...]},
  owner_wait=...)`; a hand-started session is not offered `request_input`/`request_decision`.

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
