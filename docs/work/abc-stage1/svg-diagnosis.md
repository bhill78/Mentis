# A0 — SVG rendering: reproduction and attribution

Status: **evidence gathered, nothing repaired**. This is the A0 part of the ABC
first-stage plan (`abc-first-stage-plan.md`, artifact `adm-b9e7e83903c4`),
answering the owner's instruction in `ent-aea2a9139f51` to determine whether
the previously poor SVG rendering still reproduces in the current
implementation, and to separate defective generation from defective rendering.

No renderer code was changed. A1 is not begun.

---

## 1. What was measured, and on what

| | |
|---|---|
| Implementation under test | commit `520683eaec1db5e4baf0957d53ec5e36f56923d6`, release `20261206-520683e-37312990` |
| Served from | `C:\Work\Mentis-env\releases\20261206-520683e-37312990\code` (read only) |
| Brain | a **disposable fixture Brain** in a temp directory, built by `mentis.web.fixture`. The live DAY-TO-DAY Brain was never opened by the harness, and no hostile fixture was posted anywhere else. |
| Browser | Chromium (Playwright, already installed; no dependency was added) |
| Harness | `tests/fixtures/svg-stage1/drive_svg_evidence.py` + `drive_browser.py` |
| Raw measurements | `observations.json` in this directory |
| Screenshots | `shots/` in this directory |

`520683ea` is the commit **both** running servers execute: DAY-TO-DAY on
`127.0.0.1:8760` and TEST on `127.0.0.1:8780` (checked via `/api/server`).

### 1.1 A discrepancy the integrator must act on before A1

The hand-off designates the shared checkout at **`63c228d5` (2026-12-03)**. The
SVG commit **`01688b1c` (2026-12-04) is not an ancestor of it**:

```
$ git merge-base --is-ancestor 01688b1c 63c228d5  ; echo $?
1
$ git merge-base --is-ancestor 01688b1c origin/test/integration ; echo $?
0
```

The designated checkout therefore **does not contain Category 1 at all**. Its
remote-tracking refs were also stale by two days until this run fetched them
(`origin/test/integration` now reads `520683ea`).

Two consequences:

* **A1 must branch from the current TEST integration head, not from
  `63c228d5`.** The plan already says this; it is now a concrete requirement,
  not a precaution.
* Categories 2 and 3 were safe to reason about from the checkout, because
  those paths are byte-identical between the two commits:
  `git diff 63c228d5..520683ea -- apps/fluid-web/src/experimental
  apps/fluid-web/src/prose.tsx apps/fluid-web/src/blocks.ts` reports only
  9 unrelated lines in `experimental/decisions.ts`.

The branch was **not** moved and the build output was **not** rebuilt, because
another Builder (B0) holds a live claim in this same checkout. Nothing outside
the two claimed paths was touched.

---

## 2. The three categories, inventoried separately

These are genuinely three different paths. Conflating them is what makes "SVG
is poor" unactionable.

### Category 1 — returned-artifact SVG (the owner's artifact route)

Added by `01688b1c`. Text bytes whose root element is `<svg` are served to the
**owner's** route as `image/svg+xml` and drawn as a picture.

* Decision, Python: `mentis/artifacts.py` — `SVG`, `_SVG_LOOSE`, `_svg_root()`,
  `pictured()`.
* Decision, Rust parity: `crates/mentis-ops/src/treatment.rs` — `SVG`,
  `SVG_LOOSE`, `svg_root()`, `picture()`.
* Classification in the interface: `apps/fluid-web/src/quiet/media/view.ts` —
  `saidSvg()`, consumed by `viewKindOf()` and `returnedItemOf()`.
* **The actual drawing host is `apps/fluid-web/src/surfaces/sources/AcquiredChip.tsx`**
  (`isPicture`, which `01688b1c` extended), styled by
  `apps/fluid-web/src/surfaces/sources/sources.css`. This is *not*
  `quiet/media/MediaPart.tsx`; the plan's A1 file list names the wrong file for
  this defect.
* Promotion is by bytes *and* claim/name: claimed `image/svg+xml`, or named
  `.svg` under a claim that says nothing (`application/octet-stream`,
  `text/xml`, `application/xml`, or none). A `text/plain` or `text/html` claim
  on a `.svg` name is **not** promoted.

### Category 2 — built-in types that emit SVG

There are 20 registered types (`apps/fluid-web/src/experimental/spec/index.ts`).
There is **no registered raw `svg` fence type**, confirmed: `RENDERABLE` is
`new Set(Object.keys(SPECS))` and `svg` is not among the 20 keys, so a
` ```svg ` fence renders as inert `<pre><code>`.

Types that actually emit `<svg>`:

| type | emitter |
|---|---|
| `chart` (pie, Venn, bar, cartesian) | `experimental/types/basic.tsx:311, 337, 530, 653` |
| `diagram` | `experimental/types/graph.tsx:413, 706` |
| `whiteboard` | `experimental/types/graph.tsx:1013` |
| `timeline` | `experimental/types/timeline.tsx:196` |
| `image`/`gallery` placeholder | `experimental/types/media.tsx:56` |
| `timer` | `experimental/types/timer.tsx:48` |

`calendar-heatmap`, `matrix-heatmap` and `status-grid` are CSS grid, not SVG.

### Category 3 — SVG inside an explicitly marked HTML preview fence

`apps/fluid-web/src/prose.tsx` — `isHtmlLang()`, `HtmlBlock` (Source/Preview
tabs, **Source is the default**), `HtmlFrame` (`sandbox=""`,
`referrerPolicy="no-referrer"`, `srcDoc={guarded(html)}`), `guarded()`/`GUARD`
(`default-src 'none'; style-src 'unsafe-inline'; img-src data:` plus
`<base target="_blank">`).

There is **no sanitizer and no tag/attribute allowlist**: author markup reaches
the browser's own HTML parser verbatim. This is the one fully author-controlled
SVG path in the product.

---

## 3. The surface matrix

All five surfaces were reached in the running interface. "docked, floating,
narrow, full-width" is the plan's vocabulary, not the code's; the real surfaces
they correspond to are named here.

| plan's name | what it actually is | reached |
|---|---|---|
| full-width | Quiet 2 conversation column at 1600×1000, and the maximised viewer (`.q2v-max`, `max-width: none`) | yes |
| narrow | Quiet 2 at 390×844 (`@media (max-width: 760px)`, `@container conv`) | yes |
| floating | Fluid float `section.wk-float`, via Keep → **"In a floating surface"** | yes |
| docked | Fluid workspace zone `.wk-zone`, via Keep → "In a new zone beside Contents" | yes |

Two dead ends found while locating these, worth recording because they look
like features in the source: the renderer's own pin dock (`PinDock`,
`.rb-dock`, `mode="pin"`) is **never mounted**, and the `↗` "Expand into the
workspace" control never renders because no `ExpandContext.Provider` exists.
Neither is reachable by a user. There is **no `data-act="float"` button**;
floating is only in the Keep chooser.

---

## 4. Findings

Attribution uses the four words the plan requires: **defective generation**,
**defective rendering**, **security-correct restriction**, **unresolved**.

### F1 — An SVG with no intrinsic pixel size renders as nothing · *defective rendering* · **Category 1**

The headline defect, and the best A1 candidate.

* **Source / provenance:** `tests/fixtures/svg-stage1/viewbox-only.svg` and
  `percent-size.svg`, written for this run. Both are valid, ordinary SVG —
  `viewBox` with no `width`/`height`, and `width="100%" height="100%"` with a
  `viewBox`. These are the *recommended responsive forms*, and the forms a
  generating model most often emits.
* **Expected:** the drawing fills the column width at its `viewBox` ratio, as
  the control does.
* **Observed:** the figure is **absent**. The caption and the `adm-` reference
  are drawn; the picture occupies zero pixels. Reproduced on **every one of the
  five surfaces**.
* **Measured:** `naturalWidth/Height = 257×150` (Chromium's default object
  size negotiation), `getBoundingClientRect = 0×0`, computed
  `width: 0px; height: 0px`, `complete = true`, `broken = false`. The control
  in the same post measures 600×350 rendered from 600×350 natural.
* **Host / viewport:** Quiet 2 `/?c=…` at 1600×1000 and 390×844; maximised
  viewer; Fluid float; Fluid docked zone.
* **Screenshots:** `shots/full-width-column-cat1_geometry.png` (caption
  "viewBox only, no width or height" with no drawing under it),
  `shots/narrow-cat1_geometry.png`.
* **Cause, pinned:** `apps/fluid-web/src/surfaces/sources/sources.css:206`

  ```css
  .acq-thumb.acq-placed-img img { width: auto; height: auto; max-width: 100%; max-height: min(70vh, 560px); }
  ```

  `width: auto; height: auto` takes the used size from the image's *intrinsic
  dimensions*. Every raster format always has them, so this rule was correct
  until `01688b1c` made SVG reach this host. SVG is the first image format
  here that can carry an intrinsic **ratio** with no intrinsic **size**, and
  for those bytes the rule resolves to zero.
* **Attribution: defective rendering.** The bytes are correct and standard;
  the host does not size them. The same bytes draw correctly in the Fluid
  Contents rail thumbnails, which is independent confirmation that the
  artifact route and the SVG are both fine.
* **Scope for A1:** one CSS rule, in a file no other part of this stage owns.

### F2 — A short-span timeline is drawn on a 25-hour axis · *defective rendering (generated geometry, host-side)* · **Category 2**

A previously diagnosed defect whose repair was never deployed.

* **Source / provenance:** diagnosed in Markdown Renderer Maturation #22
  (`ent-37ef9a5e2055`, @Builder) against `ui/src/experimental/types/timeline.tsx`;
  fixed in candidate `8278c169` → `5e868e16`, which **never shipped**
  (`ent-16384e3ab5bd`: "No merge, publication, or restart completed").
* **Still present in the running release**, unchanged:
  `apps/fluid-web/src/experimental/types/timeline.tsx` —
  `const pad = Math.max((d.max - d.min) * 0.06, 12 * HOUR)` and
  `const MINSPAN = 2 * HOUR`.
* **Arithmetic:** for a 102-minute incident, `0.06 × 102min ≈ 6min`, so the
  `12 * HOUR` floor binds and pads 12 hours on each side. Drawn span becomes
  `102min + 24h ≈ 25.7h`; the events occupy **≈6.6%** of the width.
* **Expected:** a 102-minute incident fills the width, with ticks at minute
  scale.
* **Observed:** axis reads "30 Nov 2026 – 1 Dec 2026" with ticks at **00:00,
  06:00, 12:00, 18:00**; all five events are crushed into a narrow cluster,
  their dots nearly touching; most of the drawing is empty.
* **Control, same type, same surface:** the 10-month timeline in
  `shots/full-width-column-cat2_timeline_long.png` is well spread — ink fills
  691px of 767px. So the type is not broken; the padding floor is.
* **Screenshot:** `shots/full-width-column-cat2_timeline_short.png`,
  `shots/narrow-cat2_timeline_short.png`.
* **Attribution: defective rendering.** The source CSV is correct; the
  renderer computes the scale domain wrongly. This is host-side geometry, not
  author-supplied geometry — fixing it does not rewrite anyone's drawing.
* **Scope for A1:** two constants in one file, with a previously reasoned
  replacement already on record.

### F3 — The HTML preview is unstyled and clipped in the default interface · *defective rendering* · **Category 3**

* **Source / provenance:** `control-good.svg` (the known-good control) placed
  in a ` ```html ` fence — the same bytes that render perfectly as a Category 1
  artifact.
* **Expected:** the preview shows the whole 600×350 drawing, with legible
  Source/Preview tabs.
* **Observed, in Quiet 2 (`/`, the default interface):**
  1. The tablist renders as the bare run-together text **"SourcePreview"** —
     no buttons, no spacing, no affordance. Measured: `.pr-html-bar`
     `display: block`, `gap: normal`; its buttons `border: none; padding: 0px;
     background: transparent`.
  2. The preview frame is **304×154** — the browser's default iframe size — so
     the 600×350 drawing is clipped to its top-left quarter. The baseline,
     the category labels and the circle are all cut off.
* **Cause, pinned:** `.pr-html-bar`, `.pr-html-bar button` and `.pr-html-frame`
  are styled **only** under `.turn-body` (`app.css:1654-1683`, Fluid) and
  `.qc-body` (`quiet/post/prose.css:74-84`, Quiet Mark 1). Quiet 2 uses
  `.q2-prose` and has **no `.pr-html*` rules at all**. The markup is correct;
  the stylesheet for the current default interface was never written.
* **Screenshots:** `shots/full-width-column-cat3_control.png` (Source tab,
  unstyled tabs, source text clipped at the right edge),
  `shots/full-width-column-cat3_control-preview.png` (Preview tab, drawing
  clipped to 304×154).
* **Attribution: defective rendering.** Host-side, and separate from F1.
* **Note:** in Fluid the same block renders with proper tabs and a sized frame
  (`shots/fluid-page.png`), which is what localises this to Quiet 2.

### F4 — Correct behaviour, recorded so it is not "fixed" · *no defect*

* **A `viewBox`-less SVG with pixel `width`/`height` scales correctly.**
  `no-viewbox-px.svg` (900×300, no `viewBox`) renders 680×227 at 1600px and
  294×98 at 390px, ratio 3.00 preserved, nothing clipped. The common
  expectation that this form must clip is **not** what this host does.
* **Aspect ratio is preserved everywhere measured.** `tall.svg` (1:4) →
  140×560 against the `max-height: min(70vh, 560px)` cap; `wide.svg` (8:1) →
  680×85. Ratios match natural ratios to 3 decimal places on every surface.
* **Fonts substitute without breaking layout.** `text-overflow.svg` requests
  an absent family and renders with a substituted one; non-ASCII
  (`äöü βγδ 中文 ▶ — “quoted”`) draws correctly. Long single-line labels
  overflow the `viewBox` — but that is in the bytes (see F5), not the host.
* **`chart` and `diagram` size themselves sensibly.** `chart` sets `width`,
  `height` *and* `viewBox`, measures its container with a `ResizeObserver`,
  and scrolls horizontally when it cannot fit (`.rb-chart-scroll
  { overflow-x: auto }`). `diagram` clips to a pan/zoom pane
  (`.rb-dg-pane { overflow: hidden }`) with working drag-to-pan and
  Ctrl+wheel zoom, confirmed in the docked zone at 87% zoom.

### F5 — Incoherent generated geometry · *defective generation* · **Category 1 and 2**

Recorded to anchor the separation the owner asked for.

* `malformed-geometry.svg` renders exactly as written: a bar whose values
  exceed the `viewBox` is drawn beyond the canvas and clipped by the SVG
  viewport; zero- and negative-width rects draw nothing; three labels written
  at identical coordinates overlap; a label at `x=700` in a 400-wide `viewBox`
  is outside the canvas; a broken path command stream drops its segment; a
  `marker-end` pointing at an undefined id draws no arrowhead.
* **Attribution: defective generation.** The host is behaving correctly. No
  host change can fix these without rewriting the author's drawing, and the
  plan explicitly forbids doing that silently.
* The long/overflowing labels in `text-overflow.svg` are the same class: SVG
  `<text>` does not wrap, so a label longer than the canvas is a generation
  problem. If this turns out to matter for real content, it belongs in
  generation guidance, as a separate proposal — not in A1.

### F6 — Untrusted SVG is correctly contained · *security-correct restriction*

Probed with `hostile-script.svg` (a `<script>` element, an `onload`, an
`onmouseover`, a `javascript:` href, a `top.location` write) and
`hostile-external.svg` (remote `<image href>`, `<image xlink:href>`,
`<use href>`, `@font-face src`, a CSS `url()` fill, and a `foreignObject`
containing a remote `<img>`). Beacons addressed a loopback port this harness
listened on, so an attempted load was measurable without anything leaving the
machine.

* **Beacon server hits: 0**, across every run and every surface.
* **Category 1 (`<img>`):** zero requests were even *attempted*. An SVG in an
  `<img>` is in the browser's secure static mode — no script, no external
  loads.
* **Category 3 (sandboxed frame):** the page attempted 6 loads; **all were
  refused before the network**, with console evidence:
  * `Blocked script execution in 'about:srcdoc' because the document's frame is sandboxed and the 'allow-scripts' permission is not set.`
  * `Loading the image '…' violates the following Content Security Policy directive: "img-src data:". The action has been blocked.` (×4)
  * `Loading the font '…' violates … "default-src 'none'".`
  * `Unsafe attempt to load URL … from frame with URL about:srcdoc.` (`<use>`)
  * In-frame probe: `data-executed` is `null` — the script never ran.
* Serving headers on the artifact route are
  `Content-Security-Policy: sandbox; default-src 'none'; img-src data:; style-src 'unsafe-inline'`,
  `X-Content-Type-Options: nosniff`, `Cross-Origin-Resource-Policy: same-origin`,
  `Referrer-Policy: no-referrer`.
* **Attribution: security-correct restriction.** The missing remote font and
  missing remote images in `hostile-external.svg` are *correct* degradation and
  must not be "repaired".
* **Not claimed:** this is A0 reconnaissance on a fixture Brain through the
  Python reader. It is **not** the A2 verification. The Rust `picture()` path,
  the directly-opened/downloaded artifact, and the worker door were not
  exercised here.

---

## 5. What the Brain actually says about the owner's earlier complaints

The hand-off asked for the owner's previously-reported poor SVG examples. Stated
plainly, because the plan requires missing coverage to be named rather than
counted as a pass:

**There is no owner complaint in the Brain that names a specific poor-looking
SVG with a screenshot.** Markdown Renderer Experiment (`ent-7a71cef2d536`, all
49 turns) and Markdown Renderer Maturation (`ent-128690b59552`, newest 250 of
748) were paged, plus corpus-wide `find` on `svg`, `clipped`, `illustration`.
The owner's "SVG rendering has previously been poor" (`ent-aea2a9139f51`) is
not backed in the record by a concrete owner-reported example.

The three nearest owner statements are each about something else:

* `ent-d976faac43c9` (Maturation #23) — "Renderers look like embedded developer
  tools, with permanent headers, tabs, badges and actions." Container chrome,
  not SVG.
* `ent-f135160218cc` (Experiment #46) — "IF you look at the screenshot I posted
  of your own post it's not rendering." Answered at `ent-902b65e9c17c` as a
  stale cached build ("A reload should fix it: Ctrl+Shift+R").
* `ent-531b808bdd1b` (Bugs #434) — "Lack of image generation does not preclude
  SVG, diagrams or other technical illustrations." A capability request; this
  is what motivated `01688b1c`.

The one concrete historical SVG defect in the record is agent-diagnosed, and it
is **F2**, which this run reproduced.

**Coverage limits, named:**

* Maturation turns 1–498 were not paged exhaustively.
* `find` reports 1007 non-text items it cannot search (789 PNG, 213 JPEG). The
  owner's screenshots are in that set, so an image-only complaint could exist
  that no text search reaches.
* **Historical screenshots are not retrievable by this execution.**
  `read_artifact` refuses every `adm-` not offered to this run, including
  `adm-ee6323c574c9` (the owner's "not rendering" screenshot) and
  `adm-2482caaae6f6` (the timeline-fit proof).

### The highest-value gap, for the owner to close

Four **real** returned SVG artifacts exist in the live DAY-TO-DAY Brain, posted
by @Caretaker in Homelab 3d Printing (`ent-34144ef5d4a6`, turn #6,
`ent-65fd4cad6b75`): `adm-4bd9cddf5c35`, `adm-1f0698a9cd98`, `adm-706c3bfa0c7b`,
`adm-cb063b86b308` — Kit A and Kit B elevations. That turn's own evidence says
only "check_rendering confirmed figure embeds and diagram blocks render with 0
errors", which is exactly the insufficient check the owner excluded. **Nobody
has ever looked at them**, and they were posted before `01688b1c` reached a
running server, so the owner would have seen no picture at all at the time.

They are not reachable by this execution (`NotPermitted`). **If any of those
four is `viewBox`-only, F1 is not a synthetic finding but the owner's actual
complaint, reproduced.** Offering those four artifacts to the A1 run — or the
owner simply opening that turn in the live UI now — would settle it in minutes.

---

## 6. Separation of concerns, as the plan requires

| | defective generation | defective rendering (host) |
|---|---|---|
| Category 1 | F5: out-of-range, zero/negative, overlapping and off-canvas geometry; unwrapped over-long `<text>` | **F1: no intrinsic size → zero-size figure** |
| Category 2 | none found in this run | **F2: timeline padding floor on short spans** |
| Category 3 | the historical d3.js Sankey (`ent-ca252e881594`) was genuinely malformed *and* correctly refused | **F3: Quiet 2 has no `.pr-html*` styles → unstyled tabs, 304×154 clipped frame** |
| Neither | — | F6: security-correct restriction; F4: correct behaviour |

Nothing observed required a foundational architectural change, so **decision D1
is not triggered**. No dependency is needed, so **D2 is not triggered**. No
authority or source-access boundary was touched, so **D3 is not triggered**.

---

## 7. What A1 could take, in order of value

1. **F1** — one CSS rule in `surfaces/sources/sources.css`. Smallest change,
   largest visible effect, affects every returned SVG illustration on every
   surface. Note that the plan's A1 file list names
   `quiet/media/{MediaPart.tsx,MediaLayer.tsx,media.css}` for artifact
   presentation; **the real host is `surfaces/sources/`**, so the ownership
   list needs correcting before assignment.
2. **F2** — two constants in `experimental/types/timeline.tsx`, with a prior
   diagnosis and a proposed replacement already on record.
3. **F3** — a `.pr-html*` block for Quiet 2. Larger than it looks, because it
   is new styling rather than a corrected value, and it touches the default
   interface's stylesheet.

F1 and F2 are independent files and could be one candidate. F3 is the one most
likely to need a visual judgement.

---

## 8. What this part does not claim

* No renderer code was changed, and no test was added to a suite.
* The Rust `picture()`/`svg_root()` path was read but **not executed**; the
  Python reader served every byte measured here. A2 owns that parity.
* Directly-opened and downloaded artifacts, and the worker door, were not
  exercised.
* `whiteboard`, `timer` and the `image`/`gallery` placeholder emit SVG and were
  **not** exercised; only `chart`, `diagram` and `timeline` were.
* No measurement was taken against the live DAY-TO-DAY Brain or against TEST's
  Brain; everything here is a disposable fixture Brain on the same release.
* Neither WebKit nor Firefox was used. F1's zero-size behaviour is standard CSS
  sizing and should hold, but that is reasoning, not a measurement.
