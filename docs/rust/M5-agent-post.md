# Posts, natively

`POST /fluid/api/posts` is recorded by Rust (`crates/mentis-server/src/agent_post.rs`,
`agent_post_reply.rs`, `agent_post_intake.rs`) for `action: "record-only"`, `"ask-participant"`
(**new work** or a **reply**) and `"ask-mentis"` (a request addressed to nobody); requests are
handed to native dispatch once durable. Before this, the Python-free core could not record a new owner
request for an agent (m7offline2 finding 1).

## When Rust owns it

All of:

- for a post that asks an agent, native dispatch owns runs (`MENTIS_DISPATCH=rust`);
- the core route table (`record-only-post`), or, with Python attached
  (`record-only-post-compat`), `MENTIS_RUST_WRITES` names `posting` -- except the plain
  record-only post (`conversation`, `author`, `text`, `action`, `replies_to`, `op`), which the
  door has recorded without a flag since M2;
- no worker grant on the request (Python observes which run wrote a post);
- the body is the owned shape below.

Anything else is forwarded to Python, or answered `503 CapabilityUnavailable` in the core, with
nothing written. A core with no dispatcher (no optional agent runtime package) keeps answering 503:
a request nothing could ever start is not recorded as asked.

## Owned shape

Parts that are text or inline references by id (`topic`, `turn`, `conversation`, `acquired`),
or `text` alone; `replies_to` a Turn that stands; `addressed_to`; `topics` of this
Conversation; `because`; `op`; and one or more `dispatch` specs, each naming a current Participant
with optional `runtime`, `model`, `effort`, `persona` (an id or `none`), `new_instance`,
`coordinate`, `authority`, `follow_up`, `consent` and `governed` (the composer's permission and
Workflow selections).

Still forwarded: top-level `governed` and `requires`, a spec's `requires`,
`execution_mode`, `continues`, `repository`, `reach`, a consent Python refuses in words (unknown
mode or category, a workspace that is missing or protected), `governed` material that isn't standing directive material, the stated requirement fields (`solution`,
`reasoning`, `relation`, `difficulty`, …), artifact/reference/anchor parts, a reply to deleted
material or to something that isn't a Turn, a later version of a Conversation, an author or
addressee who is not a current Participant, a Topic of another Conversation, conflicting Magnet
claims, a reference to a deleted Turn, any post with a worker grant, and an answered question
whose held claim names a run that recorded no end.

## A post that only records

The Turn, its reply link, Topic filings, `turn-said`, the claim an answered question was holding
and the operation key: nothing is owed and nothing runs, and a `dispatch` or `governed` sent with
it is named in `refused`. This also corrects the earlier plain door, which recorded a reply
without reconciling a claim its question held, wrote it even under a worker's grant, and refused
(in its own words) a reply across Conversations that Python records.

## Answering and withdrawing (`chose`)

A post that chooses an option, answers a form's question in the author's words, or withdraws a
question (`crates/mentis-server/src/agent_post_chose.rs`): `chosen`, `withdrawal_refusal` and
`form_answer_refusal` in Python's words; `turn-said` keeps `chose`; the `decision-answered` or
`expectation-met` act; a closed form resumes the work that asked, or the work a returned child
returns to, once, through the native claim (`resume_closed_form`, with the questions the owner
could not act on as asked), dispatched natively after the commit; and the held claims are
reconciled. Needs native dispatch. An answer to a lapsed question is refused in Python's words.

**A run's permission question** is answered as any form question: `decision-answered` is written
and the waiting run (native or Python) reads it from the record; the run is live, so nothing is
resumed.

**A choice about findings** (`crates/mentis-server/src/agent_post_decided.rs`,
`reconsideration_choices`, `resolve_reconsideration_decision`, `pursue_chosen`): by the person
asked, among the options and findings offered, refused in Python's words otherwise; one
`work-pursued` / `work-dismissed` per finding so chosen and the decision's `expectation-met` with
every selection, once (the same choice again is answered with the first, another is refused, as is
a withdrawn decision or a finding another decision already settled, and then nothing of the post is
written). Each pursued finding nobody carries is assigned to the designated intake carrier, joined
to the Conversation, and dispatched; with none designated it stays chosen and unassigned. The
native hand-off reads placement from the record, so a pursued finding's first run requires
`call_mentis_tools` from its assignment (`chosen_in`), as Python's dispatch passed it.

**An empty-run question** (`retry_if_chosen`; no new ones are asked, recorded ones are still
answered): option 0 records `work-retried` and dispatches the request again in the retry's words,
any other records `work-parked`; only the person asked, once per question. Forwarded: a retry of a
managed request that may no longer be carried, or by a carrier the request no longer names.

## A request addressed to nobody

`ask-mentis` with no `dispatch` spec: `ask_mentis` (the owner's `reach`, `coordinate`, `consent`,
`follow_up`, refused in Python's words) and `governed`. As `posting.ask_mentis`: the request is
recorded first, unassigned, requiring `call_mentis_tools`; then the designated intake carrier joins
the Conversation if needed, is assigned and is granted the organising set (none where the owner
declined coordination), and the request is handed to dispatch. With no designation in force,
several, or one whose Persona doesn't stand, `assignment-unresolved` is recorded and nothing runs.

A reply the record hands straight to one piece of open work (`follow_up_target`) is attached to
it instead (`attach_at_posting`: `follow-up-attached`, the request met as carried under it) and
that work resumed through the native claim, or left to be shown to its run.

Forwarded: specs beside an unaddressed request, top-level `requires`.

## What a reply adds

All read from the record, before anything is written where Python decides it there:

- the open request it continues (`continuation_candidates`): replying on the work's post, on its
  result, or answering a question it asked; two candidates are refused in Python's words;
  `coordinate` also reaches ordinary open work;
- the authority granted: the continued work's, as it is in force now, or the author's grant;
- the requirements inherited from the work the reply continues or answers, one reply further,
  within the Conversation, with Python's warning (`requirements.derive`, `routing_inputs`);
- the Workflow and the runtime the continued request had (the runtime only, never model or
  effort), and `in_reply_to` on the request;
- the pending claim of met that a replied-to question was holding, reconciled in the same
  transaction.

## Permissions and governing material

As `posting.post` and `owe` do them, in Python's order: `governed` that names nothing held is
refused; `authority` is the author's explicit list (`delegate` and unknown names refused in
Python's words); `follow_up` is validated and recorded ("ask" only where it narrows a
continuation); `consent` is judged by `mentis_ops::consent::stated` with the protected locations,
and "ask" is recorded as said; `governed` is recorded as named, `[]` included, and only silence
carries the continued Workflow.

## Live-run recheck (`consent._after_set`)

Python rechecks the live runs of work after a continuation, or a follow-up handed to open work,
states a Permission Mode. Natively two things answer for it, and nothing widens a run beyond what
the consent says:

- A run holding compiled permission rules (`mars/stale.rs`) reads its consent after every commit,
  whoever wrote it, and is stopped and restarted fresh when what its rules allowed is no longer
  allowed.
- A question waiting for the owner (`mars/permissions.rs`, `LivePolicy::wait_deciding`) decides
  its request again when `consent_changed()` moves (called inside the writer job of a post that
  states a consent, and of a follow-up whose request carries one, so the commit wakes the wait):
  under the consent then in force, as a new request would be (`decide_under`). Allowed or refused,
  the question is closed as `consent-changed` in the same writer job that read the consent (an
  owner's answer or a further change that landed first stands), and the run is answered with that
  authority (`operation-answered`, `by: all|task|tool|deny|...`). Still to be asked, it keeps
  waiting. `tests/native_permissions.rs`: Approve all allows, Never wait refuses, a mode that
  still asks leaves the owner's own answer the one the run gets; `tests/agent_post.rs` holds the
  posts themselves against Python (`p25`, `p26`, `a26`).

Not native: the owner's own route, `POST /api/runs/<id>/consent` (Python's; it would call the
same `consent_changed()` after its `consent-set`), and a wait whose run is stopped or ended
retires only at its timeout (Python also retires on `run-stopped`/`run-ended`).

The authority a post grants is read from the record on every operation.

**Corrected on the way:** native completion read a question as open until a `decision-answered`,
`expectation-met` or withdrawal act named it. Python also counts a plain reply from whoever was
asked, and an awaited input marked ready (`response_present`). Native reconciliation now asks the
same state the reads answer, so a claim no longer stays pending after the owner has replied.

## What is recorded

In one writer job, in Python's order: the Turn and its `in-conversation` link, Topic filings,
`turn-said`, each `expectation-recorded` (Persona designation, runtime binding and constraints,
review routing), `authority-granted` where `coordinate` was said, and the operation key. Refusals
(unknown Conversation, a managed Magnet Conversation, a reused key, Trash) keep Python's status and
words.

A Participant's declared default runtime is judged before it binds, as `runtime_judge` does: the
first pass writes nothing and asks for the MARS catalogues; the second selects against them with
what the governing material delivered in full requires of a runtime. No catalogue answering is no
refusal: the default stands.

The hand-off is the one `/private/dispatch` makes. A replayed key dispatches nothing.

**Known difference, unchanged by this step:** Python's dispatcher appended "already being carried in
this Conversation" facts to the prompt (`posting.already_carried`, the `work` argument). The native
hand-off names only the expectation, so native runs have not received them since dispatch moved to
Rust, whoever recorded the post.

## Verified

- `tests/agent_post.rs`: about 200 posts (permissions, replies, unaddressed requests, choices
  about findings, empty runs and a running run's permission question among them)
  through Python's door and Rust's on two copies of one Brain: same status and answer, same
  requests dispatched, every row of every table the same (chain hashes included); the three ways
  intake finds nobody; forwarded shapes write nothing; cost of new work, an unaddressed request, a
  continuation and an answered question over 2,000 unrelated Turns.
- `tests/agent_post_front.rs`: the Python-free front records a post and its request runs to
  `result-returned` through a real MARS stand-in process; the replay starts nothing; a reply to
  that result and an unaddressed request run too.
- `tests/door_query_plans.rs`: every statement indexed.
