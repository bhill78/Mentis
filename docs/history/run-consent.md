> **Historical.** Retired on 2026-12-10 (execution simplification) and removed from the code on
> 2026-12-11. This describes a mechanism Mentis no longer has; it is not current architecture or
> implementation guidance. Current: [docs/execution.md](../execution.md).

# Run-scoped execution consent (2026-10-29)

The contract the Mentis, MARS and Fluid parts of run consent build to. An authorized
development task proceeds through ordinary operations inside its approved workspaces
without the owner answering the same permission question again and again; anything
beyond the task's boundary is still asked, or refused.

## What it is not

- **Not a second authorization system.** Permission requests are answered where they
  always were: MARS forwards each `session/request_permission` to Mentis, and
  `mentis/web/permissions.py` answers it under the run's grant or asks the owner with a
  decision form. Consent is one more input to that answer, read from the record.
- **Not authority from a request.** A command being asked for grants nothing. An agent
  cannot give itself consent; consent comes from the owner, on the original request or
  later on the run, and a delegated child inherits it only narrowed.
- **Not Task Gravity.** `follow_up` says whether side work may be *pursued*; consent
  says which *operations* need asking. Neither implies the other.
- **No sandbox is disabled and no shell command is auto-approved wholesale.** A shell
  command is allowed only when every part of it is classified (§3) and inside the task's
  boundary; Antigravity, which cannot ask and is confined by its sandbox, is the one
  exception (section 5). A runtime's persistent "always allow" option is never chosen.

## 1. Consent on a request

Recorded on the owner's request as `detail.consent` of its `expectation-recorded` act
(posting: a dispatch spec's `consent`, beside `follow_up`):

```json
{"mode": "task",
 "workspaces": ["C:\\Work\\MARS", "C:\\Work\\MARS-wt"],
 "categories": ["read", "edit", "test", "build", "run", "git"]}
```

- `mode`: `"ask"` (default when absent: ask for each operation the grant does not
  already cover), `"task"` (operations within the task's boundary proceed without
  asking), `"deny"` (as `task`, but never wait for the owner: anything that would be
  asked is refused at once and logged), `"all"` (Approve All: every permission request
  the runtime makes is approved without asking the owner, the protected locations -- a
  Brain, MARS's data, credentials -- included, each one recorded; the owner's explicit
  choice, 2026-10-29. It is consent only: it grants no Mentis operation, which
  `/api/worker` still checks against the run's grant, and gives the runtime no
  capability).
- `workspaces`: absolute existing directories. The request's declared repository
  directory is always included. Never a Brain, MARS's data directory, or a credential
  location (refused in words).
- `categories`: what kinds of operation are routine for this task. Default
  `read, edit, test, build, run, git`. Optional: `delete` (recursive deletes),
  `git-remote` (fetch, pull, push, clone), `network`, `install` (package installs).

Effective consent is read from the request's lineage (`mentis.operational.consent`):
the original request's consent, replaced at any level where the owner changed it
(`consent-set`, a reply of the owner's that continues the work, or a follow-up of
theirs handed to it with `attach_follow_up`), and only ever narrowed below that. Workspaces of a child are those of
its parent; the child's own run workspace counts only when it is inside them. A
request whose lineage reaches no owner-given consent is `ask`.

## 2. Changing it on a run (owner only)

`GET /api/runs/<run>/consent` returns
`{"run", "consent": <effective>, "operations": [...], "applied": <what MARS reported>}`.

`POST /api/runs/<run>/consent` with any of:

- `{"mode": "ask"|"task"|"deny"|"all"}` changes the task's consent for subsequent
  operations. Recorded as a `consent-set` act by the owner, caused by the run's request.
- `{"workspaces": [...]}` replaces the task's workspaces; `{"add_workspace": dir}` adds one.
- `{"allow_tool": key}` / `{"revoke_tool": key}` allows or revokes one tool for this run
  only. Recorded as a `consent-set` act caused by the run (`scope: "run"`).

The effective consent is on every run row (`/api/working`, `/fluid/api/runs`) as
`consent`:

```json
{"mode": "task", "label": "Routine work in the approved workspaces proceeds",
 "workspaces": ["C:\\Work\\MARS"], "categories": ["read", "edit", "test", "build", "run", "git"],
 "tools": ["pytest"], "source": "request" | "owner-changed" | "inherited" | "none",
 "applied": {"enforced_by": "client", "workspaces": ["C:\\Work\\MARS"]} | null}
```

### While the run works (item 5.7, 2026-11-12)

A change decides every later permission request of the run: the policy reads the consent
in force for each one. It also decides **a request the run is already waiting on**: the
owner's `consent-set` wakes each open wait (`permissions._wake_waits`), which decides its own
request again under its own run's consent. If the new consent allows or refuses it, the
question is closed as lapsed with reason `consent-changed` (under the write lock, so an owner
answer that landed first stands), and `operation-answered` records the authority (`task`,
`all`, `tool`, `deny`). If it is still to be asked, it keeps waiting. A change to one run
never answers another run's question, because each wait reads its own consent. A task-scope
change does reach the runs of work that task delegates, as it always has.

Both the GET and the POST answer carry `effect`: how the consent in force reaches this run.
It is judged from what MARS reported applying when the session opened (`mars/consent`, now
kept on the run's observation as soon as the session opens, `RunSpec.on_open`), never from
the choice alone (`permissions.change_effect`):

| `state` | `at` | when |
|---|---|---|
| `applied` | `next-request` | `enforced_by: client` (claude, kimi, other ACP), or codex with `escalations_to: client` (requests to leave its sandbox) |
| `pending` | `restart` | a claude run whose compiled rules are now too wide is being halted and restarted fresh (`compiled_runs`) |
| `pending` | `next-run` | antigravity (rules fixed at open; MARS refuses to change them); codex whose own reviewer answers; an ended run |
| `pending` | `session-open` | the session has not opened yet: it is given the consent in force when it opens |
| `unsupported` | — | `enforced_by: none` (local in full access, unrestricted host without asking) |
| `unknown` | — | this server does not hold the run, or MARS did not say |

After a change, `effect.answered_now` lists the waiting requests it answered.

## 3. Operations (`mentis/operations.py`)

Every request is described as one **operation**, and the question the owner sees is that
description, never the raw command:

```json
{"summary": "Edit examples\\run_turn.py with PowerShell",
 "action": "edit", "category": "edit",
 "resources": ["C:\\Work\\MARS-wt\\local-tool-trace\\examples\\run_turn.py"],
 "workspace": "C:\\Work\\MARS-wt\\local-tool-trace",
 "why": "Working on: Repair the local backend's tool trace…",
 "agent_says": "Update the finish-tool handling",
 "tool": "powershell:Set-Content", "tool_label": "Set-Content",
 "within": true, "outside": [],
 "command": "Set-Content -Path examples\\run_turn.py ...", "cwd": "C:\\Work\\MARS-wt\\local-tool-trace",
 "kind": "execute"}
```

- `category`: `read`, `edit`, `delete`, `test`, `build`, `run`, `git`, `git-remote`,
  `network`, `install`, `mentis` (the run's own Mentis tools, already checked by
  `/api/worker`), or `other` (not classified: an unknown program, inline code,
  command substitution).
- `within`: inside the task boundary — every resolvable path it writes or runs in is
  inside the approved workspaces, it touches no protected location (Brains, MARS data,
  credentials) and no guarded file (`.git` internals, agent and editor settings), and
  its category is permitted. `outside` lists, in words, each reason it is not.

How a request is answered, in order:

1. **The run's grant** (unchanged): reads anywhere that is not protected — including a
   shell command classified wholly as `read` — the run's own Mentis tools, and edits
   inside the run's workspace that touch no guarded file.
2. **Consent**: `within`, `mode` `task` or `deny`, and the category permitted → allowed; or a
   tool allowed for this run and the operation `within` its workspaces → allowed.
   With `mode` `all`, anything else with an allow option → allowed (`by: "all"`).
3. `mode` `deny` → refused at once.
4. Otherwise **the owner is asked** with a decision form whose question is the
   operation's summary. Its options, each with a consequence:
   - *Allow once* — this operation only.
   - *Allow `<tool>` for this run* — this tool's operations inside the approved
     workspaces, until the run ends (only when `within` apart from consent).
   - *Allow within this task* — routine operations inside the task's workspaces, for
     the rest of this task (only when `within` apart from consent); or, when the
     operation is outside only because of where it works, *Allow within this task,
     adding `<dir>`*.
   - *Deny*.

   Only *Allow once* and *Deny* are offered for anything outside the boundary for any
   other reason.

The form act's detail carries `{"permission": true, "run", "operation": {...}}`, and
`Conversations.decision_form` returns it as `operation`.

## 4. The record

- `consent-set` (owner): a change of a task's or run's consent, as above.
- `operation-answered` (the run's actor): each request answered without the owner, or
  by the owner through a form: `{"operation": {summary, category, tool, within,
  command (≤ 2000 chars)}, "answer": "allowed"|"refused", "by": "grant"|"task"|"tool"|
  "owner"|"deny"|"all"|"unanswered", "form"?}`, caused by the run.
- What the run then did is already on its end act: `tool_calls` (title, kind, status,
  paths, as MARS reported them), and how MARS said consent was enforced
  (`runtime_evidence.consent_applied`). Nothing is recorded twice.

## 5. MARS (`_meta["mars/consent"]` on `session/new`)

`{"mode": "ask"|"task"|"deny", "workspaces": [abs dirs]}` -- Approve All is sent as
`task`: it is Mentis's answer, not a runtime capability. MARS:

- adds `workspaces` to the session's additional directories, so each runtime's own
  mechanism confines the work to them (Claude's added directories, Codex's sandbox
  writable roots, Antigravity's `--add-dir`);
- refuses a consent combined with options that disable a runtime's sandbox
  (Antigravity `sandbox: false`);
- still forwards every permission request and still picks no allow option itself.
  Headless Antigravity cannot ask, so a command with no allow rule ends its turn:
  Mentis also sends the `allow` option `command(*)` under Approve All, and under
  `task` when `test`, `build` or `run` is in the categories (`runtime_options`).
  Every other consent sends nothing and its commands are refused. Such a command
  is not classified (section 3): the `enforced_by: "sandbox"` confinement is what
  holds it, and `--sandbox` stays on;
- reports in the `session/new` response `_meta["mars/consent"]` what applied:
  `{"mode", "workspaces", "enforced_by": "client" | "sandbox+client" | "sandbox" |
  "none"}` — `none` for a backend that neither asks nor confines (the `local` worker's
  `full` access mode), so the record can say consent was not enforceable there.

## 6. Fluid

- Composer settings: *Each operation is asked* / *Routine work in the task proceeds* /
  *Never wait for me (refuse what would be asked)* / *Approve all*, and the task's
  workspaces. Choosing Approve All says its risk in the danger colour; while it holds,
  the run panel is edged in that colour, says the risk, and can change the mode.
- A permission question shows what the agent wants to do, what it affects, why it
  relates to the task, and what each answer covers; the exact command is under
  *Details*.
- Quiet Chat's run Permission (Working tab, `quiet2/activity/RunControls.tsx`) shows the four
  modes in one compact row. The mode in force is marked by a check, weight and an edge, so
  colour is not the only cue. What each mode means, and what a change does, are tips shown
  on hover and keyboard focus (accessible descriptions), not standing prose. Beside the row,
  `effect` appears as a compact badge (glyph and words; the server's sentence is its tip).
  Execution Mode sits on its own row, fixed.
- The run panel shows the consent in force, lets the owner change the mode and revoke
  a tool for subsequent operations, and lists the operations answered so far.
