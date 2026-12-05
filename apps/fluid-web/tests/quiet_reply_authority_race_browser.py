"""rev3 (batch E): on a reply, a governed grant cannot drop what the Work holds.

The real Quiet page in headless Edge against a running Mentis server (TEST by default), reading its real data; writes are
never made: every POST/PUT/PATCH/DELETE is recorded and ABORTED. `/api/continuation` -- what the replied-to Work holds
now -- is HELD (case `pending`) or answered 503 (case `failed`) while `/api/authority`, the static catalogue, settles
first: the order that let a tick send an authority holding only the new grant.

  pending -- the governed options and the Authority options are refused (disabled, with the reason) while the read is
             held; a click changes nothing. The read is released: the Work's grants show ticked and choosable; unticking
             one sends the organising set + the other grant (nothing else dropped).
  failed  -- the read fails: refused, the reason names the failure, "Read it again" reads it again (released this time)
             and the choices become available, as above.

The Work replied to must hold coordination plus at least two governed operations (`--conv`, `--post-number`; default:
demoE's Work on TEST, which holds initiate_release + submit_job). With `--dist` the page is this branch's build and
`--authority` answers `/api/authority` for a server that predates it (pre-deploy); without them nothing but the
continuation read and the writes is intercepted.

Usage: python quiet_reply_authority_race_browser.py pending|failed OUTDIR [--base URL] [--conv ID] [--participant ALIAS]
                                                    [--dist DIR --authority FILE]
"""
import argparse
import json
import os
import sys
import time
from pathlib import Path

from playwright.sync_api import sync_playwright

ap = argparse.ArgumentParser()
ap.add_argument("case", choices=["pending", "failed"])
ap.add_argument("out", type=Path)
ap.add_argument("--base", default="http://127.0.0.1:8780")
ap.add_argument("--conv", default="ent-b1f41ac0363f")
ap.add_argument("--participant", default="Caretaker")
ap.add_argument("--dist", type=Path)
ap.add_argument("--authority", type=Path)
a = ap.parse_args()
sys.stdout.reconfigure(encoding="utf-8", errors="replace")
BASE, OUT = a.base.rstrip("/"), a.out
OUT.mkdir(parents=True, exist_ok=True)
AUTH = a.authority.read_text(encoding="utf-8") if a.authority else None
TYPES = {".js": "text/javascript", ".css": "text/css", ".html": "text/html", ".json": "application/json",
         ".svg": "image/svg+xml", ".png": "image/png", ".woff2": "font/woff2", ".webp": "image/webp"}
log = {"case": a.case, "checks": [], "sends": [], "continuation": []}
held = []            # continuation routes held until released
state = {"release": False, "fail": a.case == "failed"}


def check(ok, what):
    log["checks"].append({"ok": bool(ok), "what": what})
    print(("PASS " if ok else "FAIL ") + what, flush=True)
    if not ok:
        finish()
        raise SystemExit(1)


def finish():
    for s in log["sends"]:
        try:
            s["body"] = json.loads(s["body"])
        except Exception:
            pass
    (OUT / "result.json").write_text(json.dumps(log, indent=1, ensure_ascii=False), encoding="utf-8")


def guard(route):
    r = route.request
    path = r.url.split("?")[0][len(BASE):] if r.url.startswith(BASE) else None
    if r.method not in ("GET", "HEAD"):
        log["sends"].append({"url": r.url, "method": r.method, "body": r.post_data})
        route.abort()
        return
    if path == "/api/continuation":
        if state["fail"]:
            state["fail"] = False          # the next read (Read it again) is answered
            log["continuation"].append("answered 503")
            route.fulfill(status=503, content_type="application/json", body='{"error": "held by the check: unavailable"}')
            return
        if not state["release"]:
            log["continuation"].append("held")
            held.append(route)
            return
        log["continuation"].append("passed")
        route.continue_()
        return
    if path == "/api/authority" and AUTH:
        route.fulfill(status=200, content_type="application/json", body=AUTH)
        return
    if a.dist and path is not None:
        if r.resource_type == "document":
            route.fulfill(status=200, content_type="text/html", body=(a.dist / "index.html").read_text(encoding="utf-8"))
            return
        if path.startswith("/assets/") and (a.dist / path.lstrip("/")).exists():
            f = a.dist / path.lstrip("/")
            route.fulfill(status=200, content_type=TYPES.get(f.suffix, "application/octet-stream"), body=f.read_bytes())
            return
    route.continue_()


def release(p):
    state["release"] = True
    while held:
        held.pop().continue_()
    p.wait_for_timeout(2500)


with sync_playwright() as pw:
    b = pw.chromium.launch(channel="msedge", headless=True)
    p = b.new_page(viewport={"width": 1500, "height": 1100})
    p.route("**/*", guard)
    p.goto(f"{BASE}/?c={a.conv}", wait_until="domcontentloaded")
    p.wait_for_timeout(9000)
    p.get_by_role("button", name="Reply", exact=True).first.click()
    p.wait_for_timeout(1500)
    box = p.locator("textarea:visible").last
    box.click()
    box.press_sequentially("@" + a.participant[:-2], delay=60)
    p.wait_for_timeout(2000)
    p.get_by_text("@" + a.participant, exact=True).first.click()
    p.wait_for_timeout(1500)
    p.locator(".fc-pill-open").first.click()
    p.wait_for_selector(".fc-ops", timeout=15000)
    p.wait_for_timeout(2500)          # the catalogue settles; the continuation read is held or failed

    def row(key):
        return p.locator(f".fc-ops-row[data-row={key}]")

    def open_row(key):
        row(key).click()
        p.wait_for_selector(".fc-ops-fly", timeout=15000)
        p.wait_for_timeout(800)

    opts = p.locator(".fc-ops-fly .fc-ops-o")
    check(log["continuation"], "the continuation read was made: " + ", ".join(log["continuation"]))
    open_row("governed")
    p.screenshot(path=str(OUT / "1-governed-unsettled.png"))
    n = opts.count()
    check(n >= 2, f"the governed catalogue settled: {n} operations offered")
    check(all(opts.nth(i).is_disabled() for i in range(n)), "every governed option is refused while what the Work holds is not settled")
    words = p.locator(".fc-ops-fly").inner_text()
    check(("Reading what the work" in words) if a.case == "pending" else ("Could not read" in words and "unavailable" in words),
          "the fly says why: " + words.split("\n")[-3:].__repr__())
    before = row("governed").inner_text()
    opts.first.click(force=True)       # the click rev3's probe made: nothing changes
    p.wait_for_timeout(600)
    check(row("governed").inner_text() == before and p.locator(".fc-ops-fly [aria-checked=true]").count() == 0,
          "a forced click on a refused grant changes nothing: " + before.replace("\n", " | "))
    open_row("authority")
    check(all(opts.nth(i).is_disabled() for i in range(opts.count())), "the Authority choices are refused too")
    p.screenshot(path=str(OUT / "2-authority-unsettled.png"))

    if a.case == "pending":
        release(p)
    else:
        state["release"] = True
        open_row("governed")
        p.get_by_role("button", name="Read it again").click()
        p.wait_for_timeout(3000)
        open_row("authority")          # away, so the governed row opens afresh below
    open_row("governed")
    p.screenshot(path=str(OUT / "3-governed-settled.png"))
    ticked = p.locator(".fc-ops-fly [aria-checked=true]").all_inner_texts()
    check(len(ticked) >= 2 and not opts.first.is_disabled(), f"settled: the Work's grants are shown held and choosable ({len(ticked)} ticked)")
    check("has it" in row("governed").inner_text(), "the row says it is what the Work has: " + row("governed").inner_text().replace("\n", " | "))
    first = opts.first.locator(".fc-ops-on").inner_text()
    opts.first.click()                 # revoke one; the rest must stay
    p.wait_for_timeout(800)
    p.screenshot(path=str(OUT / "4-revoked-one.png"))
    p.keyboard.press("Escape")
    p.wait_for_timeout(500)
    p.keyboard.press("Escape")
    p.wait_for_timeout(500)
    box = p.locator("textarea:visible").last
    box.press("End")
    box.press_sequentially(" rev3 race check (aborted: nothing is written)", delay=5)
    box.press("Control+Enter")
    p.wait_for_timeout(4000)
    if not log["sends"]:
        asks = p.locator("button:visible").filter(has_text="Ask")
        if asks.count():
            asks.last.click()
            p.wait_for_timeout(4000)
    p.screenshot(path=str(OUT / "5-after-send.png"))
    b.close()

posts = [s for s in log["sends"] if json.loads(s["body"] or "{}").get("dispatch")]
check(len(posts) == 1, f"exactly one write was attempted (aborted): {len(log['sends'])} sends")
spec = json.loads(posts[0]["body"])["dispatch"][0]
auth = spec.get("authority") or []
log["authority_sent"] = auth
check("coordinate" in auth and "respond" in auth, f"coordination kept: {auth}")
check(len([x for x in auth if x in ("initiate_release", "submit_job")]) == len(ticked) - 1,
      f"only the one unticked ({first}) was taken back: {auth}")
finish()
print("quiet_reply_authority_race_browser: ok", flush=True)
