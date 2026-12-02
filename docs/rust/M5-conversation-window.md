# M5: the Conversation window (Quiet's first answer, in Rust)

**Why.** Measured on TEST (2026-11-28, warm, single client): Quiet opens a conversation with
`GET /api/conversations/<id>?batch=30`, forwarded to Python, 2.7-6.2 s and 1.3-2.7 MB for the three
largest. That read numbers and chains every Turn of the Conversation, rebuilds what is owed for all
of it (`read_model.owed`, `awaiting`), and -- because the batch counts only *drawn* threads
(`_unfolded_lo`) and most recent roots are folded agent work -- builds 160-287 full `_turn_view`s
(expectation states, statuses, classify per Turn) to show 30. py-spy split of the Python read:
`_turn_view` 48 %, `CurrentWork` refresh for `owed` 28 %, `_unfolded_lo` classify 15 %, the rest
numbering/chains/serialisation. Quiet draws `name`, `participants`, `topics`, `turns`,
`turns_total`, `batch.{units_total, older, first}` of it and nothing else.

**What replaces it.** One Rust read whose cost follows the window, not the history:

    GET /api/conversations/<cid>?window=<N>[&before=<number>|&around=<number>|&after=<number>][&replies=<R>]
    GET /api/conversations/<cid>?window=thread&root=<turn>&skip=<K>[&replies=<R>]
    GET /api/conversations/<cid>?window=ids&ids=<turn>,<turn>,...          (at most 64)
    GET /api/conversations/<cid>?window=<N>[&before=|&around=|&after=]&topic=<topic>

`N` is 1..64 (default 20), `R` 0..64 (default 20). Served by the `conversation-fields` route's
handler, which already owns `GET /api/conversations/{}` (the route table refuses two rules on one
path): `fields=` keeps its own form, and without it `window=` is the window. Any other parameter,
`batch=` included, is ignored, so a client can send `batch=` beside `window=` for the forwarded
answer. A `topic=` focus is the window over that Topic's Turns (below); with `thread`/`ids` it
changes nothing: those name their Turns (a thread is a reply structure, not a Topic slice, as Python's
thread read says), so a plain-id `topic=` beside them is accepted and left out of the answer. The op is `mentis_ops::conversation_window`
(`ConversationWindow`, op name `conversation-window`). `before=n` and `after=n` are roots numbered
below and above `n`, which need not be a root; `around=n` names a Turn of this Conversation. Where Rust declines (anything it can't be sure of, or a busy/expired scope) the request is
forwarded unchanged, Python ignores `window` and answers its legacy batch read (no `window` key);
the client reads that shape as before. Nothing in Python changes.

## The answer

    {
      "id", "name", "about", "participants", "topics",      -- exactly `?fields=name,about,participants,topics`
      "window": {
        "mode": "recent" | "before" | "around" | "after" | "thread" | "ids",
        "size": N, "replies": R,
        "first": <number of the oldest root shown> | null,
        "last":  <number of the newest root shown> | null,
        "older": <Turns numbered below `first`: first - 1, 0 when none>,
        "newer": <Turns numbered above the newest Turn this window reached>,
        "turns_total": <the Conversation's Turns>
      },
      "turns":   [<light view>, ...],     -- ascending number: each drawn root, then its reply page
      "folded":  [<stub>, ...],           -- folded roots inside the window's span, ascending number
      "pending": [<turn id>, ...]         -- Turns of this window Rust could not view exactly
    }

`thread` mode: `turns` is the root (when `skip` = 0) and descendants `skip .. skip+R` of the root in
thread order; `window.more` = descendants after them. `skip` counts positions in thread order, a
pending descendant included. `first` = `last` = the root's number. `ids` mode: `turns` the named
Turns of this Conversation, in the order asked (others are left out); `folded` empty, `first` and
`last` null, and no `reply_page`.

**Roots, drawn, folded.** A root is a Turn whose thread root (`_threads_of`'s climb over this
Conversation's Turns, a cycle's oldest) is itself. Recent/before/after/around count `N` *drawn*
roots: `agent_work.classify` (Rust `window::classify`) answers None. Folded roots between them are
`folded` stubs `{id, number, at, author, author_alias, agent_work, thread_replies}`, never views;
a stub's `agent_work` is the full classify object `{kind, why, to, to_name}`. The scan classifies
roots outward from where the window starts in chunks (`N + 8`, doubling), so its statements follow
the folded roots it meets, not the history, and it stops after `N` + 400 roots (`BATCH_FOLD_SCAN`),
the window then spanning every root it looked at. `around=<n>`: the window holds the thread of
Turn `n` (its root's thread when `n` is a reply, drawn whether or not it folds), with `N/2` drawn
roots before it and `N - N/2 - 1` after as far as they exist, and `n` itself and its ancestors are
always in `turns`. `first`/`last` are the oldest/newest root of the span, drawn or folded; `newer`
counts from the highest-numbered Turn shown (roots, replies and stubs).

**Light view.** These keys of Python's `_turn_view` + `_placed` for that Turn in this Conversation,
each Python's exact value: `id number parts author author_alias written_by at topics answering
replies agent_work revision deleted root answering_number parent_in_scope thread_replies
thread_repliers`. A root also carries `reply_page: {"shown": k, "more": m}` (its descendants in
`turns` and after them; `k + m == thread_replies`, exact). A root's reply page is its first `R`
descendants in thread order (ascending number); `shown` counts the page, pending Turns included.
In `around`, the page also holds `n` and its ancestors when they fall after the first `R`. A Turn
Rust can't view exactly (for instance a part
Python reads in a way not ported) is listed in `pending` and left out of `turns`; the client
reads it through `/api/turns?ids=`. `parts` are annotated as `_turn_view` annotates them: an
anchor part's `anchor_view` (or `anchor_error`, `_one`'s refusal) is read with the window; an
artifact part's `artifact` (`describe(verify="cached")`, held / held-but-missing /
held-but-corrupt / purged / not-held) is read ahead in the scope and finished after it, the held
file hashed once per file version with no scope held (the op answers `Prepared<Unfinished>`; the
handler calls `finish(&window)`). `agent_work` is each Turn's `classify([turn])` alone: where the
window's shared walk could differ, that Turn's own walk is walked again in memory. Pending today
(none on TEST's five largest, 2026-11-29): a line `presented` can't read (Python raises or reads
a shape not ported), a body without a list of parts or a part that isn't an object, an anchor
whose `view` reads a shape not ported, and an artifact whose Admission isn't readable.

**Topic focus.** `topic=<id>`: Python's focused read (`_scope_units` with `wanted` =
`cv.topic_contributions(topic)`, its filings in force). The unit is the Turn: the window pages the
Topic's Turns of this Conversation flat, in number order (a filed reply stands on its own; nothing
under a unit is paged with it, so no `reply_page`), folded units are stubs, and `parent_in_scope`
says whether the parent is filed under the Topic. `recent`/`before`/`after`/`around` as above;
`around=n` names a Turn of the Topic (any other is forwarded, for Python's refusal by name).
`window` adds `topic`, `unit: "turn"` and `units_total`, and `older`/`newer` count the Topic's
Turns before `first` and after `last`, as Python's `batch.older`/`newer` do. A Topic of another
Conversation is answered as Python answers it: this Conversation's Turns filed there.

Everything else of `_turn_view` is left out of the window. Of it a post draws only `addressees`
and `expectations` (its status) and `returned_with` (what its run returned): the **secondary** read,
after the window is drawn. Conversation-level `owed`, `awaiting`, `failures`, `instructions`,
`origin`, `linked` are not part of the window.

`origin` has its own Rust-owned lineage read:
`GET /api/conversations/<cid>/origin`. It resolves only the child's first `opened-from` link, its
anchor and immutable selector/version, the anchored Turn and its home Conversation's current name.
It shares the anchor-part source/deletion resolver, including excerpt withholding after deletion,
and uses the child Conversation's recorded opening reason when erasure blanked the link. A
Conversation opened from nothing answers `origin: null`. Its cost follows that one lineage and is
independent of either Conversation's unrelated history.

`instructions` likewise has its own Rust-owned record read:
`GET /api/conversations/<cid>/instructions`. It reads only active `scoped-to` placements at that
Conversation, then asks each placed material's current Kind declaration whether it directs work.
Its `text` is rendered through the same `text`/`behaviour`, declared-field and form-label rules as
Python's full Conversation form. A body shape Rust cannot render exactly forwards whole. The read
does not inspect the Conversation's Turns, and its statement cost is unchanged by unrelated or
older Conversation history.

`linked` is the third independent piece:
`GET /api/conversations/<cid>/linked`, Python's full-form `linked` and `linked_total`. At most 64
plain linked Turns (current text, nothing filed, replied, anchored or asked) are read in sets, with
a statement cost unchanged when the target Conversation grows from 300 to 3,000 unrelated Turns.
Any richer shape, or more links, is read one Turn view per link (`M5-turn-views.md`), to 512.

`GET /api/conversations/<cid>/awaiting` and `/failures` are set-based views of original
addressees' recorded delivery/reply status. They preserve Python's distinction between descriptive
"awaiting response" and an obligation, and its exact detail words. A deleted Turn addresses nobody
and an edited one whoever its current version says, as Python walks them. Ambiguous or unreadable
failure evidence forwards whole. Each uses about 14 indexed statements on the plan Brain; target
history growth from 300 to 3,000 Turns leaves statement cost unchanged.

`GET /api/conversations/<cid>/owed` is the full form's outstanding-obligation piece. It selects
`expectation-recorded` acts by the Conversation index, builds every state through the shared
eight-statement batch, drops answered states, joins the front's live-execution overlay, and adds
requester/carrier aliases plus the exact thread root and ancestry. The output retains every raw
Python state field except the intentionally unsurfaced `latest_activity`, in Python's insertion
order. All obligation, reply and alias reads are set-based; no statement is issued per obligation.
The parity fixture's otherwise identical Conversations with 300 and 3,000 older Turns have equal
answers after id normalisation and equal statement cost. A state shape the shared projection cannot
read still forwards the whole field rather than omitting an obligation.

The pieces are also served together, as Python's whole read (`GET /api/conversations/<cid>` without
`window=`; `M5-turn-views.md`, "The whole read").

## Secondary

    GET /api/conversations/<cid>?window=secondary&ids=<turn>,<turn>,...&fields=name   (at most 64)

    { "id": <cid>,
      "secondary": [{"id", "addressees", "expectations", "returned_with"}, ...],   -- order asked
      "pending":   [<turn id>, ...],
      "live": {...} }                     -- the overlay's state and age, as every live Rust read

Each value is Python's `_turn_view` value for that Turn, key by key; `live_execution` is the
overlay's, as on every Rust Turn read. The op is `mentis_ops::conversation_secondary`
(`ConversationSecondary`, op name `conversation-secondary`), served by the `conversation-fields`
handler, which reads `window=secondary` **before** `fields=`: the client sends `fields=name` beside
it, so a read the front forwards is answered by Python's cheapest form, which has no `secondary`.
Ids not filed in this Conversation (home or linked into it) are left out. Statements are constant in
the number of ids (35 for 2..64 posts with every feature, `tests/conversation_secondary.rs`). Pending
today: a later version asked by its own id (an edited or deleted Turn asked by its own id is
answered; a deleted one returned nothing), an id that is no Turn or a body without lists of parts and
addressees, an ask whose continuation (`continues_work`) can't be read, an answering reply
`presented` can't
read, a later addressing or failure observation this can't read or that two observations could
answer, and anything a batch can't read (an ask's state, a decision form, a returned artifact).

The direct form for the rest is also Rust-owned when every named Turn is exact:
`GET /api/turns?ids=...&fields=addressees,expectations,returned_with`
answers `{"turns": [{"id", "turn": {"id", <fields>}}], "limit", "fields"}`: `_turn_view` only, no
versions, filings, inspector or delivery log. It uses the same batched secondary read without the
Conversation filing filter, preserves requested field order, and forwards whole when any Turn is
pending so Python retains its per-Turn exception rows. Quiet reads the conversation's form first
and this one for whatever it doesn't answer (pending, left out, or all of it when forwarded); a
server without `fields=` answers whole views, from which the same keys are taken. No field needs
Python's live state that the overlay doesn't carry.

## Thread

`GET /api/conversations/<cid>/thread/<root>` owns a thread of at most 512 Turns (each
Turn costs about 1.5 ms in a release build: 181 Turns in 0.28 s).
It reads the Conversation's indexed Turn ordering and reply links, assigns cycles the same stable
oldest root as Python, and projects each Turn with its answering coordinate, parent-in-scope flag,
whole descendant count and newest three distinct repliers. The root and replies retain Python's
Conversation order. Each member is the whole Turn view (`M5-turn-views.md`), so edits, deletions, run answers,
filings, anchors and attachments are shown here; what that view forwards, or a larger thread,
forwards the whole response; no partial thread is returned.

The work follows only the requested Conversation and at most 512 members; each member walks up the
reply chain once. The Python/Rust fixture
includes a nested four-Turn thread and a 181-Turn one and compares each entire response. Its tenfold guard adds 2,000
unrelated Conversations and Turns, requires byte-identical output, and measured 10.66 ms before
versus 10.87 ms after on Linux/devbox.

## Cost contract

Statements per answer are a constant (`Budget`), independent of the Conversation's size: every
per-Turn read is one statement over a `json_each` id list. A Topic adds its filings (one
statement, and two for whether each is in force): they follow the Topic, not the history. Bytes follow what is shown. The one read
that touches every Turn of the Conversation is the ordering spine (ids, `recorded_at`, `seq`,
author and first `replies-to` target of its contributions, off `idx_entry_link_to` and
`idx_entry_link_from`) that numbers the window and finds its roots, counts and repliers; no body, link chain or act outside
the window is read. Proven by `crates/mentis-ops/tests/conversation_window.rs` (tenfold history,
same visible content: equal statements, equal bytes) and `door_query_plans.rs` (every statement
searches an index); the focused window the same way (tenfold history, same Topic content: equal
statements, the same answer). The direct Turn-fields guard adds 2,000 unrelated Turns, requires a
byte-identical answer and measured 0.590 ms before versus 0.684 ms after on the permitted Windows
check.
