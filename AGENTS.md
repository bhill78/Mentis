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
- At the start of a piece of work call `orient` and `recall`, then `record_request` in the
  Conversation carrying it; `brief(conversation, expectation=...)` gives the Persona, Workflow,
  governance and context Mentis applies to that request. At the end call `record_outcome`, and
  `record_material` for a durable finding or lesson.

## Technical controls the code enforces

- **One door.** Every agent operation is checked at `/api/worker` against a grant
  (`mentis.worker.permitted`; Rust's door for what Rust owns). A capability is added as an
  operation there, never as a side route; reads stay reads.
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

## Owner direction not yet established in the Brain

The owner made the two release requirements below standing (2026-11-19); they are kept here only
until they are established in the Brain through Mentis, and then this section is removed.
Direction the owner gave for one assignment (for example the Rust-first migration's Rust-first,
Python-boundary and self-contained-installation direction) is not repeated here: it belongs to
that work's own Conversation and plan (`docs/rust/README.md` points to it).

- **"Deploy to DAY-TO-DAY" is the whole release lifecycle** (owner, 2026-11-19, standing;
  recorded in the Brain as `ent-5507d6494063`, not yet established): not complete, and never
  reported as done, until all eight hold — changes committed; integrated into main of each
  repository; main pushed and confirmed; artifacts built from those commits; tests and
  independent review passed; verified on TEST; promoted without interrupting active work;
  production's health and running release verified. Permission to deploy covers the approved
  change only. Commands: `tools/env/README.md`.
- **TEST is a persistent integration environment** (owner, 2026-11-19, standing): it serves
  `test/integration`, into which accepted work is merged; no feature silently leaves TEST because
  something else needs verifying; removing an integrated feature needs the owner's explicit
  authorization; DAY-TO-DAY receives the approved integrated candidate through the release
  above. The release tool enforces the mechanics (`tools/env/README.md`).
