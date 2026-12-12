# How a run executes

Current as of 2026-12-11. Run consent, Permission Mode and Mentis's per-operation approval were
retired on 2026-12-10 and removed from the code on 2026-12-11; their description is kept only as
history in [`docs/history/`](history/).

## The baseline

- **Native execution is the baseline.** An agent working through Mentis keeps the execution
  capabilities its native CLI would have with equivalent runtime configuration. Mentis adds no
  execution restrictions because an agent is participating in Mentis.
- **Governance stays binding.** Applicable Rules, Instructions, Personas, Disciplines and
  Workflows are delivered to the run with their provenance. If one of them forbids a directory,
  an operation or work outside an assigned area, the agent complies. Mentis observes what the run
  does and identifies deviations; it does not turn governance into a technical block.
- **Mentis does not approve individual runtime operations.** It does not read, classify or judge
  the agent's commands, file edits or tool calls, and it asks the owner nothing about them.
- **A starting directory is context, not a limit.** A run starts in its workspace (the request's
  repository or the run's own directory) and may reach what its runtime and Execution Mode allow.
  Mentis sends no additional workspaces. Before 2026-12-11 extra directories could be named only
  through the retired run-consent forms, so they were removed with them: placement, continuity and
  the secret-file rules read only the run's own working directory.

## What Mentis still decides

| Area | What |
|---|---|
| Work | whether work is eligible and admitted, who carries it, and when it resumes |
| Mentis operations | every agent operation is checked at `/api/worker` against the run's grant (`mentis.worker.permitted`; `mentis-rules::permitted` in Rust). Mechanical `submit_job` offloading is available under carried Work; operational state changes such as `initiate_release` remain held only where the owner's authority on the Work names them |
| Delegation | delegation and lineage authority: what a child may organise is never wider than its parent's |
| Resources | leases on shared resources |
| Runtime | runtime, model and capacity selection |
| Placement | which node a run or a bounded job runs on (`docs/node-jobs.md`, `docs/laptop-node.md`) |
| Execution Mode | `sandboxed` or `unrestricted-host`, chosen for the run and applied by MARS as the runtime's own native configuration; it is a deliberate environment choice, not a permission policy |
| Isolation | MARS gives each run a private home and only Mentis's own `mentis` MCP server, so the owner's machine-wide MCP registrations and behavioural files do not silently join the run |
| Lifecycle | cancellation and the run's process lifecycle (the owner's Stop ends the run) |
| Evidence | what the run did: its tool calls, usage, outcome, and each permission request the runtime raised (`_mentis/native_permission` events), with redaction |

## Protections kept as they are

These are existing protections, kept pending an owner decision (gaps G1, G7, G11). They are not a
design principle and nothing should be built on them.

- **Secret files.** A Claude session is opened with one fixed rule set: its native tools and
  Mentis's tools allowed, and Claude's `permissions.deny` globs for well-known secret file names
  (`.env*`, SSH private keys, `credentials`, `credentials.json`, `auth.json`) in every Execution
  Mode. An Antigravity session in `sandboxed` mode gets `deny_read` rules for the secret files
  found in its workspaces when it starts. The run is told how many were refused
  (`secrets_refused`). Runtimes differ: Antigravity under `unrestricted-host`, and secret files
  outside the workspace, are not covered.
- **A runtime's own permission request.** Where a runtime still sends an ACP
  `session/request_permission` to Mentis, it is answered neutrally from the runtime's own options:
  allow once, or the runtime's persistent allow where that is the only allow offered (some
  runtimes then keep it for the rest of their session). No owner question is opened
  (`mars/permissions.rs`, `runtime_answer`).
- **Questions earlier releases left open.** At startup, permission questions an earlier release
  left open are closed as lapsed (`retire_unconsumable`). This is historical compatibility only.
- **`MENTIS_PROTECTED_PATHS`.** No code reads it; it named the protected roots of the retired run
  consent. It stays in the release tool's launch contract only because DAY-TO-DAY's current launch
  carries it and launch parity compares it, and is to be dropped at the next DAY-TO-DAY promotion
  (`tools/env/mentis_env.py`). It restricts nothing.

The MARS session protocol still carries a consent object (mode `task` and the fixed Claude rule
set); that is MARS's generic client protocol and the carrier of the rules above, not a Mentis
permission mode.

## The record

Old `consent-set` acts, `operation-answered` acts, request specs carrying `consent`, and
permission questions remain in the Brain as history. They are readable where history is shown
and have no live effect. A post or dispatch that still carries `consent` is refused with 422.
A run's Execution Mode and the permission questions answered for it are read at
`GET /api/runs/<run>/execution`.

## Known gaps

- **G5, G10: behavioural provenance.** Runtimes still load project-level instruction files from
  the working directory (Claude `CLAUDE.md`; Codex `AGENTS.md`; Antigravity `GEMINI.md`,
  `AGENTS.md` and workspace rules), so Mentis cannot yet offer exclusively Mentis-managed
  behaviour.
- **G9: Claude MCP isolation.** claude.ai account connectors, plugin and managed MCP servers are
  not read by MARS; a stdio server among them is unchecked.
- **B1.** Loopback trusted-local owner writes.
- **G1, G7, G11: secret files.** Inconsistent across runtimes and Execution Modes (above); an owner
  decision.
