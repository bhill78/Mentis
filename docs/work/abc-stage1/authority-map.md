# Authority map — self-governance baseline and intervention/dead-end audit

Part **C0** of the first-stage plan (`adm-b9e7e83903c4`), carried under request `opr-94f7d7ba7707`
(delegation `opr-84303c5a3be2`), posted as `ent-88e6b3b90514` in Conversation `ent-bacf8223978b`.

Status: **evidence and documentation only.** No policy, bootstrap, governance or runtime file was
changed by this part, and none is proposed for change here. Nothing in this document establishes,
revises, broadens, narrows or retires any governing material, and no finding below is authority to
act. N1–N6 are carried forward verbatim as settled baseline; they are not reopened or
reinterpreted.

## Where the facts come from, and the one evidence limit

| Tree | Identity | Used for |
|---|---|---|
| Installed running release | `20261206-520683e-37312990`, Mentis `520683ea` (`C:\Work\Mentis-env\releases\20261206-520683e-37312990\code`) | **All route/grant/door facts.** This is the code that actually enforced this run's grant. |
| Shared development checkout | `C:\Work\Mentis-workspace\day-to-day\capture-truncation`, branch `test/integration` @ `63c228d5` | This document; the `AGENTS.md` development-version comparison. |
| Brain projections | `orient`, `governed`, `owner_decisions`, `resolve`, `history`, `capabilities`, `resources` on the Mark IV corpus `5375aa0d-af03-4075-9ef4-ba2a8effd296` | Standing governance, decision-form state, live leases. |

`C:\Work\Mentis-env\day-to-day\serving.json` confirms DAY-TO-DAY runs release
`20261206-520683e-37312990`, since `2026-12-06 08:55:59`, `why: "promoted from TEST (full
lifecycle)"`, previous `20261206-8c36cae-f5b171d6`.

**Evidence limit, stated rather than worked around.** When this part began, the checkout's remote
refs were stale — `git cat-file -t 520683ea` → `fatal: Not a valid object name 520683ea`, with
`origin/` refs pointing at older commits — so the running commit was **not present in this
checkout**, and every route fact below was read from the installed release archive rather than from
this working tree. That is still where the route facts come from; the reading was not redone against
Git.

**This changed under this part, mid-run, and the change is another agent's.** By the time this
document was committed, a concurrent run in the same shared checkout had fetched (`origin/test/integration`
advanced `63c228d5` → `520683ea`) and created and switched to branch `work/abc-stage1`. So at
hand-back: `git cat-file -t 520683ea` → `commit`, and `git merge-base --is-ancestor 63c228d5 520683ea`
succeeds, confirming the plan's claim that this checkout's base is contained in current TEST history.
This part performed **no** fetch, branch switch, merge, rebase, reset, stash or clean — base
selection is the integrator's, and A0/B0 are working here concurrently. The branch switch is recorded
here as an observed fact about the shared checkout, not as this part's act.

## Settled baseline: the owner's N1–N6 resolutions, verbatim and by reference

Decision form **`opr-95bbfbcfe1e1`**, asked on post `ent-4deef350bdd9` in Conversation
`ent-f6e9fcb2547d` ("Programme governance consolidation — proposals and owner questions (12-04)"),
asked by `@Claude-CLI-Brians_PC` of `@brian`, because "decisions only the owner can make".

Each resolution below is the owner's own closing text, quoted exactly as the record carries it. Each
is prefixed in its reply post by: *"Owner's consolidated governance response, 2026-12-06 (applied by
the interactive session on the owner's explicit instruction): "*.

| # | Question (subject) | Closing act | Reply post | Owner's resolution, verbatim |
|---|---|---|---|---|
| N1 | `opr-bb67bfeba0f9` — five standing requirements written in AGENTS.md but not established in Mentis | `opr-c400c675cc02` | `ent-a59668030ee1` | "Superseded by the owner's adoption decisions of 2026-12-06." |
| N2 | `opr-fef320599628` — rules already queued as proposals (deployment description; scope expansion; four competing "Verify at the end" texts) | `opr-95432b4771a7` | `ent-10270517db4d` | "Resolved by the owner 2026-12-06: scope expansion and verification are decided by the adopted rules; release reports describe the functionality actually deployed (folded into the deployment-lifecycle rule, no redundant governance)." |
| N3 | `opr-db1385bcae9f` — "You test through a browser link only": standing rule or programme note | `opr-beb919ad437a` | `ent-9d4331657c4b` | "Superseded by the owner's revised acceptance direction adopted 2026-12-06." |
| N4 | `opr-603ebd7900eb` — (a) background mechanisms, (b) decisions cited as the owner's with no record, (c) workspace cleanup conflict | `opr-29b812fe35db` | `ent-2b5e23a31c58` | "Resolved by the owner 2026-12-06: background mechanisms are permitted when bounded, justified and appropriate to the feature; no blanket prohibition or additional standing rule. Workspace cleanup is decided by the adopted rule. Historical decisions are not attributed to the owner without supporting evidence; implementation behaviour is distinguished from established owner governance." |
| N5 | `opr-0a2beeac0795` — machine-wide automatic Mentis attachment for every CLI session | `opr-beda9bd26433` | `ent-6c971ac5ea31` | "Resolved: the obsolete machine-wide Mentis connections were already removed (2026-12-04, as previously directed); nothing repeated." |
| N6 | `opr-3187bf79d753` — two conflicting memory notes (Quiet logo; kvmd authentication) | `opr-e8a53cfcb68f` | `ent-041592af782e` | "Resolved by the owner 2026-12-06: no standing rules are introduced or restored from unsupported historical memory notes; current behaviour is preserved unless a specific change is requested. Not a confirmation that the owner authored either historical statement." |

Carried forward unchanged, as the plan's C0 done-when requires: the **N4** direction on background
mechanisms is "bounded, justified and appropriate to the feature; no blanket prohibition" — not a
revived blanket ban. **N5**'s removal of ambient machine-wide attachment and **N6**'s refusal to
create governance from unsupported historical memory notes stay settled.

The governing material the N1–N3 resolutions point at, now standing in the Brain:

| Subject | Standing record | Supersedes the proposal |
|---|---|---|
| Rust-first | `ent-21193b68b9b2` (established by `ent-05a29063cbc3`) | `ent-37907619d418` |
| Python boundary | `ent-ef8b9752fb08` | — (the proposal itself now stands) |
| Self-contained installation | `ent-7e559836ea44` | `ent-72344f3b8331` |
| "Deploy to DAY-TO-DAY" = whole release lifecycle (eight conditions) | `ent-ff021e4ce567` | `ent-5507d6494063` |
| TEST is a persistent integration environment | `ent-c4d0c031e2ff` | `ent-3b864f14beb8` |
| Owner's acceptance is through a running, reachable interface (N3) | `ent-2c799ddfb678` | — |
| Verification proportionate to the change (N2) | `ent-1374dd4a9a5c` | — |
| Scope expansion requires owner authorization (N2) | `ent-d004ccc34fad` | — |
| Workspace/Git cleanup follows the lifecycle of Work (N4c) | `ent-8adb8a85996b` | — |

`ent-21193b68b9b2` is `state: "stands"`, `attributed_to: ent-5936369158a8 (@brian)`, recorded at
`1796565508.45` — about 21 seconds **before** N1's withdrawal at `1796565529.43`. That ordering is
what "Superseded by the owner's adoption decisions of 2026-12-06" refers to: the owner established
the successors first, which left the question with nothing left to ask.

---

# Findings

Each finding states the **attempted act**, the **existing authority**, the **enforcing door**, the
**evidence**, and the legitimate continuation or owner requirement.

## Finding 1 — Closed questions that would be unnecessary re-asks

**Attempted act.** Putting to the owner, as a new decision, (a) any of N1–N6, or (b) a routine file
claim or technical choice already inside an approved architecture.

**Existing authority.** (a) N1–N6 are closed; the governing material they settled now stands (table
above). (b) `ent-2e7f73340655` §7: "Authority to implement software, coordinate work, delegate tasks
or resolve technical decisions is routine technical discretion within an assignment and confers no
authority to change governance." Claiming a shared path is explicitly authority-free: `mentis/worker.py:372`
`RESOURCES` records that it "confers no other authority, writes nothing outside the record and
assigns nobody, so every dispatched execution and every hand-started session holds all three."

**Enforcing door.** For (b), the lease mechanism itself (`mentis.operational.leases`), which grants
or refuses mechanically and names the holder — no owner decision is in that path at all. For (a),
the decision form, which already records all six as closed.

**Evidence.** The six closures above, each with the owner's resolution text and closing act. And a
reproduced live instance of (b) in this very run: this part's own correctly-scoped claim on
`docs\work\abc-stage1\authority-map.md` was refused by the lease system because A0 holds the
*parent directory* exclusively —

> `path '...\docs\work\abc-stage1\authority-map.md' (exclusive) overlaps path
> 'C:\Work\Mentis-workspace\day-to-day\capture-truncation\docs\work\abc-stage1', held exclusive by
> ent-15d47a2b6ba4 (execution 56bc51d6) for "A0 SVG defect evidence document (svg-diagnosis.md) for
> abc-stage1", since 2026-12-06 15:21:14 UTC, expiring 2026-12-06 19:21:14 UTC`

`resources` confirms two live leases, both A0's (`opr-9e49cf307882` on the directory,
`opr-c70d7b685617` on `tests\fixtures\svg-stage1`). The refusal named four recoveries, all of them
agent-level ("wait", "ask the holder", "use another path", "call `resources`"), and
`who can lift it: the holder (ent-15d47a2b6ba4), or the lease expiring`. **No owner decision is
available or needed**, which is exactly the point: escalating a file-claim overlap to the owner
would be unnecessary intervention.

**Legitimate continuation.** A0's claim is broader than the plan assigns it (A0 owns
`svg-diagnosis.md` and `tests/fixtures/svg-stage1/`; C0 owns `authority-map.md`), so the two parts
write different filenames and contend over no bytes. This part proceeded by writing only its own
assigned file and committing only that path (`git commit -- <path>`), per the CLI and MARS
development Discipline. The over-broad claim is recorded as discovered work for the integrator, not
pursued here and not raised with the owner.

## Finding 2 — The Git-write/`arm_deploy` dead end is closed for TEST, under an explicit grant

**Attempted act (historical).** Finish a deployment from inside a Mentis run — the Markdown Renderer
Maturation attempt, `ent-128690b59552` #748 (`ent-16384e3ab5bd`, 2026-10-16, `codex/01a17bc3`).

**The historical dead end, verbatim:**

> "Deployment cannot finish inside this Mentis run; execute the prepared integration/deployment
> handoff **adm-23f42c51cc87** from an authorized deployment environment." … "Shared Git writes were
> denied and `arm_deploy` is unavailable. Capability routing rejected those requirements as
> unsupported. No merge, publication, or restart completed."

**Is it still a live gap? No — for TEST. It is covered by a native operation under an explicit
grant, and it remains closed for production by design.**

**Existing authority.** `initiate_release` is a *governed* operation. `crates/mentis-rules/src/permitted.rs:80`:

```rust
/// Operations exposed only when the carried Work's authority names them. They are deliberately
/// absent from ordinary organising authority and from hand-started sessions' default authority.
const GOVERNED: [&str; 2] = ["initiate_release", "submit_job"];
```

The owner's own words beside the grant (`GOVERNED_ALLOWS`, same file, lines 87–92):

> "Deploy releases to TEST" — "Deploy an existing release to TEST through the release tool, which
> runs every preflight, drain, switch, smoke and recovery check itself. **Never DAY-TO-DAY or
> production: promoting a release stays yours.**"

`arm_deploy` is gone, deliberately, and the reason is recorded in `mentis/worker.py:397`:

> "(Mark IV's `arm_deploy`, and `web_search` / `web_fetch` reached through the Mentis server, are
> gone: there is no deploy supervisor, and MARS agents have their own web tools.)"

`capabilities` confirms the runtime-capability vocabulary no longer contains `arm_deploy` at all (18
names; none is a deploy or Git-write capability). The historical refusal was *capability routing
rejecting an unsupported requirement*; today deployment is not a runtime capability requirement but a
Work-authority grant checked at the door. **The route changed; the gap did not merely narrow.**

**Enforcing door.** `/api/worker`, via `permitted()`. A `GOVERNED` name reaches a run only through
`organising(Some(operations))` where the carried Work's authority lists it
(`permitted.rs:217–239`); a plain worker scope falls to `base()` and never receives it, and a
hand-started session's default authority (`ORGANISES + COORDINATE`) does not include it. The crate's
own tests assert this (`permitted.rs:428–435`):

```rust
assert!(!plain.contains(&"initiate_release"));
assert!(release.contains(&"initiate_release"));          // with ["coordinate", "initiate_release"]
assert!(!permitted(Some(SESSION_SCOPE), None).contains(&"initiate_release"));
assert!(!permitted(Some("worker"), None).contains(&"initiate_release"));
```

Then `crates/mentis-server/src/front/release.rs` enforces the boundary a second time, on arguments:

- line 302: `"only the mechanical TEST deploy may be initiated by a run; DAY-TO-DAY and production release are owner-only"`, with a test named `production_is_refused_before_any_process_can_start` (line 1461) asserting `environment: "production"` is refused **before any process starts**.
- lines 258–259: `"authorized_by" is not an initiate_release argument: a governed TEST deploy is authorized only by the carried Work's initiate_release authority, which the door` checks. A run cannot assert its own authorization as an argument.
- line 786: `"the Work no longer has initiate_release authority. Nothing was started"` — the grant is re-read, not cached.

**A missing grant still cannot be bypassed.** This is the plan's own caution and it holds in code: the
authority is read from the carried Work at the door, not from the run, its Participant, its Persona,
or any argument it supplies; and there is no UI or shell route around it, because the door is the
only thing that starts the release tool.

**Evidence that this run holds it.** `orient`'s `you_may` for this execution includes
`initiate_release`. That is this part's grant as the server computes it — reported here as an
observed fact about the current authority map, **not exercised**: C0 is documentation only, and
nothing in this part initiated, armed, prepared or launched any deployment.

### Finding 2b — `initiate_release` is absent from the shared checkout's base commit

**Fact.** `grep -rln "initiate_release"` across the checkout at `63c228d5` matches only the plan
artifact under `.mentis-artifacts/`. In the installed running release the same grep matches 29 source
and test files, including `crates/mentis-rules/src/permitted.rs`,
`crates/mentis-server/src/front/{door.rs,release.rs}`, `crates/mentis-mcp/tools.json`,
`mentis/worker.py` and `mentis/operations.py`.

**Why it matters, narrowly.** The plan's part **I** says integration must "Use the existing
persistent TEST integration/release mechanisms with the necessary native release grant". The
designated shared checkout's current base does not contain that mechanism. This is a **base-selection
fact for the integrator**, not an authority gap and not a defect: the plan already directs the
integrator to "create a work branch from the current persistent TEST integration head inside this
checkout" and to "re-read the current AGENTS.md/README from the selected base". Selecting the current
TEST head resolves it. No action is taken here and no owner decision is required.

**Confirmed resolvable, and now actionable.** After the concurrent fetch described above, `520683ea`
is present in this repository: `git grep -l "initiate_release" 520683ea -- crates/mentis-rules/src/permitted.rs`
→ `520683ea:crates/mentis-rules/src/permitted.rs`. The mechanism is one rebase or branch-point change
away, and `63c228d5` is an ancestor of `520683ea`, so no history diverges. The working tree this
document was written against is still the `63c228d5` base, where the grep above finds nothing — the
fact as stated holds for this base; the remedy is simply available now.

## Finding 3 — What is already autonomous, and what remains owner-only

**Attempted act.** Recognising problems, coordinating evidence, opening bounded evaluations, and
recording proposals and outcomes, without asking the owner each time — versus establishing,
changing an authority boundary, or promoting to production.

**Existing authority.** `ent-2e7f73340655` §7 draws the line: agents "may recognise problems, record
evidence and experiences, identify lessons and propose governing changes through Mentis's existing
epistemic and governance mechanisms; establishing, modifying, superseding, broadening, narrowing or
retiring governing material requires explicit authorization through Mentis's established authority."

**The code puts the whole epistemic ladder in every run's hands, and establishment in none.**
`mentis/worker.py:180`:

```python
LADDER_ACTS = ("record_material", "request_adoption", "challenge",
               "withdraw_challenge")
```

`LADDER_ACTS` is part of `ASKS`, and `ASKS` is part of `base()` — "EVERY DISPATCHED EXECUTION,
whatever its scope, including a delegated specialist and an unrecognised scope that fails closed to
the ordinary set. That is what 'default agent capability' was decided to mean."
(`worker.py:627–630`; mirrored in `permitted.rs` `base()`.) The commentary at `worker.py:174–179`
states the limit in the same breath as the grant:

> "`record_material` writes what work taught a run, with its basis, and asks nobody anything;
> `request_adoption` asks the owner to adopt something; `challenge` disputes material with a reason
> and revokes nothing; `withdraw_challenge` takes back the run's OWN challenge, with a reason.
> **None of them confers standing: only the owner adopts.**"

And for revision (`worker.py:167–172`):

> "`propose_revision` writes a CANDIDATE of the same Kind as material this run was delivered, put
> forward to replace it (`proposes-to-supersede`). The material it names goes on standing; **only the
> owner's `establish-replacement` replaces anything.** It is refused for material the run was not
> delivered, so a run can improve the Discipline it worked under and cannot reach any other."

| Act | Held by | Door | Evidence |
|---|---|---|---|
| Propose / record what work taught (`record_material`) | every dispatched run | `/api/worker` → `base()` | `worker.py:180`, `permitted.rs:35–57` |
| Challenge standing material (`challenge`), take it back (`withdraw_challenge`) | every dispatched run | same | same; `withdraw` "refused for anyone the `disputes` link is not attributed to" (`web/__init__.py`) |
| Ask the owner to adopt (`request_adoption`) | every dispatched run | same | `ladder.request` |
| Evaluate / record a verdict (`record_verdict`, `propose_suitability`) | every dispatched run | same | `permitted.rs:46–47` |
| Propose a revision of delivered material (`propose_revision`) | every dispatched run, for material **it was delivered** only | same | `worker.py:167–172` |
| Coordinate evidence, delegate, claim paths, record discovered work/outcomes | every dispatched run | same | `HANDS_OFF`, `RESOURCES`, `ASKS` in `base()` |
| Deploy an existing release to **TEST** | only a Work whose authority names `initiate_release` | `/api/worker` + `front/release.rs` | Finding 2 |
| **Adopt / decline adoption** | **owner only** | owner route, not an operation | `ladder_writes.py:476` — `if by != _owner(cv): raise ValueError("only the owner may adopt or decline adoption")` |
| **Establish / supersede / establish-replacement / revise / set-aside** | **owner only** | owner route (`mentis/web/__init__.py`), not an operation | `web/__init__.py:5805–5807`, `:6207`; set-aside at `:5777–5785`: "only the owner may set aside a challenge; the participant who made it may withdraw it" |
| **Promote to DAY-TO-DAY / production** | **owner only** | `front/release.rs:302` | "DAY-TO-DAY and production release are owner-only" |

**Enforcing door — and the structural reason it holds.** `establish`, `establish-replacement`,
`supersede`, `revise` and `set-aside` are **not operations at all**. `OPERATIONS` is "EVERY
OPERATION, and the one place the list exists. A name absent here is refused by not being present
rather than by anybody remembering to exclude it" (`worker.py:401–404`). None of the establishment
acts appears in it; they live only on the owner-facing route in `mentis/web/__init__.py`, behind an
owner-attribution check. A dispatched run cannot call them, cannot name them, and cannot be granted
them — there is nothing to grant. Establishment is therefore owner-only *by absence*, which is
stronger than a permission check.

**Evidence that the autonomous half genuinely operates**, not merely that it is permitted: in
Conversation `ent-f6e9fcb2547d` itself, `ent-9c7fe7b0c90045f293f108c678e648c5` is an
adoption-effectiveness evaluation **opened by the record** when work ended ("A learning evaluation,
opened by the record when this work ended. It is bounded: read the evidence, answer, record the
outcome."), and `ent-e01299d81aeb436caf3cc8a3dbbbfcd3` records its real evaluation against the
adopted rule `ent-8adb8a85996b`. A bounded evaluation opened and answered without an owner
intervention, which established nothing.

**No new power is proposed.** This finding is a map of current authority. Per the plan's D4, a
positive finding here is not authority, and recognition-and-proposal remains the ceiling.

## Finding 4 — Stale bootstrap text in `AGENTS.md` (concrete, and not grounds to reopen N1)

**Attempted act.** None attempted by this part. This is an observed stale-text fact, reported for an
owner-authorized cleanup by whoever owns that file — not edited here.

**The text.** `AGENTS.md` line 57 carries the heading **"## Owner direction not yet established in
the Brain"**, and lines 59–60 state its own removal condition:

> "The owner made the requirements below standing for Mentis as a whole; they are kept here only
> until they are established in the Brain through Mentis, and then this section is removed."

It then lists exactly five items — Rust-first, Python boundary, self-contained installation,
"'Deploy to DAY-TO-DAY' is the whole release lifecycle", and TEST as a persistent integration
environment — with line 74 asserting of the fourth: "recorded in the Brain as `ent-5507d6494063`,
**not yet established**".

**Why it is stale.** All five are now standing governance in the Brain, established by the owner on
2026-12-06 (the table in the baseline section above). Specifically, the item line 74 calls "not yet
established" is established as `ent-ff021e4ce567`, which supersedes `ent-5507d6494063`. The
section's own stated condition for removal is therefore **met, and not executed**.

**Present in both trees.** Identical at the same line numbers in the installed running release and
in the current development checkout:

```
INSTALLED 20261206-520683e-37312990/code/AGENTS.md:57:## Owner direction not yet established in the Brain
INSTALLED ...:74:  recorded in the Brain as `ent-5507d6494063`, not yet established): not complete, and never
CHECKOUT  63c228d5 AGENTS.md:57:## Owner direction not yet established in the Brain
CHECKOUT  63c228d5 AGENTS.md:74:  recorded in the Brain as `ent-5507d6494063`, not yet established): not complete, and never
```

So this is not an installed-archive artifact that a rebuild would clear: the development version
carries it too.

**This is a real duplicate, recorded against the required bar.** The plan permits recording a
duplicate or conflict "only with actual competing text and applicability evidence". Both hold:

- *Actual competing text* — `AGENTS.md:59–85` states the five requirements substantively, in its own
  wording, as standing direction for Mentis as a whole; `ent-21193b68b9b2`, `ent-ef8b9752fb08`,
  `ent-7e559836ea44`, `ent-ff021e4ce567` and `ent-c4d0c031e2ff` state the same five as established
  governance. Two texts, same subject matter, differing in wording and detail.
- *Applicability evidence* — the file is live instruction for this work, not a dormant document: the
  standing Discipline `ent-cc49ced2e141` directs agents to "Keep to the repository's boundaries
  (AGENTS.md)", and the plan's part I instructs the integrator to "re-read the current
  AGENTS.md/README from the selected base". Agents are being pointed at it now.
- *The conflict it creates* — `ent-2e7f73340655` §2: runtime instruction files "hold only the minimum
  needed to introduce Mentis, explain how to reach and use it, direct agents to it for governing
  information, and meet genuine runtime-specific bootstrap or permission needs Mentis cannot handle.
  If information does not need to be there, it is not there." A section whose content is now
  established in the Brain no longer needs to be there, and its "not yet established" claim is now
  false on its face.

**Enforcing door.** None — and that is the finding. No door prevents a stale instruction file from
being read; `ent-2e7f73340655` §1 is explicit that such a file "never becomes an independently
editable source of authority", but nothing mechanically removes superseded text from it. The
correction is an authorized edit by the file's owner, caught by "Existing development review and
verification" (§6).

**Not grounds to reopen N1.** N1 asked whether the Brain should hold those five requirements. The
owner answered by establishing them, and closed N1 as superseded by that act. The Brain's answer is
complete; only the file's copy lags. Reading this as an open governance question would be exactly
the unnecessary re-ask Finding 1 identifies.

**Checked for an existing follow-up, as instructed.** `find` over the record for an AGENTS.md
bootstrap-reduction or section-removal follow-up returned no recorded work covering it (`find
"AGENTS.md remove owner direction not yet established section"` → 0 matched; `find "AGENTS.md
bootstrap reduction consolidation"` → 0 matched; `find "AGENTS.md"` → 61 turns, none of them a
cleanup assignment for this section). Recorded as discovered work by this part; **no edit made, and
no narrowly-authorized cleanup is proposed here** — `AGENTS.md` is explicitly outside candidate 1
("No MARS, infrastructure, release-tool, AGENTS.md or dependency-manifest change is included in
candidate 1"), and this part changes no bootstrap file.

## Finding 5 — N1–N6 is closed with zero open questions, and `owner_decisions` cannot show it

**Attempted act.** Reading `owner_decisions` on Conversation `ent-f6e9fcb2547d` to learn whether the
N1–N6 decisions exist and are settled.

**The form is closed.** `resolve ent-4deef350bdd9` returns form `opr-95bbfbcfe1e1` with:

```
"pending": false,  "open": 0,  "closed": true,  "closed_at": 1796565534.184145
```

and each of the six questions carrying `"open": false`, a `closed_at`, and a `withdrawn` block naming
the closing act, the owner (`ent-5936369158a8`), the timestamp, the reason and the reply post.
**Zero open questions.** Confirmed independently by `history set=opr-95bbfbcfe1e1`'s cursor
`opr-e8a53cfcb68f`, the last of the six closures.

**But the projection reads empty:**

```
owner_decisions(conversation="ent-f6e9fcb2547d")
→ {"open": [], "answered": [], "open_count": 0, "answered_count": 0}
```

**This is correct behaviour, and the reason is exact.** The six questions were closed by
*withdrawal with the owner's resolution*, not by `decision-answered`. In
`mentis/conversation/__init__.py:4266–4272`:

> "A DECISION THE OWNER WITHDREW IS CLOSED BY THAT ACT, and says so. The withdrawal is the
> decision's own `expectation-met`, by the person it was asked of, marked `withdrawn` and carrying
> their reason — written beside their reply, never inferred from its words. It selects nothing…"

And `crates/mentis-ops/src/owner_decisions.rs:120–149` sorts the acts under each question into two
buckets and then into two output lists:

```rust
if act.is("decision-answered") { answered.entry(cause).or_insert(act); }
else if act.is("expectation-met") { closed.insert(cause); }
...
if let Some(got) = answered.get(&a.id) { ...; settled.push(row); }
else if !closed.contains(&a.id) { open.push(row); }
```

A withdrawal is an `expectation-met`, so each N-question lands in `closed`. It has no
`decision-answered`, so it is not `answered`; and `closed` excludes it from `open`. **A
withdrawn-with-resolution question therefore appears in neither list, and both counts are zero.**

**So the warning in the plan is confirmed, with its mechanism.** An empty `owner_decisions` read on
`ent-f6e9fcb2547d` means "nothing is awaiting the owner and nothing was closed by a recorded
*choice*" — it does **not** mean the N1–N6 decisions are absent, unasked or unresolved. The owner's
resolutions exist and are durable; they are reachable through `resolve ent-4deef350bdd9`
(the form's `withdrawn.because` on each question), through `history set=opr-95bbfbcfe1e1`, and
through the six reply posts `ent-a59668030ee1`, `ent-10270517db4d`, `ent-9d4331657c4b`,
`ent-2b5e23a31c58`, `ent-6c971ac5ea31`, `ent-041592af782e`.

**Enforcing door.** `owner_decisions` is a facts-only read (`READ_ONLY` in `worker.py:417`); it
decides nothing and withholds nothing. The gap is one of projection coverage, not of authority or
record integrity — the record is complete.

**Legitimate continuation.** Anyone checking whether a governance question is settled must read the
decision form, not only `owner_decisions`. No change to either is proposed here; this part records
the fact so the next reader does not mistake the empty read for absent decisions. (The plan's part
C1 is where a presentation-level explanation of a confusing state like this could be considered, as a
read-only explanation that adds no power — it is a later part, not authorized by this finding.)

---

## What this part did not do

- No policy, governance, bootstrap (`AGENTS.md`, `CLAUDE.md`, memory), configuration or runtime file
  was created, edited or removed.
- N1–N6 were not reopened, reinterpreted, renegotiated or treated as proposals.
- No new autonomous governance power is proposed; no D1–D4 trigger was met, so no owner decision was
  asked. Finding 4 is reported as a fact for an authorized cleanup, which is not this part's to make.
- `initiate_release` was **not** exercised. No deployment was prepared, armed, launched or run.
- No duplicate or conflict is recorded beyond Finding 4, the only one for which actual competing text
  *and* applicability evidence were found. In particular, no hypothetical governance defect is
  raised: the historical `arm_deploy` dead end is reported as **closed** (Finding 2) rather than
  carried forward as a present gap.
- No fetch, branch switch, merge, rebase, reset, stash or clean was performed by this part, and no
  path other than this file was written, staged or committed (`git commit -- <path>`). The fetch and
  branch switch to `work/abc-stage1` observed mid-run were a concurrent run's, left as found; B0's
  untracked `tests/fixtures/epistemic-stage1/` was left untouched and uncommitted.
- Nothing was pushed. This part was granted no push, merge or deploy, and took none.
- The live Brain was read through Mentis tools only; no HTTP route was called directly, and no
  fixture or disposable copy of a live Brain was made.

## Discovered work recorded, not pursued

Both are recorded as discovered work carried by nobody — they dispatch no one, ask the owner nothing
and grant nothing; each `may_pursue: false`.

1. **`ent-28df00e460b9` / `opr-b4eb1a7bc345`** — `AGENTS.md` §"Owner direction not yet established in
   the Brain" (lines 57–85) is stale in both the installed release and the development checkout; its
   own removal condition is met and not executed (Finding 4).
2. **`ent-23e54ced060c` / `opr-25985de9e99c`** — A0's exclusive lease `opr-9e49cf307882` covers the
   whole `docs/work/abc-stage1` directory rather than the files the plan assigns it, refusing
   siblings' correctly-scoped single-file claims (Finding 1).

## Focused check run on this commit

The focused check for an evidence document is whether its citations hold. Every code line and quoted
string cited above was verified against the installed running release
`20261206-520683e-37312990` by reading that exact line and matching the quoted text:

```
citation check: 28 line/quote citations — 28 passed, 0 failed
```

Covering `crates/mentis-rules/src/permitted.rs` (5), `mentis/worker.py` (8),
`mentis/conversation/__init__.py` (1), `mentis/conversation/ladder_writes.py` (2),
`mentis/web/__init__.py` (4), `crates/mentis-server/src/front/release.rs` (3),
`crates/mentis-ops/src/owner_decisions.rs` (3) and `AGENTS.md` (2). One case initially reported as
failing (`permitted.rs:80`) was a glob-metacharacter artifact of the shell matcher — `[&str; 2]` —
and was re-verified with a literal (`grep -F`) match; the line is identical.

Line numbers were corrected during this part after an initial draft mixed numbering between the two
trees: all citations are now the **installed release's** numbering, which differs from this
checkout's (for example `arm_deploy` is `worker.py:397` in the release and `:363` in the checkout).

No test suite was run and none applies: this part changed no code, so there is no code under test.
The Brain-side facts rest on `orient`, `resolve`, `history`, `owner_decisions`, `governed`,
`capabilities`, `find` and `resources` reads, each quoted inline above with its reference.
