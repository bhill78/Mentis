"""F1 probe: how candidate CSS rules size each SVG/raster form in the
AcquiredChip placed-figure host. Replicates the real DOM and the real rules
from apps/fluid-web/src/surfaces/sources/sources.css, then measures in
Chromium. Fixture directory is passed as argv[1]."""
import functools
import http.server
import json
import pathlib
import socketserver
import sys
import threading

from playwright.sync_api import sync_playwright

FIX = pathlib.Path(sys.argv[1]).resolve()
PORT = 8791

# The real rules, verbatim from sources.css (194-206), with the candidate's
# override appended last so it wins on equal specificity.
BASE = """
:root { --line:#ccc; --surface-sunken:#f4f4f4; --radius-lg:10px; --radius-md:6px; }
body { margin:0; font-family:sans-serif; }
.col { width: 680px; }
.pr-placed { margin: 14px 0; }
.acq-placed { display: block; margin: 0; max-width: 100%; }
.acq-thumb {
  display: block; padding: 0; border: 1px solid var(--line); border-radius: var(--radius-lg);
  background: var(--surface-sunken); cursor: zoom-in; overflow: hidden; max-width: 100%;
}
.acq-thumb.acq-placed-img { display: inline-block; vertical-align: top; border: 0;
  border-radius: var(--radius-md, 6px); background: none; }
.acq-thumb.acq-placed-img img { width: auto; height: auto; max-width: 100%;
  max-height: min(70vh, 560px); }
"""

CANDIDATES = {
    "A_current_baseline": "",
    "B_button_block": ".acq-thumb.acq-placed-img { display: block; }",
    "C_button_max_content": ".acq-thumb.acq-placed-img { display: block; width: max-content; }",
    "D_img_width_100": ".acq-thumb.acq-placed-img img { width: 100%; }",
    "E_block_plus_img_auto_ratio": (
        ".acq-thumb.acq-placed-img { display: block; }\n"
        ".acq-thumb.acq-placed-img img { height: auto; }"
    ),
}

FIXTURES = [
    "viewbox-only.svg",      # F1 defect: ratio, no intrinsic size
    "percent-size.svg",      # F1 defect: 100%/100% + viewBox
    "control-good.svg",      # must not regress: 600x350 pixel SVG
    "no-viewbox-px.svg",     # must not regress: 900x300, no viewBox
    "tall.svg",              # must not regress: 1:4
    "wide.svg",              # must not regress: 8:1
]


def page_html(extra: str) -> str:
    figs = "\n".join(
        f'<figure class="acq-placed pr-placed" data-fx="{n}">'
        f'<button class="acq-thumb acq-placed-img">'
        f'<img src="/{n}" alt="{n}"></button>'
        f'<figcaption class="acq-placed-cap">{n}</figcaption></figure>'
        for n in FIXTURES
    )
    return (
        "<!doctype html><meta charset=utf-8>"
        f"<style>{BASE}\n/* candidate */\n{extra}</style>"
        f'<div class="col">{figs}</div>'
    )


MEASURE = """() => Array.from(document.querySelectorAll('figure[data-fx]')).map((f) => {
  const img = f.querySelector('img'), btn = f.querySelector('button');
  const ir = img.getBoundingClientRect(), br = btn.getBoundingClientRect();
  return {
    fx: f.dataset.fx,
    natural: [img.naturalWidth, img.naturalHeight],
    img: [Math.round(ir.width), Math.round(ir.height)],
    btn: [Math.round(br.width), Math.round(br.height)],
    ratio: ir.height ? +(ir.width / ir.height).toFixed(3) : null,
    natRatio: img.naturalHeight ? +(img.naturalWidth / img.naturalHeight).toFixed(3) : null,
  };
})"""


class Serve(http.server.SimpleHTTPRequestHandler):
    """The fixtures by name; the candidate page at /p/<candidate>."""

    def do_GET(self):  # noqa: N802
        if self.path.startswith("/p/"):
            body = page_html(CANDIDATES[self.path[3:]]).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        super().do_GET()

    def log_message(self, *a):  # quiet
        pass


def main() -> None:
    handler = functools.partial(Serve, directory=str(FIX))
    srv = socketserver.ThreadingTCPServer(("127.0.0.1", PORT), handler)
    srv.daemon_threads = True
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    out = {}
    with sync_playwright() as p:
        b = p.chromium.launch()
        pg = b.new_page(viewport={"width": 1600, "height": 1000})
        for name in CANDIDATES:
            pg.goto(f"http://127.0.0.1:{PORT}/p/{name}")
            pg.wait_for_function(
                "() => Array.from(document.images).every((i) => i.complete)"
            )
            out[name] = pg.evaluate(MEASURE)
        b.close()
    srv.shutdown()
    for name, rows in out.items():
        print(f"\n== {name}")
        for r in rows:
            print(
                f"  {r['fx']:<20} nat={r['natural'][0]}x{r['natural'][1]:<5}"
                f" img={r['img'][0]}x{r['img'][1]:<9}"
                f" btn={r['btn'][0]}x{r['btn'][1]:<9}"
                f" ratio={r['ratio']} (nat {r['natRatio']})"
            )
    (pathlib.Path(__file__).parent / "probe_f1.json").write_text(
        json.dumps(out, indent=1), encoding="utf-8"
    )


main()
