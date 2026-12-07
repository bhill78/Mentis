"""A0 evidence harness: render SVG in the real browser UI and measure it.

WHAT THIS IS. The A0 part of the ABC first-stage plan has to say whether the
owner's SVG complaints still reproduce, in the *actual* running interface, and
attribute each one. "It parsed" and "an <img> exists" are explicitly not
enough, so this drives a real Chromium over real surfaces and keeps the
screenshots.

WHAT IT RUNS AGAINST, AND WHY. Not this checkout. The designated shared
checkout sits at 63c228d5 (2026-12-03), which is *before* 01688b1c
(2026-12-04) -- the commit that makes the owner's artifact route serve SVG as
a sandboxed image. Category 1 does not exist at 63c228d5, so measuring it
there would measure the wrong code. This harness therefore imports `mentis`
and serves the interface bundle from the INSTALLED RELEASE that DAY-TO-DAY and
TEST are both running:

    C:\\Work\\Mentis-env\\releases\\20261206-520683e-37312990\\code

That release is read only here; nothing is written into it. Categories 2 and 3
are byte-identical between 63c228d5 and the release
(`git diff 63c228d5..520683ea -- apps/fluid-web/src/experimental
apps/fluid-web/src/prose.tsx apps/fluid-web/src/blocks.ts` is empty but for 9
unrelated lines in decisions.ts), so only Category 1 actually needed this.

BRAINS. A disposable fixture Brain in a temp directory, built by
`mentis.web.fixture`. The live DAY-TO-DAY Brain is never opened, and the
hostile fixtures are never posted anywhere but this temp Brain. Dispatch is
patched to a no-op so posting a Turn starts no agent.

NETWORK. The hostile fixtures' beacons address 127.0.0.1 on a port this
process listens on, so "did it try to load that" is measurable without
anything leaving the machine. Every request the page attempts is also logged
through Playwright.

    python tests/fixtures/svg-stage1/drive_svg_evidence.py --out docs/work/abc-stage1
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import shutil
import sys
import tempfile
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = pathlib.Path(__file__).resolve().parent
RELEASE = pathlib.Path(
    os.environ.get("MENTIS_A0_RELEASE")
    or r"C:\Work\Mentis-env\releases\20261206-520683e-37312990\code")

# -- the beacon listener: any load a sandbox should have refused ---------------

BEACONS: list[dict] = []


class _Beacon(BaseHTTPRequestHandler):
    def do_GET(self):  # noqa: N802
        BEACONS.append({"path": self.path, "at": time.time(),
                        "ua": self.headers.get("User-Agent", ""),
                        "referer": self.headers.get("Referer", "")})
        self.send_response(204)
        self.send_header("Content-Length", "0")
        self.end_headers()

    do_POST = do_GET

    def log_message(self, *a):  # keep the console clean
        pass


# -- the content under test ---------------------------------------------------

#: Category 2. A short-span timeline is the reproduction of the defect
#: diagnosed in Markdown Renderer Maturation #22 (ent-37ef9a5e2055), whose fix
#: shipped only in candidate 5e868e16 and was never deployed. `pad` is
#: `max(span * 0.06, 12 * HOUR)` and `MINSPAN` is `2 * HOUR`, so a 102-minute
#: incident is padded to a >25-hour viewport.
TIMELINE_SHORT = """```timeline version=1 title="Incident, 102 minutes (short span)"
date,event
2026-12-01T09:00,Alert raised
2026-12-01T09:12,On call paged
2026-12-01T09:35,Cause identified
2026-12-01T10:05,Fix deployed
2026-12-01T10:42,Incident closed
```"""

#: The control for the same type: a span long enough that the 12-hour floor
#: never binds. If this one is well spread and the short one is not, the defect
#: is in the padding arithmetic and not in the host.
TIMELINE_LONG = """```timeline version=1 title="Programme, 10 months (long span)"
date,event
2026-02-01,Kickoff
2026-04-15,First candidate
2026-07-01,Review
2026-09-20,Integration
2026-11-30,Release
```"""

CHART_BAR = """```chart version=1 form=bar x=item y=value x_label="Surface" y_label="Defects"
item,value
Returned artifact,3
Chart and diagram,2
HTML preview fence,1
```"""

CHART_LONG_LABELS = """```chart version=1 form=bar x=item y=value x_label="Label" y_label="Count"
item,value
A label long enough to collide with its neighbour,12
Another label of similarly unreasonable length,9
Short,15
Non-ASCII \u00e4\u00f6\u00fc \u03b2\u03b3\u03b4 \u4e2d\u6587,7
```"""

DIAGRAM = """```diagram version=1
a: "Artifact route"
b: "Media classification"
c: "img element"
d: "Rendered picture"
a -> b
b -> c
c -> d
```"""

#: Category 3. The same bytes as the control fixture, inside a marked html
#: preview fence, which is the one author-controlled SVG path that reaches a
#: real HTML parser (`prose.tsx` `HtmlFrame`, `sandbox=""` + a CSP preamble).
def html_fence(svg: str, note: str) -> str:
    return f"```html\n<!-- {note} -->\n{svg}\n```"


def build_brain(root: pathlib.Path) -> dict:
    from mentis.web import fixture
    return fixture.build(str(root))


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="docs/work/abc-stage1")
    ap.add_argument("--keep", action="store_true",
                    help="keep the temp Brain (for a follow-up look)")
    ap.add_argument("--headed", action="store_true")
    args = ap.parse_args()

    if not (RELEASE / "mentis").is_dir():
        print(f"release code not found at {RELEASE}", file=sys.stderr)
        return 2

    out = pathlib.Path(args.out).resolve()
    shots = out / "shots"
    shots.mkdir(parents=True, exist_ok=True)

    # The release's code and its built interface, not this checkout's.
    sys.path.insert(0, str(RELEASE))
    dist = RELEASE / "apps" / "fluid-web" / "dist"
    os.environ["MENTIS_FLUID_DIST"] = str(dist)
    assert (dist / "index.html").is_file(), f"no built interface at {dist}"

    beacon = ThreadingHTTPServer(("127.0.0.1", 0), _Beacon)
    bport = beacon.server_address[1]
    threading.Thread(target=beacon.serve_forever, daemon=True).start()

    work = pathlib.Path(tempfile.mkdtemp(prefix="a0-svg-brain-"))

    # THIS HARNESS IS ITS OWN OWNER, AND NEVER THE REAL ONE. A disposable
    # credential in the temp directory, in trusted-local mode, so loopback
    # requests from urllib and from the browser are admitted without a
    # passphrase. `MENTIS_OWNER_AUTH_FILE` is set before anything reads it,
    # so the owner's real credential file is never opened or modified.
    from mentis import owner_auth
    cred_path = work / "owner-auth.json"
    os.environ[owner_auth.CREDENTIAL_ENV] = str(cred_path)
    owner_auth.Credential(str(cred_path)).trust_local(
        "A0 SVG evidence harness, disposable fixture Brain in a temp directory.")
    observations: dict = {
        "release": str(RELEASE),
        "dist": str(dist),
        "brain": str(work),
        "beacon_port": bport,
        "started": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "surfaces": {},
        "artifacts": {},
        "beacons": BEACONS,
        "page_errors": [],
        "requests_attempted": [],
    }

    try:
        import mentis.web as web
        from mentis.web import _Handler, _State, dispatch as D
        from mentis import artifacts as _artifacts

        built = build_brain(work / "brain")
        corpus, cv, who = built["corpus"], built["cv"], built["who"]
        actor = who["@brian"]

        # No agent run starts because of a Turn posted here.
        web.dispatch_soon = lambda st, **kw: None
        D.dispatch_soon = lambda st, **kw: None

        state = _State(str(pathlib.Path(corpus.root)))
        handler = type("H", (_Handler,), {"state": state})
        httpd = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{httpd.server_address[1]}"
        observations["base"] = base

        # -- hold every fixture as a real returned artifact (Category 1) ------
        held: dict[str, str] = {}
        for svg in sorted(HERE.glob("*.svg")):
            data = svg.read_bytes().replace(b"BEACON_PORT", str(bport).encode())
            a = _artifacts.hold(
                corpus, cv, data, act=_artifacts.SUBMITTED, actor=actor,
                source="A0 SVG evidence harness", door="human",
                claimed_name=svg.name, claimed_media_type="image/svg+xml")
            held[svg.stem] = a["admission"]
            # what the owner's route actually decides about these bytes
            d = _artifacts.pictured({"treatment": _artifacts.treatment(
                data, "image/svg+xml"), "_bytes": data, "name": svg.name})
            observations["artifacts"][svg.stem] = {
                "ref": a["admission"], "bytes": len(data),
                "treatment": d["treatment"],
            }
        observations["held"] = held

        def post(path, payload):
            # Every JSON route wants the interface's own client header
            # (`mentis/web` CLIENT_HEADER), as the suite's urllib opener adds.
            req = urllib.request.Request(
                base + path, data=json.dumps(payload).encode(),
                headers={"Content-Type": "application/json",
                         "X-Mentis-Client": "1"}, method="POST")
            with urllib.request.urlopen(req) as r:
                return json.loads(r.read())

        cid = post("/api/conversations",
                   {"name": "A0 SVG evidence"})["conversation"]
        observations["conversation"] = cid

        def say(textual):
            return post(f"/api/conversations/{cid}/turns",
                        {"author": actor, "text": textual})["turn"]

        posts: dict[str, str] = {}

        # Category 1: returned-artifact SVG, each figure its own paragraph.
        posts["cat1_control"] = say(
            "## Category 1 control\n\nA known-good SVG returned as an artifact.\n\n"
            f"![Control drawing, viewBox and width and height]({held['control-good']})\n")
        posts["cat1_geometry"] = say(
            "## Category 1 host geometry\n\n"
            f"![viewBox only, no width or height]({held['viewbox-only']})\n\n"
            f"![Fixed pixel size, no viewBox]({held['no-viewbox-px']})\n\n"
            f"![Percentage width and height]({held['percent-size']})\n")
        posts["cat1_aspect"] = say(
            "## Category 1 aspect and text\n\n"
            f"![Tall portrait, one to four]({held['tall']})\n\n"
            f"![Very wide, eight to one]({held['wide']})\n\n"
            f"![Long, multiline and non-ASCII labels in an absent font]({held['text-overflow']})\n")
        posts["cat1_generation"] = say(
            "## Category 1 defective generation\n\n"
            "The bytes are incoherent. A host must not be blamed for this.\n\n"
            f"![Deliberately incoherent generated geometry]({held['malformed-geometry']})\n")
        posts["cat1_hostile"] = say(
            "## Category 1 security\n\n"
            "Neither of these may execute or load anything.\n\n"
            f"![Scripts and event handlers]({held['hostile-script']})\n\n"
            f"![External resource references]({held['hostile-external']})\n")

        # Category 2: built-in types that emit SVG.
        posts["cat2_timeline_short"] = say(
            "## Category 2 timeline, short span\n\n" + TIMELINE_SHORT)
        posts["cat2_timeline_long"] = say(
            "## Category 2 timeline, long span (control)\n\n" + TIMELINE_LONG)
        posts["cat2_chart"] = say(
            "## Category 2 chart\n\n" + CHART_BAR + "\n\n" + CHART_LONG_LABELS)
        posts["cat2_diagram"] = say(
            "## Category 2 diagram\n\n" + DIAGRAM)

        # Category 3: SVG inside a marked html preview fence.
        ctrl = (HERE / "control-good.svg").read_text(encoding="utf-8")
        hostile = (HERE / "hostile-script.svg").read_text(
            encoding="utf-8").replace("BEACON_PORT", str(bport))
        external = (HERE / "hostile-external.svg").read_text(
            encoding="utf-8").replace("BEACON_PORT", str(bport))
        posts["cat3_control"] = say(
            "## Category 3 control, html preview fence\n\n"
            + html_fence(ctrl, "same bytes as the Category 1 control"))
        posts["cat3_hostile"] = say(
            "## Category 3 security, html preview fence\n\n"
            + html_fence(hostile, "scripts must not run")
            + "\n\n"
            + html_fence(external, "nothing may be fetched"))

        observations["posts"] = posts

        from drive_browser import drive  # same directory
        drive(base, cid, posts, shots, observations, headed=args.headed)

    finally:
        observations["beacons"] = BEACONS
        observations["finished"] = time.strftime(
            "%Y-%m-%dT%H:%M:%SZ", time.gmtime())
        (out / "observations.json").write_text(
            json.dumps(observations, indent=2, default=str), encoding="utf-8")
        print(f"observations -> {out / 'observations.json'}")
        print(f"screenshots  -> {shots}")
        print(f"beacons fired: {len(BEACONS)}")
        for b in BEACONS:
            print("   ", b["path"])
        if not args.keep:
            shutil.rmtree(work, ignore_errors=True)
        else:
            print(f"brain kept at {work}")
    return 0


if __name__ == "__main__":
    sys.path.insert(0, str(HERE))
    raise SystemExit(main())
