# M5: Turn and thread views of every ordinary shape

`GET /api/turns/<id>`, `GET /api/turns?ids=`, `GET /api/conversations/<id>/thread/<root>`,
`/fluid/api/decisions?post=` and the legacy form's `linked`, `awaiting` and `failures` pieces
answer a Turn **as it now reads**, whatever has happened to it. Until 2026-11-30 the Rust Turn view
answered only an unedited, unfiled, plain-text Turn with no run output, and forwarded the rest, so
the Python-free core could not show most real threads.

## What the view holds (`mentis-ops`: `views::turn_view`, `turn_parts`, `continuation`)

| Piece | Rule, as Python's |
|---|---|
| edited and deleted Turns | `presented`: the current version's parts, or none; `revision`, `deleted`; a deleted Turn lists nothing returned |
| `versions` | `history_view`: every version with who, when, why and its parts annotated; the deletion ending the line, on any branch (`line_deletion`) |
| `addressees`, `expectations` | the secondary read's, so one implementation answers both |
| `continues_work` | `continuation_candidates`: an open request the asker made that the author carries, with organising authority or reached by stepping up from an ask raised under it. Now answered by the secondary read too |
| `returned_with`, `recovered`, `discovered_under` | from the Turn's own acts |
| `topics`, `linked_into`, `filings` | filings and links in force, and every one it ever had with how it ended |
| `anchors` | the anchors read's rows (`annotations::anchor_rows`) without reaction history |
| `parts` | anchor parts resolved now; artifact parts described (`verify="cached"`) |
| `inspector.root` | the reply chain climbed within the home Conversation; of a cycle, the oldest |

`linked` keeps its set-read path for plain linked Turns and reads one Turn view per link when any is
richer (at most 512 links; Python does the same work per link). `awaiting` and `failures` walk each
Turn as it now reads: a deleted one addresses nobody.

## The whole read

`GET /api/conversations/<id>` with no `window=` and no `fields=` is Fluid's facts (`batch=0`) and
its flows (`batch=N`, `before`, `after`, `around`, `topic`). `conversation_whole` composes it from
the ops that serve each piece alone (fields, origin, instructions, linked, awaiting, failures,
owed) and the flow: `_scope_units` (threads, or a Topic's Turns), `_batch_asked` with its refusals,
`_unfolded_lo` (a page counted in Turns the fold leaves in, 400 back at most), each Turn's view
placed as `_placed` does. It reads the Conversation's Turn order and reply links, as Python does,
and nothing outside it; a batch holds at most 512 Turns. `tests/views.rs` compares every
Conversation by every form byte for byte, and holds three forms unchanged under tenfold unrelated
history.

This found a defect in the already native `fields=topics` form: a Topic's `turns` counted filings
that had been ended (its supersession subquery never matched). It now counts the filings in force.
Participants are now every `participates-in` link, as `cv.participants` reads them.

## Still forwarded (whole read)

- A later version asked by its own id.
- A body without a list of parts or addressees, a part that is not an object, an anchor part naming
  nothing, and any value Python would raise on while rendering.
- An anchor whose reaction another act superseded (the anchors read's own seam).
- A line of more than 512 versions, a reply chain deeper than 512 Turns, a thread of more than 512
  Turns, more than 512 linked Turns.
- Whatever the secondary read leaves pending: an unreadable decision form or ask, an unreadable or
  ambiguous failure observation, a later addressing with no actor.

## Cost

Every statement is keyed by the Turn, an entry its record names, or its reply chain, and is in the
door-wide plan guard (`door_query_plans`, which drives the Turn view over one Turn of each shape and
the whole read on the plan Brain). `tests/views.rs` holds each shape's view byte for byte against
Python, and the same bytes and about the same time (1.3-2.7 ms in release) after 2,000 unrelated
Turns.

A flow (thread or batch) reads once for all its Turns what would otherwise be asked per Turn: their
numbers (a number ranks the whole Conversation), addressees, expectations and agent-work
classification (`views::Flowing`). On the plan Brain's four largest Conversations in release
(2026-11-30): `batch=0` 0.15-0.56 s; a `batch=30` page (up to about 200 Turns once folded
bookkeeping is counted back in, 0.6-2 MB) 0.6-1.6 s. The 2 s read limit still applies; a bigger page
forwards. `tests/views.rs::on_a_brain_copy_what_the_whole_read_costs` (ignored) measures it.

## History-walking reads found and fixed

Statements that name their rows by `turn`, `caused_by`, `execution` or `conversation` and also test
`act` could be planned through `idx_operational_act`, reading every act of that kind in the Brain.
Thirteen shipped statements were (among them every run result for `returned_with`, every
expectation for `owed` and decision forms, every run start for `brief`'s participants). Each now
writes `+act`, and `door_query_plans` refuses the shape.

## The whole read inside its scope on a large Conversation

On TEST's data (`MENTIS_PLAN_BRAIN`, largest Conversation: 1721 Turns, about 10,000 acts on them and
25 MB of act `detail`) the whole read ran out of its 2 s scope at `batch=30` and forwarded. Its
statements were already scoped to the Conversation; the cost was volume: every act of every Turn read
with its `detail` several times over, the same expectation states walked twice, and per-Turn reads
that re-ranked the whole Conversation. What changed, none of it changing an answer:

- **Each reader reads the acts it looks at.** `classify` reads its nine acts (and any act whose
  `about`/`detail` SQLite finds not to be JSON, so it still forwards where Python raises); the
  addressees' status reads `turn-addressed`; `continues_many` reads `expectation-recorded`.
- **Heavy `detail`s held back where nobody reads them.** The expectation-state walk and the flow's
  Turn acts read run starts, operations, results, resumptions and made-available acts without their
  `detail` when SQLite's `json_valid` accepts it (`Act::read_held`). The one such act a state shows
  whole (`latest_activity`) is read back by id. Any other reader of a held-back `detail` is refused
  and the read forwards: a held-back value can make a read forward, never answer differently.
  Deliberate difference: such a `detail` is judged JSON by SQLite rather than by `serde_json`; on
  text the two disagree about (none is written by Mentis), Rust now answers as Python does instead of
  forwarding.
- **Read once per whole read.** Expectation states are shared between the flow and `owed`
  (`expectation_states::Shared`, held for the one scope, so one snapshot); `awaiting` and `failures`
  come from one status read.
- **The flow serves its Turn views.** Their acts, version lines and author aliases are read once
  for all shown Turns; `discovered_under` takes a number the flow already ranked instead of ranking
  the home Conversation again.

Plan Brain, devbox, quiet: `batch=0` 1.66 s -> 0.85 s; `batch=30` forwarded at 2 s (3,100+
statements) -> answered in 1.45 s (1,926 statements, 190 Turns, 2 MB); the Recent window
842 ms -> 217 ms. `door_query_plans` now asserts the whole read never runs out of its scope.
