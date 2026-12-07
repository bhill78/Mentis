# SVG stage-1 fixtures (A0 evidence)

Fixtures for the A0 SVG diagnosis in `docs/work/abc-stage1/svg-diagnosis.md`.
Every file here is **synthetic and written for this evidence run**. Nothing in
this directory is copied from the owner's Brain, from a live Conversation, or
from any acquired source, so no sensitive-material approval is required to
reuse them.

They exist to separate the two things the owner asked to be told apart:

* **generated geometry** — the SVG bytes themselves are wrong, and no host can
  fix them without rewriting the author's drawing;
* **host presentation** — the bytes are correct and the application clips,
  squashes, mis-scales or mis-sizes them.

A third group is neither: content a correct host is *supposed* to refuse.

| file | what it is for | expected verdict |
|---|---|---|
| `control-good.svg` | `viewBox` + `width` + `height`, plain shapes and text. The known-good control. | renders correctly everywhere |
| `viewbox-only.svg` | `viewBox`, no `width`/`height` | scales to the container |
| `no-viewbox-px.svg` | `width`/`height` in px, **no `viewBox`** | host cannot rescale; probes clipping |
| `percent-size.svg` | `width="100%" height="100%"` + `viewBox` | no intrinsic size; probes `<img>` sizing |
| `tall.svg` | 1:4 portrait | probes the 420px inline height cap |
| `wide.svg` | 8:1 landscape | probes narrow-surface downscaling |
| `text-overflow.svg` | long, multiline and non-ASCII labels in an absent font family | probes font substitution and text placement |
| `malformed-geometry.svg` | well-formed XML, incoherent drawing | **defective generation**, not a host defect |
| `hostile-script.svg` | `<script>`, `onload`, `javascript:` href | must not execute |
| `hostile-external.svg` | remote `<image>`, `<use>`, `@font-face`, CSS `url()` | must not load; degradation is correct |

`drive_svg_evidence.py` is the harness that renders these in a real browser
against a disposable fixture Brain. It writes nothing outside
`docs/work/abc-stage1/`.
