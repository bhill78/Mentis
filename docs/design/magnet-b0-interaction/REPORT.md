# B0 — one coordinated interaction mockup, over the live Space Magnet

Plan part **B0** of `ent-72c0ef18b08b`, under request `opr-e248b8f276ad`.
An **amendment** to the approved mockup direction (question `opr-40b28dae26a6`,
approval `ent-4a03d0473105`, scope clarification `ent-f35fcbfc1413`), not a
replacement: the Summary title/excerpt hierarchy, the icon-only metadata row,
the anchored in-place Sources panel and the Perspectives loading/finished pair
all stand exactly as approved. What this amends is the arrangement **inside**
the Sources panel (a two-column add/existing split becomes Add-new-above-an-
accordion), and it adds two things the approved round did not cover: one icon
action system, and a visible in-place ask.

## What the pictures are

Every screenshot is the **deployed TEST candidate at `http://127.0.0.1:8780`**
showing the owner's own Magnet **`mag-265878e92e5c987c`** — "Space missions and
astronomy — what launched, what was found" — with a presentation-only overlay
drawn over it (`overlay/b0.css`, `overlay/b0.js`). The Magnet's real sources,
real collected results, real Perspective question, real Conversation and the
real workspace behind the panel are all visible and unaltered.

**Nothing on TEST was written.** The renderer opens the Magnet and the Sources
panel and draws; it declares nothing, collects nothing, saves nothing and asks
nothing. No control in the overlay is wired.

The overlay carries **no palette and no type stack of its own**: it uses the
Magnet's own tokens (`--magnet-gold #edbf50`, `--magnet-brown #292322`,
`--magnet-rule #514541`, border `#78685c`, radius 14px) and reuses `.mgd-*` and
`.q2-magnet-icon` wherever one already fits, as `ent-f35fcbfc1413` requires.

## The real data these are drawn from

Read off TEST by watching what the application itself fetched
(`evidence/live-space-payloads.json`); reduced in `evidence/space-facts.json`
and `evidence/b0-model.json`.

| What | Value, as the record holds it |
| --- | --- |
| Magnet | `mag-265878e92e5c987c`, Conversation `ent-0db5ea9a3307` (175 turns) |
| Tabs | Summary · Collection **89** · Perspectives · Conversation |
| Configured sources | **12 rows** over **3 collections** — the flat list the owner is complaining about |
| Web search | *Space missions and astronomy — what launched, what was found* · added **26 Nov 2026 04:55 UTC** · last collected **27 Nov 2026 18:02 UTC** · 79 results · 9 sweeps |
| RSS / Atom | *NASA published news and discoveries from https://www.nasa.gov/news-release/feed/* · added **27 Nov 2026 00:42 UTC** · last collected **28 Nov 2026 00:03 UTC** · **10 of 14** held entries bound — these are the ten identical rows in the live panel |
| Web page | *UGreen* · added **28 Nov 2026 18:03 UTC** · last collected **never** · status `unavailable` |
| Perspectives | 4 real ones; standing `ent-85f547319077` "What this Magnet has gathered" (79 recorded changes) |

Both source dates are **real and present for every source** — `declared_at` and
`last_sweep.at` from `/api/sources`. Only UGreen has no collection date, and the
mockup says **"never"** in plain words rather than inventing one. Per-item dates
are real too (`27 Nov 2026 00:42 UTC` etc.) and are labelled as the item's, not
the source's.

## The screenshots

| # | File | State |
| --- | --- | --- |
| 1 | `01-summary-resting.png` | Resting: one rail above the tabs, the ask line at the top of the reading area |
| 2 | `02-ask-in-place-open.png` | **In-place ask**: composer opens where the reader is, focus ring, draft, "Ask it again" |
| 3 | `03-rail-tooltip.png` | The icon system named: focus + tooltip on "Regenerate the summary" |
| 4 | `04-sources-resting.png` | Sources accordion resting: 12 flat rows become 3 closed type groups |
| 5 | `04b-add-new-open.png` | **Add new** opened above the accordion: the five real kinds |
| 6 | `05-sources-expanded.png` | Expanded by type → source, with compacted results and "6 more in this source" |
| 7 | `06-source-editor.png` | **Editor** open in place under its own row, Save / Cancel, nothing collected on save |
| 8 | `07-busy-collecting.png` | **Collecting**: ringed tray icon, gold chip "Collecting RSS / Atom feeds · 6 of 14", per-source progress |
| 9 | `08-busy-summarizing.png` | **Summarizing**: a different icon, a different chip, "nothing is being collected" |
| 10 | `09-error-unavailable.png` | **Error**: the real unavailable source, "last collected never", and the filter that found it |
| 11 | `10-narrow-summary.png` | Narrow (420px): all six actions stay, the chip wraps, the ask line stays in place |
| 12 | `11-narrow-sources.png` | Narrow: accordion stacks; Add new and both filters stay above it |

## Each icon, and the operation it triggers

One set, **above the tabs**, the same on every tab (the plan's "per-tab OR one
set above the tabs" — one set was chosen so nothing moves between tabs and the
reader never hunts). Three groups, hairline-separated: declare · collect ·
understand. Icon-first; the words live in `aria-label` and `title`.

| Icon | Accessible name | What it triggers |
| --- | --- | --- |
| ＋ | *Add a source* | Opens the five kinds. Each: `POST /api/sources/plan` then `POST /api/sources/sweep` (`mentis.sources.registry` — declare and acquire in one transaction), then the Magnet save `POST /fluid/api/arrangements/<a>/magnets/<m>/reconfigure`. **Conversations** and **Held files** are the two that take what the Brain already holds — no fetch. |
| ⎯●⎯ | *Configure a source* | Opens the editor on a row: `POST /api/sources/revise-scope` (`registry.revise_scope`) for the shared collection's scope, and `…/reconfigure` for this Magnet's own selection. Saving collects nothing. |
| ⭳ | *Collect now* | `POST /api/sources/sweep` for the bound collections, then `POST /fluid/api/magnets/<id>/activate` — fetches what the sources have published since their last sweep. |
| ⟳ | *Refresh the collection* | `POST /fluid/api/magnets/<id>/activate` alone — re-reads and re-selects what is already held, fetching nothing. |
| ✦ | *Regenerate the summary* | `POST /fluid/api/magnets/<id>/perspectives/<standing>/answer` with `{regenerate:true}` — the A1/A2 synthesis over what is held. **Collects nothing.** |
| 💬? | *Ask a question / ask the last one again* | Focuses the in-place composer; sending runs `…/perspectives/<topic>/question` → `/prepare` → `/bind` → `/reconcile` → `/finalize`. |
| row ⎯●⎯ / ⭳ / 🗑 | *Configure / Collect now / Remove — &lt;source&gt;* | The same three operations scoped to one source; Remove is the Magnet save only, never a deletion of the shared collection. |

**Collecting is never the same word, colour or icon as summarizing**: gold tray +
"Collecting <type> · 6 of 14" against lilac star + "Summarizing 89 collected
items · nothing is being collected". The resting chip says both at once, in the
record's own terms: "Collected 28 Nov 2026 00:03 UTC · summary written from an
earlier collection".

## What the Summary surface loses

The rail replaces three prose actions that stand on the live Summary today —
**"Answer from this collection"**, **"Ask an agent for a briefing"** and
**"Review sources"**. The overlay hides them in every screenshot rather than
leaving them beside the icons that replace them; B1 should remove them, not keep
both.

## Honest gaps

- **A Perspective's events carry no time.** `…/perspectives/<id>/history` returns
  `seq`, not `at`, and the live Past-questions column accordingly shows "21
  recorded changes" with no date. The ask row therefore reads *"Last asked a time
  the record does not carry"* rather than inventing one. A real "last asked"
  needs a time on the event or a join to the answer post — a **seam for A1/A2**,
  not something B1 can style its way out of.
- The progress numbers inside the two busy chips ("6 of 14", "89 collected
  items") are drawn at a plausible mid-point: no collection was run, so no live
  progress reading exists to photograph.
- The editor's "How much of it this Magnet keeps" shows the shape of A3's real
  field, not a value read back from `/api/sources` scope options.
- The banner at the top of each picture overlaps the application's own top bar.
- These are static images: no accessibility audit, no contrast tooling, no
  screen-reader pass. Focus rings and `aria-label`s are present in the markup.

## Files

- `overlay/b0.css`, `overlay/b0.js` — the amendment, presentation only
- `scripts/probe_live_space.py` — reads TEST (read-only) and records what the app fetched
- `scripts/render_b0.py` — builds the model and renders the 12 states
- `evidence/` — payloads, reduced facts, the model, render log and manifest with per-PNG SHA-256
- `evidence/live/` — the live surface **before** the overlay, for comparison
