# Coordination responsibility and the capacity policy

Two native capabilities that carry what the migration runner kept outside Mentis (the
`COORDINATOR` file; `selection.json` and `models.json`). Both live in the record, both are the
owner's or derive from the owner's grants, and neither runs anything on its own.

## Who coordinates a Work

A Work (a trunk request) has at most one coordinating Participant: the one who keeps it and the
work delegated under it moving, integrates what comes back and routes what needs a decision.

- **Record.** `coordination-assigned`, an operational act caused by the Work, `about` the new
  coordinator, detail `{coordinator, from, from_act, role, grants}`. The newest one is in force.
  Nothing expires it; no heartbeat, timer or status read transfers it.
- **Who may record it.** The owner, at any time: `POST /api/work/<request>/coordinator`
  `{"to": "ent-...", "because": "..."}`. The current coordinator, handing it on: agent op
  `transfer_coordination(to, because, expectation?)`. While nobody coordinates the Work, its current
  carrier, from a run carrying that Work, may name the first coordinator. An agent needs
  `coordinate` both on the request its run carries and in the authority in force on the Work it
  names. Everything else is refused and the refusal says who may.
- **Where.** Only trunk Work: not a question (`expects` decision/input), not work delegated under
  another (coordinated with its parent), not met or withdrawn Work. The target is a Participant
  that stands.
- **What it grants.** Nothing. Authority, consent, Task Gravity and reach are unchanged.
- **Where it shows.** `work_overview` items carry `coordinator: {participant, since, act, by}`.
- Code: `crates/mentis-server/src/coordination.rs`; Python shows it in `Surface.work_overview` and
  refuses the op (it is answered natively). Tests: `tests/turns.rs`
  `coordination_changes_hands_only_by_who_may`, `tests/kept_work.rs` (`coordinated` transition).

## The capacity policy

The owner records it: `POST /api/capacity/policy` `{"policy": {...}, "because": "..."}` writes a
`capacity-policy-set` act; `GET /api/capacity/policy` reads the one in force. `{"policy": {}}`
records that none applies. With none recorded selection is exactly what it was. It is applied by
native dispatch only; a server whose runs Python dispatches does not read it.

```json
{"weights": {"claude/opus": 2.5, "claude/claude-fable-5-2": 2},
 "reserve": {"claude": 0.10},
 "concurrency": {"total": 12, "runtimes": {"claude": 8, "codex": 10},
                 "models": {"claude/claude-fable-5-2": 1}}}
```

- **Weight** (`runtime/model`, default 1, at most 100): a run counts its weight against its
  runtime's weighted concurrency cap, and needs `reserve * weight` of the runtime's shared window
  still unused. A window whose figures are not established is not zero: no reserve is judged on it.
- **Caps**: `total` live runs across all Work; per runtime the most its live runs may weigh
  together; per model the most live runs of it (aliases matched through the runtime's catalogue).
- **Where it is judged.** At selection, as holds beside the record's quota holds (basis
  `capacity-policy`): the chooser passes over what the policy does not admit now and says why in
  its account. At registration of the run, atomically under the native control lock: a run
  selected in a race that would exceed a cap ends before it starts with "not started: ...", and its
  work stays open, as after a quota refusal. Live runs are the ones this server holds.
- **Measured weights** (evidsel, owner 2026-12-03; LEARNING-FROM-WORK recommendation 8). Where the
  policy is in force but states no weight for a model, the weight is what recorded runs drew instead of
  the default 1.0: for each runtime, its unit (reported cost where at least 5 of its recent runs report
  one, else reported input+output+reasoning tokens), the median of its recent runs, and a model's median
  against it -- of the work being placed (same Persona, Workflow, requirements) where 5 such runs exist,
  else of any work; fewer runs measure nothing and 1.0 stands. A live run of other work is weighed by
  model alone. Read at admission only when a policy is in force: the newest 100 `result-returned` acts
  by the act index plus each run's start and request by id (`mentis_ops::evidence::draws`), so its cost
  never follows the record's history. The owner's stated weights always win; a measure is never written,
  never part of `GET /api/capacity/policy`, and a hold that rests on one says so ("weight 2.5 (measured:
  the median reported cost of 7 recent runs of claude/opus against 31 of claude)"). Capacity only: no
  quality is read. Tests: `capacity_policy` `measured_weights_*`, `this_kind_of_work_*`.

- **Node caps** (`concurrency.nodes`, e.g. `{"local": 2}`): the most live runs on one execution
  node (`local` is the server's own machine; others by their `node-...` id). A node at its cap is
  not offered at selection (the account lists it `excluded` with the reason) and a run raced past
  it is refused at registration, so the owner can keep the machine that serves DAY-TO-DAY to light
  work while linked nodes take the rest. A request that names a node at its cap is refused, not
  moved.
- Code: `crates/mentis-server/src/mars/capacity_policy.rs`, `mars/control.rs`
  (`register_charged`), `mars/selection.rs` (`with_policy`). Tests in those modules.

## Placement by what a node declares

A node declares what it offers beyond its runtimes: `mentis-server node ... --capability
build:rust --capability repo:mentis` (repeatable; plain names of letters, digits and `:_-.`, at
most 50), and the server's own node through `MENTIS_NODE_CAPABILITIES` (comma-separated). Its hello
carries them; selection counts them among each of that node's runtimes' capabilities, so a request
whose recorded requirements `requires` one is placed only on a node that declares it, and refused
in the selector's words where none does. Node capabilities are their own namespace: a runtime
capability (`chooser::KNOWN_CAPABILITIES`, e.g. `isolate_from_machine_config`, `write_unattended`)
is refused as a node's `--capability` and ignored in a node's hello, so a node never makes a
runtime that does not declare one eligible for work requiring it. Which runtimes a node can run is still MARS's report
(available and signed in). Code: `mars/node.rs` (`capabilities`, the hello), `mars/selection.rs`
(`place_of`), `mars/mod.rs` (`local_facts`); tests `selection::tests::a_node_at_its_cap_*`,
`a_requirement_a_node_declares_*`, `a_node_cannot_declare_a_runtime_capability`.

## Kimi capacity

Not readable over ACP: kimi-code's ACP `/usage` reports session tokens only; plan quota comes from
its OAuth usage endpoint, reached only by `kimi web` or the TUI. MARS keeps reporting Kimi
exhaustion from failed turns.

## Coordinating around a dependency (`coordinate_work`)

Agent op `coordinate_work(action, expectation?, on?, context?, because, deadline_s?, runs_most?,
pause_s?)`; the owner's `POST /api/work/<request>/coordinate` takes the same body. Code:
`crates/mentis-server/src/dependency.rs`; Python refuses the op (answered natively).

- `affected`: what depends on a request (named in `expectation` or `on`, once; default the one
  the run carries) -- work that declared it waits on it, work raised under it -- each with its state (`met`, `live`, `suspended`, `owner-stopped`, `withdrawn`, `open`).
- `hold`: the request waits on `on` (a `work-awaited` act, as `await_work` writes); its live runs
  are asked to stop (`execution-stop-asked` by the holder; the door cancels them once durable).
  `context: valid` resumes its session when released; `invalidated` releases it into a fresh
  session composed from the record (`mars::continuity`).
- `restart`: start it again now in a fresh session (`work-restarted`, `reason:
  context-invalidated`, `invalidated_by`); refused while a run is going, a resumption is pending,
  or it still waits on something. Its earlier runs, partial work and cost stay in the record.
- `bound` / `unbound`: the continuation contract, part (d) (`docs/background-work.md`).
- Who may: the owner; the coordinator of the Work the request belongs to, holding `coordinate`
  where that Work's authority holds it; for `hold` and `affected`, also the request's assigned
  carrier from a run carrying it. Met, withdrawn and owner-stopped work is refused.
- A suspension the carrier declares is routed to the coordinator once at its run's end
  (`dependency-routed`). Causes are recorded as `coordination` (outcomecause shape).
