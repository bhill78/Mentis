# M5 §1.4: Fluid's post commands

`mentis/fluid/commands.py`'s acts on one post, native on the M2 writer:

| Route (`POST`) | Python | Rust |
|---|---|---|
| `/fluid/api/posts/<id>/edit` | `edit_post` -> `versions.edit` | `versions::edit` |
| `/fluid/api/posts/<id>/delete` | `delete_post` -> `versions.delete` | `versions::delete` |
| `/fluid/api/reactions/<id>/withdraw` | `withdraw_reaction` | `versions::delete` |
| `/fluid/api/posts/<id>/topics`, `/unfile`, `/move` | `filing` -> `/api/turns/<id>/...` | `fluid_commands` |
| `/fluid/api/posts/<id>/reactions` | `_anchored` + `anchors.react` | `anchors::react` |
| `/fluid/api/posts/<id>/deep-dives` | `_anchored` + `anchors.deep_dive` | `anchors::deep_dive` |
| `/fluid/api/posts/<id>/comments` | `_anchored` + `posting.post` | `anchors` + `agent_post::decide` (a plain anchored post) |
| `/fluid/api/posts/<id>/address` | `address_post` -> `posting.address` | `fluid_commands` + `agent_post::owe_addressed` |

## One implementation, two doors

`anchors.rs` is `mentis.conversation.anchors` (find or create an anchor, react, deep dive, a reactor's
own line) and `versions.rs` is the part of `mentis.conversation.versions` these need (lineage and
deletion, the inert-material refusal, a Turn's edit, Delete). The agent ops `anchor`, `react` and
`deep_dive` (`conversation_interactions`) call the same functions; they keep only what is the agent
door's: the grant, `_where`, the refusal's words, `note` and `rendering`.

Moving the agent ops onto them closed differences from Python that the earlier copy had:

- a text range that says no `expected_excerpt` is refused;
- deleted material is refused by the whole `inert_refusal`, in its words;
- range edges are UAX #29 extended grapheme boundaries (`unicode-segmentation` 17.0.0, the Unicode
  version Python's `regex` implements), not a hand-written subset;
- a reaction change reads only the changes recorded on its Turn (Python reads the reactor's changes
  across the Brain; a change names a reaction on the same anchor, so it is on that anchor's Turn).

## Writes

Each command is one writer transaction: anything but a done answer rolls back, so a refused
reaction, comment or dive leaves no anchor. A recorded request (`address` with `ask-participant`)
is handed to native dispatch only after the commit. Owner door, write family `posting` while Python
is attached; the no-Python table owns the routes outright.

## Forwards (503 in the Python-free core)

- a body that isn't a JSON object sent as JSON, a worker grant, an `Expect` header;
- a comment on, or into, a Magnet's Conversation, and addressing a managed Turn or Conversation (the
  managed message context is M4/M6's door);
- a continuation refusal on `address`, and anything the native request path itself forwards;
- values Python raises on or spells its own way (a non-text `because`, a
  stored body this can't read).

## Verified

`tests/fluid_commands.rs`: one script of commands (refusals, replays, Trash, passages) on two copies
of a seeded Brain, the same answers, dispatches and every row of every table; the Python-free front
over HTTP; tenfold unrelated history. `tests/turns.rs` holds the agent ops' oracle script.
Statements are in `door_query_plans`.

## Conversation commands (lane npconv)

`conversation_commands.rs`, through the same door and writer transaction as the post commands, native in
both route tables (`-compat` ids in the default table, `python_handler: false` in the no-Python one):

- `POST /fluid/api/conversations` (open, provisional name when unnamed), `/<id>/name`,
  `/<id>/{archive,unarchive,trash,restore}`; production's `POST /api/conversations` and
  `/api/conversations/<id>/topics`.
- Trash is refused while work is in flight (`Conversations._flight`, `work_in_flight`), read inside the
  write; what only the door sees (MARS runs in the Conversation, requests being handed to dispatch) is
  passed in as `Here`.
- `POST /fluid/api/conversations/<id>/members` (`cv.include`) and `/fluid/api/conversations/group`
  (`cv.group`): `link_into`/`unlink` in `fluid_commands.rs`, sharing `end_link` with un-filing; the front
  adds the projection and, for members, the changed posts as `GET /fluid/api/posts?ids=` reads them.
- A Conversation in Trash or deleted answers Fluid's 409 (`not_writable`, no `kind`).

Verified by `tests/conversation_commands.rs` (Python's doors vs native on copies of one seeded Brain:
every answer and every row; Trash's walk over tenfold unrelated history) and `tests/conversation_front.rs`
(fresh `Brain::create`, no-Python table, over HTTP).
