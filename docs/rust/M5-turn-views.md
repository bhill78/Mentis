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
door-wide plan guard (`door_query_plans`, which drives the view over one Turn of each shape on the
plan Brain). `tests/views.rs` holds each shape's view byte for byte against Python, and the same
bytes and about the same time (1.3-2.7 ms in release) after 2,000 unrelated Turns.
