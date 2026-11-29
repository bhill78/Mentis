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

`N` is 1..64 (default 20), `R` 0..64 (default 20). Served by the front's `conversation-window`
handler. Where Rust declines (anything it can't be sure of, or a busy/expired scope) the request is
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
thread order; `window.more` = descendants after them. `ids` mode: `turns` the named Turns of this
Conversation, in the order asked; `folded` empty.

**Roots, drawn, folded.** A root is a Turn whose thread root (`_threads_of`'s climb over this
Conversation's Turns, a cycle's oldest) is itself. Recent/before/after/around count `N` *drawn*
roots: `agent_work.classify` (Rust `window::classify`) answers None. Folded roots between them are
`folded` stubs `{id, number, at, author, author_alias, agent_work, thread_replies}`, never views;
the scan stops after 400 roots (`BATCH_FOLD_SCAN`). `around=<n>`: the window holds the thread of
Turn `n` (its root's thread when `n` is a reply), with `N/2` drawn roots each side as far as they
exist, and `n` itself and its ancestors are always in `turns`.

**Light view.** These keys of Python's `_turn_view` + `_placed` for that Turn in this Conversation,
each Python's exact value: `id number parts author author_alias written_by at topics answering
replies agent_work revision deleted root answering_number parent_in_scope thread_replies
thread_repliers`. A root also carries `reply_page: {"shown": k, "more": m}` (its descendants in
`turns` and after them; `k + m == thread_replies`, exact). A root's reply page is its first `R`
descendants in thread order (ascending number). A Turn Rust can't view exactly (for instance a part
Python annotates in a way not ported) is listed in `pending` and left out of `turns`; the client
reads it through `/api/turns?ids=`.

Everything else a post shows -- `addressees`, `expectations`, `decision_forms`, `anchors`,
`returned_with`, `recovered`, `execution`, `runtime`, `linked_into`, `chose`, `discovered_under`,
`operational_acts` -- is secondary: the client reads it for the drawn posts with the existing
`/api/turns?ids=` (64 per read) after the window is drawn. Conversation-level `owed`, `awaiting`,
`failures`, `instructions`, `origin`, `linked` are not part of the window.

## Cost contract

Statements per answer are a constant (`Budget`), independent of the Conversation's size: every
per-Turn read is one statement over a `json_each` id list. Bytes follow what is shown. The one read
that touches every Turn of the Conversation is the ordering spine (ids, `recorded_at`, `seq` of its
contributions, off `idx_entry_link_to`) that numbers the window; no body, link chain or act outside
the window is read. Proven by `crates/mentis-ops/tests/conversation_window.rs` (tenfold history,
same visible content: equal statements, equal bytes) and `door_query_plans.rs` (every statement
searches an index).
