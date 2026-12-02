# Magnet follow-ups found during the Rust migration parity check

Bounded migration-parity pass (owner direction 2026-12-02 07:35; lane m3rest). This is **not**
Magnet feature acceptance: the owner resumes hands-on Magnet testing after the migration. Recorded
here for later development; nothing below compromises core integrity or safe operation unless it
says so.

## What was checked

- `mentis_ops::magnet::schema` (the one native definition check, used by activation, the Magnet
  scope and the managed-request check) against Python's `mentis.magnet.read` / `checked` /
  `definitions`, in `crates/mentis-ops/tests/magnet_schema.rs`:
  - TEST's Brain's own twelve definitions (`presentation/magnets`, copied read-only, byte for byte
    with their CRLF, into `crates/mentis-ops/tests/fixtures/test-brain-magnets`): the catalogue
    found and read as Python finds and reads it, every config byte-equal, all twelve native.
  - Each of the twelve edited the ways an owner edits one (36 edits: every facet changed, broken
    or left out; accented names; compact/week/impossible dates; cron/duration/nonsense schedules;
    unknown modes, renderers, operations; other/web sources; duplicates): 414 cases, 212 configs
    and 202 refusals, every one native and Python's.
  - 242 synthetic/raw/conformance cases (236 native), and 14,462 generated date strings
    (`datetime.fromisoformat`, all native and equal).
- Authority: `crates/mentis-server/tests/magnet_scope.rs` (`magnet::scope::why_not`, case for
  case) now also runs its whole call matrix under each of the twelve real definitions as it is
  and moved into the test world (its own Conversation and the configured collection).
- Activation: `front::activate` unit test lists which real definitions the native preflight takes
  (see below); saved question / collected record: the managed-request oracle in
  `crates/mentis-server/tests/turns.rs` (seed_managed), which reads definitions through the same
  check.

## The six cases the schema check used to leave to Python

| Case | Classification | Now |
|---|---|---|
| `other neither` (an `other` source missing both `type` and `ref`) | Pre-existing Python behaviour: `exactly()` iterates a `set`, so which name Python reports depends on `PYTHONHASHSEED` and changes per process. Semantically equivalent. | Native: refused naming `type` (one of Python's two answers). |
| `date compact` (`20260101`) | Migration-induced: Rust only knew `YYYY-MM-DD[...]`, so a valid date forwarded (and would fail with no Python). | Fixed: CPython 3.12's C `fromisoformat` ported step for step (compact and week dates, any separator, fractions, offsets); only non-ASCII dates still forward. |
| `kind accented` (repr of `'café'`) | Migration-induced, words only (Rust's `repr` was ASCII-only). | Fixed for letters/digits in long-settled blocks and for controls/separators; a symbol or emoji in a refused value still forwards (Python's Unicode tables decide `isprintable`). Semantically equivalent either way: refused. |
| `raw not json` | Migration-induced (the reader didn't say which error). | Fixed: a scan finds what `json.loads` meets first: `JSONDecodeError` / `ValueError` in Python's words. |
| `raw huge int` (> 4300 digits) | Migration-induced, as above. | Fixed: `ValueError`, ordering against syntax errors tested both ways. |
| `raw deep` (nesting past `pyjson`'s 200) | Pre-existing limit of the shared reader; semantically equivalent (Python refuses this file too). | Still forwards; see F3. |

## Follow-ups (pre-existing, not changed)

- **F1 Python raises on an over-large number.** A definition with an integer past a float's range
  in a number field (e.g. `selection.filters`) makes `magnet.read` raise `OverflowError`
  (`_checks._num` takes `float(v)`) instead of `Unreadable`; every Python caller then fails with an
  unhandled exception. Rust refuses it as Unreadable (the clean answer). Fix in Python if Python
  keeps reading definitions; recorded as a known difference in `magnet_schema.rs`
  (`PYTHON_OVERFLOWS`).
- **F2 Nondeterministic refusal words** (`other` source missing both names, above): make Python's
  `exactly()` report missing names in a fixed order.
- **F3 Files Rust still forwards**: a lone `\uD800`-style surrogate in a string (Python reads and
  may accept it; Rust strings can't hold it), nesting deeper than 200, a symbol/emoji in a
  refused value, a non-ASCII date or schedule. None is something Python's writer produces from the
  UI except perhaps an emoji in a refused field. With Python retired these become "unavailable"
  rather than a wrong answer.
- **F4 RESOLVED (2026-12-02): activation's native preflight answers all 12 of TEST's Magnets.**
  It covered 2 (`mag-3475bee0bb0c8b99`, `mag-a1daf3eb51eb8a64`); an `identity` facet,
  file-collection sources, no sources, no `activation` facet and a scheduled collection kept the
  rest on Python's preflight. `front::activate::prepared` now ports `activation._snapshot` past its
  read line for line (too large, unreadable, later schema, `_cannot_run_code`,
  `file-choice-required`), so 6 are prepared natively and 6 refused natively in Python's status
  and bytes (4 have no `activation` facet, 2 no sources). File collections needed no capability
  boundary here: the page read (`activation_page`, held files through the declared connector) was
  already Rust for every definition, Python-prepared or not; a collection with no connector reads
  `unavailable`, as before. Tests: `front::activate`
  `test_s_real_definitions_activate_natively_only_inside_the_slice` (12 of 12),
  `native_definition_accepts_only_the_fully_checked_first_slice` (conformance definitions against
  `refusals.json` bytes), `tests/magnet_activation_preflight.rs` (Python `_snapshot` oracle over
  the 12, 41 edits of each and the conformance set), `magnet_activation_front`
  `test_s_real_definition_shapes_are_prepared_and_refused_in_rust` (end to end, Python never
  asked). Left to Python's preflight: only a lone surrogate (F3). (An empty or absent file and
  a Magnet an arrangement holds were Python's too until the 12-02 09:30 decision: F7, F8.)
  Also fixed on the way, all in the native commit: Conversation order is now `_own_from`'s
  (claim, named, stable key, new; it took the stable key before the named one); a new
  Conversation's name is the source Conversation's CURRENT name (it read the first version's) and
  a blank one falls through to the operation's name (it gave `" (Magnet)"`); `native_ready`
  checks the segment is a Magnet id before building a path from it.
- **F5 Other Rust definition readers keep looser checks** (handlers/magnet.rs GET,
  handlers/magnet_collection.rs, handlers/magnet_perspective.rs, front/perspective.rs,
  magnet_due.rs, mars/managed.rs): they can read a definition Python calls Unreadable. They should
  read through `magnet_scope::read_definition` / `schema::definition`. (Reported earlier to the
  coordinator; not m3rest's files.)
- **F6 Windows line endings**: Python's writer writes definitions in text mode, so on Windows they
  carry CRLF. Harmless (both readers accept it); noted because a byte comparison of files across
  machines will differ.
- **F7 A Fluid zone's name for a new Magnet Conversation: DEFERRED with Fluid** (owner 12-02
  09:30: Quiet is the only UI going forward; Fluid presentation behaviour is not ported).
  Python names a Magnet's first Conversation, when it has no lone source Conversation with a
  name, after the Fluid arrangement zone that shows it (`commands._magnet_conversation_name` ->
  `arrangements.zone_name`), before the lone operation's name and `Magnet <id>`. Rust doesn't
  read arrangements: native activation takes every Magnet, held in an arrangement or not, and
  names a new Conversation by Python's rule for a Magnet no zone shows (lone source
  Conversation's current name, else the lone operation's, `" (Magnet)"` added; else `Magnet <id>`). `zone_may_name`
  and its Python fallback are removed. **Recorded naming difference:** a Magnet a Fluid zone
  shows, activated for the first time with no lone named source Conversation, gets the
  operation's name instead of the zone's (only the Conversation's name; nothing else differs; a
  later rename is the owner's as ever). On TEST all 12 Magnets are held in arrangements and all
  already have their Conversations, so none would be named now. Test:
  `magnet_activation_front::an_arrangement_held_magnet_activates_natively_and_its_zone_does_not_name_it`
  (Python never asked; the zone's name is not used).
- **F8 Definitions embedded in an arrangement file: none exist; lift DEFERRED with that evidence**
  (owner 12-02 09:30). Python's preflight read (`snapshot.raw_bytes`) runs
  `arrangements.lift_all` first, which writes into `presentation/magnets/` any definition an
  older arrangement file still embeds (`layout.magnets`). Checked read-only on 12-02: TEST's
  Brain has 6 arrangement files (all version 3, keys `key/layout/ops/saved`, none with
  `layout.magnets`) naming 12 Magnet ids, every one with its definition file; DAY-TO-DAY's has 4
  arrangement files (same shape, none embedding) naming 3 ids, each with its file. Today's writer
  never embeds (`_for_disk` drops `magnets`; `_write` lifts before every save). So nothing is
  lost: native activation now answers an absent or empty definition itself, `no_definition`'s
  404 in Python's bytes (conformance row `absent`; `magnet_activation_preflight` 557 cases,
  Python's `_snapshot` as oracle). Should an older arrangement embedding a definition ever turn
  up, Fluid's own arrangement read/save still lifts it (Python, legacy UI); activation before
  that says "missing; use recovery".
