# Epistemic recognition fixtures — stage 1 (B0 evidence)

Written for part **B0** of `abc-first-stage-plan.md` (artifact `adm-b9e7e83903c4`), on branch
`work/abc-stage1`. **Evidence only.** Nothing here is wired into a test, no runtime code was
changed, and nothing here was adopted or established.

## What these files are

| File | What it holds |
|---|---|
| `detector-shapes.json` | The exact `fired` / `ruled_out` / `unread` shapes the five live detectors emit, read off `crates/mentis-server/src/learning.rs`, with **synthetic** ids. |
| `rail-recurrence.json` | The R1/R2/R3 Conversation-rail timeline, built only from repository commits, `docs/rust/PY-RETIREMENT.md` and aggregate counters from `C:\Work\Mentis-env\test\run\front.log`. |
| `verdict-readback-gap.json` | The smallest missing recognition case named by the map, as a positive/near-miss pair. |
| `check_citations.py` | The focused check for this part: every source line the map cites resolves to the text it claims, the "nothing reads an outcome entry" claim still holds as a count, each fixture parses, and no fixture carries a non-synthetic record id. Run it from the checkout root: `python -I tests/fixtures/epistemic-stage1/check_citations.py` (47 passed, 0 failed at `63c228d5`). It is not a pytest module and `pytest` does not collect it. |

## Scrubbing rules these files follow

* **No live-Brain copy.** No Brain file, table, row or export is included or derived from one.
* **No live-Brain identifiers.** Every `ent-`/`opr-`/`adm-` id in these files is synthetic and
  begins with `ent-fixture`, `opr-fixture` or `adm-fixture`. Real references for every claim live in
  `docs/work/abc-stage1/recognition-map.md`, which is the evidence document; they are deliberately
  not mirrored here so a fixture can never be mistaken for the record.
* **No Turn text, no owner words, no Participant names or aliases.** Where a shape needs words, the
  words are invented placeholders.
* **Repository and log facts are kept as they are.** Commit ids, route ids, file paths and the
  front-log counters are public facts of the checkout and of an environment log, not Brain content,
  so they are quoted exactly. Counters are aggregates (sums of `count` on `event: latency` lines);
  no request line, body, header, address or identity is carried over.

## How to read them

`detector-shapes.json` is a transcription, not a recording: it says what the code *would* emit for a
described situation, so a later part can assert against the real implementation instead of guessing.
`verdict-readback-gap.json` states an **expected** outcome that the current implementation does not
produce; it is a described gap, not a failing test. Nothing in this directory should be treated as
passing or failing anything until a part that owns `crates/mentis-server/src/learning.rs` wires it up
under its own request.
