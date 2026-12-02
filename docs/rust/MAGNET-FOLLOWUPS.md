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
- **F4 Activation's native preflight covers 2 of TEST's 12 Magnets** (`mag-3475bee0bb0c8b99`,
  `mag-a1daf3eb51eb8a64`); the other ten forward to Python's preflight unchanged (no regression
  while Python runs). What keeps them out: an `identity` facet, file-collection sources, no
  sources, no `activation` facet (older definitions), a scheduled activation. Before Python's
  activation path is retired the slice must take these (file collections may belong to the
  Sources capability under the Python boundary), or activation of most real Magnets will be
  unavailable. Pinned by `front::activate` test
  `test_s_real_definitions_activate_natively_only_inside_the_slice`.
- **F5 Other Rust definition readers keep looser checks** (handlers/magnet.rs GET,
  handlers/magnet_collection.rs, handlers/magnet_perspective.rs, front/perspective.rs,
  magnet_due.rs, mars/managed.rs): they can read a definition Python calls Unreadable. They should
  read through `magnet_scope::read_definition` / `schema::definition`. (Reported earlier to the
  coordinator; not m3rest's files.)
- **F6 Windows line endings**: Python's writer writes definitions in text mode, so on Windows they
  carry CRLF. Harmless (both readers accept it); noted because a byte comparison of files across
  machines will differ.
