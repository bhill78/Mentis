# A1 — the three reproduced SVG rendering defects, repaired

Status: **implemented and verified in a real browser**, not merged and not
deployed. This is the A1 part of the ABC first-stage plan
(`abc-first-stage-plan.md`, artifact `adm-b9e7e83903c4`), carrying out exactly
the three defects A0 reproduced and attributed in `svg-diagnosis.md`.

Nothing else was changed. No new SVG fence type was added. The
artifact/security path was not touched: A2 found it already correct, and this
run's harness independently re-measured **0 beacon hits** afterwards.

---

## 1. What was changed, and where

| | file | change |
|---|---|---|
| **F1** | `apps/fluid-web/src/surfaces/sources/sources.css` | `width: auto` → `width: 100%` on the placed-figure image |
| **F2** | `apps/fluid-web/src/experimental/types/timeline.tsx` | axis padding fitted to the covered span; zoom floor scaled with it |
| **F3** | `apps/fluid-web/src/quiet2/quiet2.css` | the `.pr-html*` rules Quiet 2 never had |

Three files, 43 insertions, 3 deletions.

### The branch, first

The hand-off's designated base `63c228d5` (2026-12-03) predates `01688b1c`
(2026-12-04) and does not contain the returned-artifact path at all, exactly as
A0 warned. `origin/test/integration` and `origin/main` are both `520683ea`.

`work/abc-stage1` was brought up by **merge**, not rebase, so that A0's, B0's
and C0's commits keep their hashes and stay reachable:

```
$ git merge --no-edit origin/test/integration     # -> 0f5e01c4
$ git merge-base --is-ancestor 01688b1c HEAD ; echo $?
0
$ for c in 2a79fa17 921635a7 b0c5b2e3 e9996f2a; do git merge-base --is-ancestor $c HEAD; done
0 0 0 0
```

The four doc commits touch only new `docs/work/abc-stage1/` and
`tests/fixtures/` paths, which no commit in the 808 merged ones touches, so the
merge was conflict-free.

---

## 2. F1 — a size-less SVG drew nothing

`.acq-thumb.acq-placed-img img` was `width: auto; height: auto`. For a replaced
element with an intrinsic **ratio** but no intrinsic **size** — a `viewBox` and
no `width`/`height`, or `width="100%" height="100%"` — inside a shrink-to-fit
host, that resolves to zero. Every raster format always has an intrinsic size,
so the rule was correct until `01688b1c` let SVG reach this host.

**Why `width: 100%` and nothing more.** The host `.acq-thumb` is a `<button>`,
which is shrink-to-fit: where the image *has* an intrinsic width the button is
already exactly that wide, so filling it changes nothing. Where the image has
none, the button takes the default object width and `height: auto` then takes
the height from the ratio. Five candidate rules were measured in Chromium
against all six fixtures before choosing (`probe/probe_f1.py`,
`probe/probe_f1.json`); it was the only one that fixed the defect while leaving
every sized form untouched. `display: block` on the button does **not** fix it,
and `width: 100%` *plus* `display: block` would have upscaled the 600×350
control to 680 — the regression A0 told us not to introduce.

**Measured, all five surfaces** (`observations.json` vs `after/observations.json`):

| surface | `viewbox-only` / `percent-size` | other images |
|---|---|---|
| full-width 1600×1000 | `0×0` → **300×175**, ratio 1.7143 | 8 identical |
| narrow 390×844 | `0×0` → **294×172**, ratio 1.7093 | 8 identical |
| maximised viewer | `0×0` → **300×175** | 8 identical |
| Fluid float (and narrow float) | `0×0` → **300×175** | 9 / 8 identical |
| Fluid docked zone | `0×0` → **300×175** | 9 identical |

The `viewBox` ratio is 600/350 = 1.7143, matched exactly. Nothing else moved by
a pixel: the 600×350 control still draws 600×350, the 900×300 pixel SVG still
680×227, `tall.svg` still 140×560, `wide.svg` still 680×85.

Before: `shots/full-width-column-cat1_geometry.png` (captions, no drawings).
After: `after/shots/full-width-column-cat1_geometry.png`.

---

## 3. F2 — a 102-minute incident drawn on a 25.7-hour axis

`pad = Math.max((d.max - d.min) * 0.06, 12 * HOUR)` padded 12 hours either side
of a 102-minute span. `MINSPAN = 2 * HOUR` additionally made such a timeline
impossible to zoom into, the floor being wider than the whole drawing.

The padding is now a fraction of the span and nothing more, with a small window
for the one case that has no span to take a fraction of (a single moment, where
`d.max === d.min`, which would otherwise divide by zero). The zoom floor scales
with the drawing.

**Measured.** The axis ladder already went down to 1-minute steps, so correcting
the span was enough to get minute ticks:

| | before | after |
|---|---|---|
| short, full width | ticks `00:00 06:00 12:00 18:00`; events span **18.4%** | ticks `09:00…10:45` at 15 min; events span **79.6%** |
| short, narrow | ticks `00:00 12:00`; events span **26.8%** | ticks `09:00 10:00`; events span **68.6%** |
| **long (10 months), full width** | events span 84.2% | **84.2%, unchanged** |
| **long (10 months), narrow** | events span 74.8% | **74.8%, unchanged** |

The long-span control is identical to the pixel, which is the check that the
padding floor was the whole defect.

The short timeline's drawing widens from 678px to 863px and its pane scrolls.
That is the type's existing, designed behaviour, not a side effect:
`drawingWidth = Math.max(W, …label right edges)` and the pane is labelled
"Timeline, scroll horizontally for event labels". The long timeline already
scrolled this way before the change (767 > 678). The drawing also got *shorter*,
158px → 92px, because de-crowded events need fewer lanes.

Before: `shots/full-width-column-cat2_timeline_short.png`.
After: `after/shots/full-width-column-cat2_timeline_short.png`.

---

## 4. F3 — Quiet 2 had no Source/Preview styling

`.pr-html-bar`, its buttons and `.pr-html-frame` were styled under `.turn-body`
(Fluid, `app.css:1648`) and `.qc-body` (Quiet Mark 1, `quiet/post/prose.css:72`)
but nowhere for Quiet 2, which is the default interface and uses `.q2-prose`.
The markup was always correct; the stylesheet was never written.

The new rules are modelled on what Fluid and Quiet 1 actually do — a 420px
frame, full width, resizable, white ground whatever the theme — in Quiet 2's own
idiom.

**Measured, both Quiet 2 surfaces:**

| | before | after |
|---|---|---|
| `.pr-html-bar` | `display: block`, `gap: normal` | `display: flex`, `gap: 4px` |
| its buttons | `border: none`, `padding: 0px`, transparent | `border: solid`, `padding: 3px 11px`, selected tab filled |
| frame, full width | **304×154** (browser default, clipping) | **680×420** |
| frame, narrow | **304×154** | **294×420** |

The tabs read as two distinct controls instead of the run-together text
"SourcePreview", and the whole 600×350 drawing is visible where only its
top-left quarter was. At 390px the drawing is wider than the column and the
frame scrolls, which is exactly what Fluid and Quiet 1 do with the same bytes;
rescaling the author's markup would be rewriting their drawing, which the plan
forbids.

`sandbox=""` and `referrerPolicy="no-referrer"` are unchanged on every frame,
and the harness recorded **0 beacon hits**.

Before: `shots/full-width-column-cat3_control-preview.png`.
After: `after/shots/full-width-column-cat3_control-preview.png`.

---

## 5. Checks run

| command | result |
|---|---|
| `node tests/quiet_media_unit.mjs` (in `apps/fluid-web`) | **13 passed, 0 failed**, 0 skipped |
| `python -m pytest tests/test_artifact_describe_contract.py -q -p no:cacheprovider` | **16 passed** |
| `npm run typecheck:tests` | clean, exit 0 |
| `npm run build` (`tsc -b && vite build`) | clean, exit 0 |
| `drive_svg_evidence.py` against this checkout | 5 surfaces, 0 beacons, 0 page errors |

**There is no timeline-specific focused test in the repository** — no test file
covers `experimental/types/`. F2 is verified by browser measurement instead
(section 3), which measures the rendered axis rather than the arithmetic.
Writing one is worth doing and is recorded as discovered work, not smuggled in
here.

## 6. What this part does not claim

* Not merged, not deployed. The commit is on `work/abc-stage1`.
* Chromium only, as A0 was. F1's sizing is standard CSS and should hold
  elsewhere, but that is reasoning, not a measurement.
* The fixture Brain is disposable and in a temp directory; the live DAY-TO-DAY
  Brain was never opened.
* The four real returned SVG artifacts in Homelab 3d Printing that A0 named as
  the highest-value gap are still unread by any execution — F1 is still
  verified against synthetic fixtures, not the owner's own bytes.
