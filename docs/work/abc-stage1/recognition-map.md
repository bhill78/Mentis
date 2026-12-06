# Live epistemic recognition, and the Conversation-rail case study

Part **B0** of `abc-first-stage-plan.md` (artifact `adm-b9e7e83903c4`), answering the owner's
objective B in `ent-aea2a9139f51`. **Evidence and documentation only.** No runtime code was changed,
nothing was adopted, no governance was changed, no Kind was invented, and no rail root-cause repair
was investigated or proposed — the owner excluded that from this initiative in the same post
("Do not absorb the rail root-cause repair into this initiative without separate authorization").

Written on branch `work/abc-stage1` in the shared checkout
`C:\Work\Mentis-workspace\day-to-day\capture-truncation`, from base `63c228d5`. Source read:
`crates/mentis-server/src/learning.rs` (native, authoritative) and
`mentis/operational/learning.py` (retained parity reference). Brain read through the Mentis tools
only. Scrubbed fixtures: `tests/fixtures/epistemic-stage1/`.

Kinds are used exactly as `kinds` returns them, read live at **2026-12-06T15:21:16Z**:
`observation` / `source-material` / `note` for what was seen or kept, `outcome` for attempts,
`finding` for conclusions, `hypothesis` (with a falsifier) for uncertain causes, `lesson` for
supported causal learning, `problem` and `solution` where they fit. `rule`, `decision`, `persona`,
`workflow` and `discipline` are governing material read here, never established.

---

## 1. What is live today

Recognition is two hooks and five questions, all native.

| | |
|---|---|
| Hook A, a dispatched run's end | `learning::after_run` (`learning.rs:2102`), called from `front/dispatch.rs:1322` |
| Hook B, inside `record_outcome` | `learning::after_outcome` (`learning.rs:2142`), called from `turns.rs:2703` |
| The five questions, in order | `QUESTIONS` (`learning.rs:1385`): scope-expansion, repeated-correction, repeated-failure, contested-basis, adoption-effectiveness |
| What an ending can produce | at most **one** evaluation (`consider`, `learning.rs:2027`); each fresh signal contributes one key; an event already keyed comes back as `deduped`, not reopened (`key_name`, `learning.rs:1647`) |
| What it never does | it records nothing itself. It opens a bounded request whose brief asks one question and says, in full, that "nothing here is worth preserving" is a complete answer (`ASKED`, `learning.rs:77`) |

**What the five questions read.** Operational acts under one request — outcome claims,
`expectation-met`, `expectation-assigned`, `execution-started`, `work-delegated`,
`delivery-failed`, `follow-up-attached`, the three `MOVED` acts (`learning.rs:54`) — plus that
request's child requests breadth-first, bounded at depth 3 / 40 nodes (`learning.rs:62`); the
carrier's delivery rows that name this request; `disputes` links not closed by a `supports` or
`withdraws`; Kind definitions, for `knowing == "how"`; and word overlap between a short-of-met
claim's summary and standing material (`recall::considered`, `learning.rs:1012`).

**What they never read.** Any epistemic entry's body — `observation`, `finding`, `hypothesis`,
`lesson`, `note`, `problem`. Any `outcome` entry or `outcome-of` link, **including the effectiveness
verdict the hook itself demands**. Anything belonging to another request, Conversation or
Participant. Anything that happened outside a request's run.

Both hooks are per-request: `consider` is asked about one `expectation`, and `failure` counts failed
runs of that same request (`learning.rs:1272`, reading `rec.children(&exp.id)`). **No live detector
can see a recurrence across requests.** That single fact decides most of §4.

### The shape of the Brain this operates on

Counted live at 2026-12-06T15:21:16Z (`kinds`):

| Kind | entries | standing | note |
|---|---|---|---|
| `lesson` | 21 | **0** | every lesson in this Brain is *recorded*; none has been adopted |
| `hypothesis` | 7 | **0** | same |
| `finding` | 38 | n/a | standing not meaningful for its Kind |
| `note` | 150 | n/a | |
| `outcome` | 119 | n/a | 120 `outcome-of` links |
| `problem` | 5 | n/a | |
| `observation` | **0** | n/a | offered first by the evaluation brief; never once used |
| `source-material`, `solution` | **0** | n/a | |
| `rule` | 50 | 16 | 32 history, 2 recorded |
| `decision` | 12 | 6 | |
| `persona` / `workflow` / `discipline` | 26 / 9 / 5 | 5 / 1 / 2 | |
| links | | | `supersedes` 143, `proposes-to-supersede` 60, `establishes` 534, `disputes` 7, `supports` 1, `withdraws` 0 |

Two consequences, stated as findings rather than complaints:

* **`adoption-effectiveness` can only ever be about governing material.** It keeps a candidate only
  if it was *standing* by an establishing link before the ending (`adopted_before`,
  `learning.rs:1048`). With no standing `lesson` and no standing `hypothesis`, the only items it can
  reach are `rule`, `decision`, `persona`, `workflow`, `discipline`,
  `conversation-instruction` — which is exactly what it did reach in the one live case below.
* **The `observation` Kind is unused.** The brief names it first ("an `observation` or `finding` for
  what was seen", `learning.rs:80`) and no entry of that Kind exists. Recorded as an observation
  about Kind use; the cause is not established and no claim is made about it here.

---

## 2. The evidence table

Each row is drawn from the real Brain record or the real repository/environment record, with its
citation. "Noticed by" names which of the five **live** detectors sees the row today; "evaluator's
part" names what remains irreducibly judgement even when a detector does fire.

### 2a. Successes

| # | What happened | Kind the record holds / would support | Noticed by | Evaluator's part |
|---|---|---|---|---|
| S1 | A request ended met; the hook opened an **adoption-effectiveness (applied, observed)** evaluation about the standing rule `ent-8adb8a85996b` ("Git belongs to the work"); the evaluator read the Turn, found genuine application rather than delivery, and recorded `outcome` `ent-d825ba882317` (act `opr-0d12ba30ba50`): result `worked`, `attempted` true. | `outcome` (recorded, as asked) | **adoption-effectiveness** — the only end-to-end live case in the record | the whole verdict. The detector supplies "delivered and named"; that the Turn *used* the rule's trigger-not-mandate distinction to close the owner's question is the evaluator's reading |
| | Citations: evaluation Turn `ent-9c7fe7b0c90045f293f108c678e648c5` (request `opr-f2f232a896d046ea8814800673402c1b`); answer `ent-e01299d81aeb436caf3cc8a3dbbbfcd3`; the ending it fired on: request `opr-13804808be67`, met claim `opr-10018f3450d648dba9e84ceec61e8f99`, context Turn `ent-8092c0aca2cd4ccd8d1ee246db8f9349`. | | | |
| S2 | The same evaluation **set six other things aside as ordinary** and said so on its opening act (`ruled_out`), rather than firing on them. | none required; the opening act carries them | the ruled-out limb of all five questions (`learning.rs:174` `ruled`) | nothing — this is the engine declining to manufacture a signal, which is the behaviour worth keeping |
| S3 | A consequential **successful adaptation** is treated as learnable, not only failure: where a request was claimed short of met twice and then met, `repeated-correction` fires with reading `adaptation` and asks what the corrections changed (`learning.rs:573`, the owner's requirement restated in `learning.py:506-525`). | `finding` or `lesson`, if the evidence supports one | **repeated-correction** (`adaptation`) | what the corrections actually changed, and whether it generalises |

### 2b. Failures

| # | What happened | Kind the record holds / would support | Noticed by | Evaluator's part |
|---|---|---|---|---|
| F1 | A detached restart to `2355e0f` did not happen: under Windows PowerShell 5.1 with `ErrorActionPreference=Stop`, git's ordinary progress line on stderr became a terminating error. Nothing merged, stopped or restarted; DAY-TO-DAY kept serving `3dea184`. The operation's own report was refused (403, missing `X-Mentis-Client`), so it stayed armed until a later report closed it. | `outcome` (result failed) → a `lesson` is supportable here: the cause is established and mechanical | **none fired.** The request's two claims were `partly`, and `repeated-correction` counts only `not-met` (`learning.rs:563`) — see §3a | whether this is one fact about one helper or a general rule about native stderr under PowerShell; the owner then instructed no retry, which ends the matter operationally but not epistemically |
| | Citation: `ent-6e3f63f373d1` (Conversation `ent-e84cc9dffad6` Turn #74), detached op `opr-a9b254fa8c87` on request `opr-b4f720ae513f`; claims `opr-ea5f036c375c` and `opr-a6f20ad66e20`, both `partly`. | | | |
| F2 | A standing rule caused a real loss: the workspace-cleanup rule `ent-10d3837420aa` removed inactive resources "**whatever they hold**", and a sweep on 2026-12-01 deleted a permanent test fixture. | the loss itself is an `outcome` (failed) of the rule; the correction is a `rule` supersession, the owner's to establish | **none.** A scheduled sweep is not a request's run, so neither hook was ever reached | everything. It was in fact recognised — by a human-directed governance consolidation, not by this path |
| | Citations: superseded rule `ent-10d3837420aa`; the supersession proposal `ent-a6b66bd1df20` and its link `ent-73a69ca3b179`, whose reason states "The sweep removed a permanent test fixture on 12-01"; the established successor `ent-8adb8a85996b`. | | | |
| F3 | The Conversation rail was empty on DAY-TO-DAY after R3. | `problem`, then `finding`; a `lesson` is supportable for the decision procedure (§4) | **none, for a reason upstream of all five**: R1/R2/R3 left no Mentis request at all | §4 |

Note the symmetry of S1 and F2: the engine noticed the *successful application* of
`ent-8adb8a85996b`, and nothing noticed the *failure of its predecessor* that made it necessary.

### 2c. Deviations

| # | What happened | Noticed by | Evaluator's part |
|---|---|---|---|
| D1 | Work handed out under a request **after** it was claimed met, with nothing from the person it answers to in between. | **scope-expansion** (`subject ["after-met", …]`, `learning.rs:490`) | whether it was necessary to the request anyway; where the request was recorded by the session that carries it, the brief says in words that what the owner told that session directly is not in the record and must be weighed (`learning.rs:487`) |
| D2 | Discovered work pursued that the owner did not choose and the follow-up permission does not cover. | **scope-expansion** (`subject ["finding-pursued", …]`) | the same question, plus whether the finding's generation was inside the permission |
| D3 | The carrier **changed the Workflow** governing a request, with its reason and evidence. | ruled out as `adapted-and-recorded` (`learning.rs:508`) — deliberately not a deviation | nothing; this is the designed distinction between adapting openly and working outside |
| D4 | Governing material was put forward for supersession under a request. | ruled out as `adapted-and-recorded` (`learning.rs:546`), after asking each named entry's Kind whether it `knowing == "how"` | nothing |

### 2d. Repeated corrections

| # | What happened | Noticed by | Evaluator's part |
|---|---|---|---|
| C1 | Two or more claims of exactly `not-met` on one request (`CORRECTIONS = 2`, `learning.rs:65`). | **repeated-correction** | what the corrections changed |
| C2 | Two claims of `partly` then `met` — the common shape in this record, e.g. F1's request `opr-b4f720ae513f`. | **nothing, deliberately.** `learning.py:506-520` gives the reason in its own words: `partly` is ordinary progress, and counting it would fire on planned progress, on waits and on abandoned work | — |

C2 is a **designed boundary, not a gap.** It is worth stating because `adopted()` draws the line
differently in the same file — there, anything that is not `met` is short of met
(`learning.rs:896`) — and that asymmetry is intentional: `adopted()`'s short-of-met limb is marked
`suspected`, not `observed` (`learning.rs:985`), precisely because it rests on word overlap rather
than an event.

### 2e. Contradictory evidence vs. authorized supersession

These are different things and the record keeps them apart.

| # | What happened | Noticed by | Evaluator's part |
|---|---|---|---|
| X1 | **Four competing versions** of "Verify at the end, within scope" existed at once (`ent-f08d1718838b`, `ent-fb893b2e57f9`, `ent-1380fc5ea315`, `ent-0a911c467d21`) and were consolidated into one text the owner established (`ent-86d5132a9557` → `ent-1374dd4a9a5c`), the proposal's reason citing the owner's own corrected answer `ent-cbd09f011fb7`. | **none.** No `disputes` link was ever written; the conflict was resolved by proposal and owner establishment | the reading that four texts *were* competing rather than complementary |
| X2 | `ent-10c142b563b7` → `ent-28d498e93f3a`; `ent-3eab5d747d20` → `ent-5fe40aaaf12f`; `ent-12b3b0ad4688` → `ent-ce3ebcac5b40`; `ent-5507d6494063` → `ent-ff021e4ce567`; `ent-8d7c436f78f2` → `ent-d004ccc34fad`; `ent-fd9f4a0ea230` → `ent-10d3837420aa` → `ent-8adb8a85996b`. | not a signal, and should not be: **an authorized supersession is not contradictory evidence.** It is the governance mechanism working | — |
| X3 | Material that governs a piece of work stands **challenged** (an open `disputes` link). | **contested-basis**, which says in its own words "investigate its effect rather than assuming reliance" (`learning.rs:879`) and distinguishes delivered-to-this-work from merely supplied-by-the-brief (`learning.rs:855`) | whether the challenged material affected this work at all |

**Evidence limit on X3.** The Brain holds 7 `disputes` links, 1 `supports` and 0 `withdraws`. Their
targets were not identified in this pass; in every row `governed` returned (12 history rules, all 21
lessons) `disputed_by` and `open_disputes` were empty. So: **no live instance of contested-basis was
found, and zero is not demonstrated.** This is insufficient evidence, not nonrecognition.

### 2f. Guidance that ceased to apply

| # | What happened | Noticed by | Evaluator's part |
|---|---|---|---|
| G1 | 32 of 50 `rule` entries, 21 of 26 `persona`, 8 of 9 `workflow`, 3 of 5 `discipline` are history. Each stopped applying by an authorized act, and each is still readable. | not a signal; correctly so | — |
| G2 | A standing rule that **should** stop applying, while it still stands: F2's "whatever they hold" clause, live from 2026-11-28 until superseded on 2026-12-04, with the damage done on 12-01. | **none.** No detector reads a rule's consequences | the whole judgement |
| G3 | **Guidance outside the Brain that ceased to apply and was not corrected**: the "R2 correction" section of `docs/rust/PY-RETIREMENT.md` still reads "The 19 first-round routes are unchanged (in production since R1)." Commit `520683ea` changed two of those 19 and did not touch the document. | **none, and none is possible** — a repository document is not Brain material and no hook reads the repository | — |
| G4 | The installed release's `AGENTS.md` still carries an "Owner direction not yet established" section for items the Brain now establishes (recovered by the Planner; C0 owns it). | none | C0's |

---

## 3. The distinctions the owner asked for, kept separate

### 3a. Application vs. mere delivery

The engine already refuses to confuse them, in words: `facts_words` (`learning.rs:1029`) prints
"delivery: N delivery record(s) say it was given to this work's run; application: the work's own
claim or reply names it — delivery is not application, and silence is not proof it was ignored",
and the verdict instruction makes `attempted` true "ONLY if the evidence shows the work actually
applied it" (`learning.rs:88`). S1's evaluator honoured this explicitly, finding application in the
Turn's own text rather than inferring it from delivery.

### 3b. Nonrecognition vs. insufficient evidence

Three different states, all present in this record:

* **Designed non-signal** — C2 (`partly`), D3/D4 (`adapted-and-recorded`), X2 (supersession). The
  record is read and set aside, with the reason recorded on the opening act.
* **Insufficient evidence** — X3: contested-basis has no found instance, and the 7 `disputes` links
  were not traced. Nothing is claimed about whether it works in practice.
* **Nonrecognition** — F2, F3, G2, G3 and §5: the evidence exists and nothing reads it.

### 3c. Knowledge absence vs. misunderstanding vs. ineffective strategy vs. external limitation

Four labels, applied only where the record supports the label, from real cases:

| Case | Label | Why the evidence supports this label and not the others |
|---|---|---|
| F1, the failed restart | **external limitation** | PowerShell 5.1 turns a native command's stderr into a terminating error under `ErrorActionPreference=Stop`. The helper's logic was right; the host's behaviour defeated it. Not knowledge absence: the behaviour is a documented property of the host, and the same hazard is now written into the standing CLI discipline. Citation: `ent-6e3f63f373d1` |
| `ent-0f208c0113c4` | **external limitation** | Windows' own `curl.exe` on the Schannel backend cannot complete a TLS handshake against an Ed25519 self-signed certificate while OpenSSL- and Python-backed clients on the *same host and certificate* succeed. The lesson's own `limits` field bounds the claim to that stack. The lesson explicitly names the misdiagnosis it invites ("the server/network is broken"), which is the distinction being asked for |
| `ent-0f5fe05c9936` | **ineffective strategy** | Synthetic `DragEvent`s dispatched on the target bypass Chromium's hit-testing, so the check passed on the first commit while a real drag would still have failed. The agent knew what to verify and misunderstood nothing; the *method* could not see the defect |
| `ent-f5610adb280f` | **ineffective strategy** | `git diff --check` with no range checks only unstaged changes, so whitespace already committed by a package is invisible. Again: right objective, wrong instrument |
| `ent-23ec9554656a` | **misunderstanding the task** | A screenshot was cited to the owner as direct visual confirmation of a new component; the component only renders when a Magnet has a frozen answer, and the capture was taken on one without. The integrator's own report had already named the gap in words, and it was still rolled up as met — the task was "show this path works", and what was done was "show a screenshot exists" |
| `ent-cfd1ee3dab03` | **misunderstanding the task** | A Builder reported "I'll report when it finishes" and ended its turn; the test died with the run at 34%. The requirement to finish a check inside the turn was not understood as binding |
| `ent-11a261b8c0a1` | **knowledge absence** | The fixtures could not have revealed that classic `/api/participants` lacks owner `me`, or that the real catalogue held only undeclared runtime defaults; the real endpoint preflight exposed both. The fact was not available from what was being read, as distinct from being available and missed |
| R1 of the rail case | **ineffective strategy**, *not* knowledge absence — see §4 | the deciding evidence was in the same log file, outside the chosen window |

No live detector draws any of these four distinctions. Each is a reading of evidence, and the engine
is built so that a reading is an evaluator's act: `ABOUT` (`learning.rs:91`) hands the evaluator one
question per signal and never answers it.

---

## 4. The Conversation-rail case study (R1 / R2 / R3)

The owner's framing, in their own words (`ent-aea2a9139f51`): "Use the recurring Conversation rail
failure across R1, R2, and R3 as one concrete case study: a repeated defect, a successful Python
fallback, incomplete root-cause knowledge, and insufficient earlier detection."

**R1, R2 and R3 are production release rounds**, named by the owner in their own approval words,
recorded in `C:\Work\Mentis-env\day-to-day\serving.json`:

| Round | Release | Mentis | Promoted to DAY-TO-DAY | Owner's approval words, exactly |
|---|---|---|---|---|
| R1 | `20261204-e425b03-5b79733e` | `e425b033` | 2026-12-04 20:56:34 | "I authorize promotion of R1, release 20261204-e425b03-5b79733e, Mentis e425b033 and MARS a91b487b, to DAY-TO-DAY. Execute the full existing promotion lifecycle…" |
| R2 | `20261205-45e410c-b8c77473` | `45e410c7` | 2026-12-05 08:55:37 | "Promote R2 through the full mechanical deployment lifecycle. No additional load test before promotion." |
| R3 | `20261206-8c36cae-f5b171d6` | `8c36cae2` | 2026-12-06 07:54:10 | "I approve R3 release 20261206-8c36cae for promotion to DAY-TO-DAY, including its disclosed known limitations." |
| repair | `20261206-520683e-37312990` | `520683ea` | 2026-12-06 08:55:59 | "You have my authorization to diagnose, correct and deploy this specific regression safely. (Conversation rail empty after R3; release 20261206-520683e-37312990, Mentis 520683ea.)" |

### 4a. Request → outcome → expected vs. actual, pinned

| | Request / decision | Outcome as recorded | Expected | Actual |
|---|---|---|---|---|
| **Criterion** | `fb15130d` (2026-12-04 07:19) writes `docs/rust/PY-RETIREMENT.md`: a compatibility path retires once no-Python acceptance holds, its TEST forward counter is zero and TEST exercised the native operation. "Measured" = TEST answered the route ≥100 times **in the counted span**, which runs from the first start of release `20261202-de82e03-ee9d3742` to the log's end at 2026-12-04 07:07 | the criterion as written | a route that can still decline on a real record keeps Python | a route with a zero counter in one window loses Python |
| **R1 change** | `587421df` (07:19) sets `python_handler: false` for 19 routes, including `fluid-conversations` (4,229 answers, 0 compat forwards in the span) and `needs-you-items` (4,414, 0) | the two routes answer a declined case terminally: 422 `UnsupportedShape "case"` | a declined case reaches Python | the rail receives 422 and renders empty |
| **R1 narrowing** | `ce9f6157` (09:03) makes retirement take effect only where the front answers the route natively | narrower blast radius | — | both routes are "record-only reads" needing nothing enabled, so the narrowing does not reach them |
| **R1 in production** | release of 2026-12-04 20:56:34 | first production release carrying the retirement | — | the exposure window opens here |
| **R2 correction** | `12150873`, `6e8de60c`, `6bd48e4e` (2026-12-05 00:25–00:31), on R1's **own production** `front.log`, which still forwarded `work:forward:compat:case` (19+1), `references:forward:compat:case` (4) and `api-conversations:forwarded` (2) | the rule, in the document's own words: "Zero forwards in one span did not show that a route's native handler **cannot** decline… a route stays retired only where its handler declines nothing but another path, or where Python has no handler" | the rule applies to every retired route | applied to 17 of 18 round-2 routes, and the same section states: "**The 19 first-round routes are unchanged (in production since R1).**" |
| **R3 in production** | release of 2026-12-06 07:54:10 | — | — | both routes still retired without fallback |
| **Symptom observed** | the owner, 2026-12-06, quoted above: "Conversation rail empty after R3" | the only pinned observation of the symptom in any record I can read | the rail lists Conversations | the rail is empty |
| **Repair** | `520683ea` (08:48) drops both ids from `retired_route_answered_here` and moves them to `KEPT_FOR_PYTHON`, in both route tables | its own message: on DAY-TO-DAY "the native handlers … declined a case on the owner's Brain (`OpError::NotOwned`)… the front answered 422 UnsupportedShape 'case' and the rail stayed empty" | the rail answers | the rail answers through Python, while Python is attached |

### 4b. Repeated symptom vs. proven shared root cause

**Proven, and citable.** Both routes were retired in the *same commit* under the *same criterion*
(`587421df`), and the correction rule derived at R2 was *explicitly* not applied to them, in the
correcting agent's own sentence. That is a demonstrated **common cause in the decision procedure**,
not an inference.

**Proven that the criterion was unsound, by its own evidence base.** The same TEST
`front.log` holds **4,827** `needs-you-items:forward:compat:case` forwards — every one of them filed
under a release dated 2026-11-29 or 2026-11-30, i.e. *before* the counted span begins. The evidence
that this route's native handler declines real cases was in the chosen file and excluded by the
chosen window. (Sums of `count` over `event: latency` lines, grouped by the preceding
`route table <release>` marker; method and totals in `tests/fixtures/epistemic-stage1/rail-recurrence.json`.)

**Not proven.** That the rail's own decline has the same *technical* cause as any earlier one.
`fluid-conversations` has **no** `compat:case` line anywhere in that log. The `OpError::NotOwned`
attribution for the rail rests on the repair commit's own statement about the owner's Brain; there is
no DAY-TO-DAY `front.log` in `C:\Work\Mentis-env\day-to-day` (it holds `launch.cmd` and
`serving.json` only) to corroborate it, and I did not open the live Brain to reproduce it.

**Not proven.** "Intermittently since R1", the repair commit's phrase. What is established is a
*configuration exposure window* from 2026-12-04 20:56 (route table + release dates) — not an observed
symptom at R1 or R2. The one pinned symptom observation is the owner's, after R3. So the "recurring
defect" is, on the evidence I can cite, **one repeatedly-exposed defect with one pinned observation**,
plus a documented second occurrence of the same decision error at R2 on different routes. Calling
R1/R2/R3 three observed rail failures would overstate the record.

### 4c. Successful containment vs. actual prevention

The Python fallback is **containment**, precisely bounded:

* it changes **no native handler** — the diff touches two route tables, `forwards.rs` and
  `route_table.rs` only, so the native read still declines on that record;
* it holds **only while Python is attached** — the repair commit says "The no-Python table is
  unchanged", so the same decline is still terminal on a no-Python installation;
* **17 of the 19 round-1 routes remain retired** under R1's criterion and were not re-examined
  against the R2 rule (`RETIRED` went 22 → 20 and `KEPT_FOR_PYTHON` 17 → 19 in
  `forwards.rs`'s own test, the two removed being exactly these routes);
* the document carrying the rule still says the first-round routes are unchanged (G3).

Stated as an **observation of the record**, not as a proposal: the rail root-cause repair, routing
changes and dispatch-fallback engineering are excluded from this initiative by the owner, and nothing
here investigates or recommends them.

### 4d. The four distinctions, applied to this case

* **Ineffective strategy** (R1). The deciding fact was in the same evidence file, outside the chosen
  window. A zero counter over one span was used as if it answered "can this handler decline?", which
  is the question R2 then wrote down. Not knowledge absence: the knowledge was present and excluded
  by the method.
* **Ineffective strategy again** (R2). The rule was stated correctly and applied narrowly, to the set
  being worked on, with the earlier set's production status given as the reason to leave it. "Already
  in production" is not a reason the rule itself admits. Not misunderstanding: the rule's own text is
  exact.
* **External limitation** (both rounds). TEST and DAY-TO-DAY do not share a Brain, and the document
  already carries the adjacent caveat that TEST serves a different code line, diverging at
  `964e13a8`. No counter from TEST can speak for the record shapes in the owner's Brain, and no
  DAY-TO-DAY counter exists to consult.
* **Misunderstanding the task**: no evidence. Each commit did what its stated criterion said. Not
  claimed.
* **Knowledge absence**: no evidence, and specifically contradicted for `needs-you-items` by the
  4,827 pre-span forwards.

### 4e. Why "insufficient earlier detection" is upstream of all five detectors

The owner's phrase is exact, and the reason is not that a detector was too insensitive:

1. **There was no request.** R1, R2 and R3 carry no Mentis `expectation`: no outcome claim, no
   `delivery-failed` act, nothing. No run ending ever reached `after_run` or `after_outcome`. A
   search of the Brain for this work finds nothing — `find "pyretire"` returns 0 of 12,759
   contributions, and `find "Conversation rail empty"` returns 0. The work was coordinated through
   lane and coordinator files and commit messages; the only Brain trace of the whole episode is the
   owner naming it as a case study today (`ent-aea2a9139f51`), and the repair's authorization lives
   in `serving.json`, an environment file quoting the owner from chat.
2. **Even with requests, the recurrence is out of reach.** All five questions are asked about one
   request. R1, R2 and R3 would have been three. `repeated-failure` counts failed *runs of the same
   request*; nothing correlates "the same symptom in a different piece of work".
3. **Even within one request, the symptom is not of a readable kind.** The detectors read claims,
   deliveries, challenges and failed runs. "A route answers 422 and a UI pane is empty" is none of
   those.

So for this case the honest verdict is **structural nonrecognition**, not detector insensitivity —
and the first of the three reasons is a fact about where the work was done, which no change to
`learning.rs` would fix.

---

## 5. The smallest missing recognition case

**Named, not implemented.** B1 owns any change; nothing here proposes one be made.

### The effectiveness verdict is never read back

`adoption-effectiveness` ends by requiring the evaluator to record, for each adopted item, one
`outcome` **of** that item with result `worked` / `failed` / `inconclusive` and `attempted`
(`learning.rs:88`, mirrored at `learning.py:1063`). That verdict goes into the record as an `outcome`
entry on an `outcome-of` link — and **nothing ever reads it again.** Two honest `failed` verdicts on
the same adopted item, from two different requests, each saying the guidance was applied and did not
help, raise no signal at any later ending.

**Evidence.**

* Neither implementation mentions an `outcome` entry or an `outcome-of` link anywhere outside the
  instruction text it hands the evaluator. In `learning.rs` the only hit for `outcome_of` is line 88,
  the instruction string itself; in `learning.py`, line 1063, the same string.
* `adopted()` (`learning.rs:891`) fires only from the ending's own claim: `applied` where the claim
  is met and a delivered item is named by it; `ineffective` where the claim is short of met and
  standing words overlap its summary (`recall::considered`). Neither limb consults what any verdict
  said.
* The reader already exists. `recall::ladder::outcomes_of`
  (`crates/mentis-ops/src/recall/ladder.rs:637`) collects every outcome linked to an item and tallies
  its results, and the basis trailer already prints them — *"why this holds: 1 rule, 1 outcome
  (worked)"* is exactly what this Brain shows today for `ent-8adb8a85996b` (same file, 1090-1140;
  Python: `mentis/conversation/ladder.py:323`). The feedback is computed and displayed, and the
  recognition path does not look at it.
* The one real instance of the whole loop closing is S1: `ent-d825ba882317`, result `worked`,
  `attempted` true, against `ent-8adb8a85996b`.

**Why this is the smallest.** It stays inside the existing `adopted()` question, over the same items
`adopted_before()` already keeps; it reuses an existing projection; it needs no new event path, no
polling and no cross-request correlation; and `key_name` (`learning.rs:1647`) already prevents
re-raising unchanged evidence. It also answers the owner's objective-C bullet "missing feedback from
actual outcomes" with the feedback the system already asks for.

**Honest status.** This is a **structural** gap and **no instance of it was found**. The one verdict
located has result `worked`; the Brain holds 119 `outcome` entries and 120 `outcome-of` links, which
were not enumerated, so "no `failed` verdict exists" is not claimed — only that nothing would read
one if it did. **Falsifier:** find any reader of an `outcome` entry or an `outcome-of` link inside
`crates/mentis-server/src/learning.rs` or `mentis/operational/learning.py` at `63c228d5`.

Positive case and near-miss, with synthetic ids:
`tests/fixtures/epistemic-stage1/verdict-readback-gap.json`.

### Larger cases found, in order of size (named only)

1. **A harmful outcome of adopted governing material, outside any request** (F2). A real instance
   with real evidence, and bigger: it needs an event path other than a request's end, which B1
   excludes by design.
2. **Recurrence across requests** (F3, §4e.2). The owner's case study needs it, and it is a genuine
   architectural question about what identity a recurrence has — not a bounded change.
3. **Work that leaves no request at all** (§4e.1). Not a `learning.rs` question in any form: no hook
   can read work that was never recorded.

---

## 6. Where this is in the Brain

Recorded, not adopted, not established, asking nobody anything (the plan's B0 "referenced case study
in the Brain"):

| Entry | Kind | What it holds |
|---|---|---|
| `ent-563e25c9cc61` | `finding` | the rail case study: what is proven, what is not, containment vs. prevention, and why no live detector could notice it (act `opr-456226ecf9da`) |
| `ent-1ff7f6c7d683` | `hypothesis` | that the rail route declined for the same class of reason as the Needs You route, **with its falsifier** — the one causal claim this map declines to make (act `opr-fff76028ea26`) |
| `ent-9108849c54ac` | `finding` | the smallest missing recognition case and the larger ones not selected (act `opr-c44428ffac4b`) |

Each names this part's request `opr-314b143289be` under `regards`, and its basis is the real
evidence, not this document.

## 7. Evidence limits of this map

Stated so nothing here is read as more than it is.

* **Not run.** No test was run, nothing was built, no runtime code was touched. There is no focused
  test suite for a document; the checks performed were reading the two implementations, the Brain
  through its tools, the repository at `origin/test/integration` in the main clone (read-only), and
  the TEST front log (read-only).
* **No live Brain was opened from development.** Every Brain fact came through the Mentis tools under
  this run's grant. The fixtures contain no Brain content and no Brain ids.
* **`contested-basis` has no found instance** (X3). The 7 `disputes` links were not traced to their
  targets.
* **DAY-TO-DAY has no front log** here, so the rail's own decline cannot be corroborated from a
  counter, and "intermittently since R1" remains the repair commit's statement rather than an
  observation I can cite.
* **I did not open the running UI.** The repair is recorded as deployed in `serving.json` (since
  2026-12-06 08:55:59) and the release's new route-table digest appears in the TEST front log
  (`889b145a…`, release `20261206-520683e-37312990`). That the rail now renders its Conversations is
  **not verified by me**.
* **Counts are as-read.** The Kind and link counts are from one `kinds` read at
  2026-12-06T15:21:16Z and change with the next write.
* **Nothing was adopted or established.** This document records; it asks nobody anything.
