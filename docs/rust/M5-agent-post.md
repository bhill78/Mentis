# The post that asks an agent, natively

`POST /fluid/api/posts` with `action: "ask-participant"` for **new work** is recorded by Rust
(`crates/mentis-server/src/agent_post.rs`) and handed to native dispatch once it is durable. Before
this, the Python-free core could not record a new owner request for an agent (m7offline2 finding 1).

## When Rust owns it

All of:

- native dispatch owns runs (`MENTIS_DISPATCH=rust`);
- the core route table (`record-only-post`), or, with Python attached
  (`record-only-post-compat`), `MENTIS_RUST_WRITES` names `posting`;
- no worker grant on the request (Python observes which run wrote a post);
- the body is the owned shape below.

Anything else is forwarded to Python, or answered `503 CapabilityUnavailable` in the core, with
nothing written. A core with no dispatcher (no optional agent runtime package) keeps answering 503:
a request nothing could ever start is not recorded as asked.

## Owned shape

Plain text parts (or `text`); `addressed_to`; `topics` of this Conversation; `because`; `op`; and
one or more `dispatch` specs, each naming a current Participant with optional `runtime`, `model`,
`effort`, `persona` (an id or `none`), `new_instance` and `coordinate`.

Still forwarded: `replies_to` (a reply may continue work), `chose`, `requires`, `governed`,
`follow_up`, `consent`, `execution_mode`, `authority`, `continues`, `repository`, `reach`,
artifact/reference/anchor parts, a later version of a Conversation, an author or addressee who is
not a current Participant, a Topic of another Conversation, conflicting Magnet claims.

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

- `tests/agent_post.rs`: 27 posts through Python's door and Rust's on two copies of one Brain: same
  status and answer, same requests dispatched, every row of every table the same (chain hashes
  included); forwarded shapes write nothing; cost over 2,000 unrelated Turns.
- `tests/agent_post_front.rs`: the Python-free front records a post and its request runs to
  `result-returned` through a real MARS stand-in process; the replay starts nothing.
- `tests/door_query_plans.rs`: every statement indexed.
