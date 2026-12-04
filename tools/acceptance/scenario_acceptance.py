"""Scenario acceptance on TEST with REAL runtimes: capabilities exercised together, the way the owner uses them.

    python -I tools/acceptance/scenario_acceptance.py [--only R1,R3,...] [--out DIR] [--base http://127.0.0.1:8780]

What it is not: the npaccept kit (tools/acceptance/ui_acceptance.py) drives a scratch installation with an offline
stand-in runtime. This drives the persistent TEST server (default :8780, refuses :8760) with the runtimes TEST has
(claude, codex), through the owner's HTTP/UI surface, a hand-started CLI session over the MCP bridge, and Quiet in a browser.
It reads TEST's Brain only through the HTTP API and `file:...?mode=ro` for the record's acts. Every scenario works in its
own Conversation named `accept6-<scenario>-<stamp>`; nothing else in TEST's Brain is written. Prompts are read-only
(nothing destructive is asked of any runtime).

Scenarios (each prints PASS/FAIL with the step that failed; evidence in --out):
  R1  research: an attached picture, an uncertainty statement, a generated SVG artifact, rendered in Quiet
  R3  long-running: owner stops a real run mid-work, the Conversation continues on a different runtime
  R5  knowledge: a new Conversation's agent finds a decision recorded in an earlier Conversation
  R6  CLI/UI continuity: the owner asks in Quiet, a hand-started CLI session carries the Work, Quiet shows the result
(R2 build+review and R4 distributed are separate: see accept6-STATUS.)

Exit 0: every scenario that ran passed. 1: a scenario failed. 2: the run itself broke.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sqlite3
import subprocess
import sys
import time
import urllib.error
import urllib.request
import uuid
from pathlib import Path

OWNER = "ent-5936369158a8"   # TEST's owner participant (@brian)
HUEY = "ent-989d9fd9758e"    # claude by default
DEWEY = "ent-cc41ec56c16b"   # claude by default; the scenarios name a runtime in the dispatch
DB = "file:C:/Work/Mentis-env/test/brain/corpus.db?mode=ro"
STAMP = time.strftime("%Y%m%d-%H%M%S")


class Fail(Exception):
    pass


class Test:
    def __init__(self, base: str, out: Path) -> None:
        if ":8760" in base:
            raise SystemExit("refusing DAY-TO-DAY")
        self.base, self.out = base.rstrip("/"), out
        out.mkdir(parents=True, exist_ok=True)
        self.log: list[str] = []

    # -- HTTP --------------------------------------------------------------
    def call(self, method, path, body=None, raw=None, headers=None, tries=3):
        data = raw if raw is not None else (None if body is None else json.dumps(body).encode())
        h = {"X-Mentis-Client": "1", "Origin": self.base, "Content-Type": "application/json"}
        h.update(headers or {})
        for attempt in range(tries):
            req = urllib.request.Request(self.base + path, data=data, method=method, headers=h)
            try:
                with urllib.request.urlopen(req, timeout=120) as r:
                    payload = r.read()
                    try:
                        return r.status, json.loads(payload or b"null")
                    except ValueError:
                        return r.status, payload
            except urllib.error.HTTPError as e:
                payload = e.read()
                if e.code in (502, 503) and attempt + 1 < tries:  # a server still building its first view
                    time.sleep(10)
                    continue
                try:
                    return e.code, json.loads(payload)
                except ValueError:
                    return e.code, payload.decode(errors="replace")
            except urllib.error.URLError as e:
                if attempt + 1 == tries:
                    raise Fail(f"TEST is not answering ({path}): {e}")
                time.sleep(15)
        raise Fail("unreachable")

    def need(self, method, path, body=None, **kw):
        status, got = self.call(method, path, body, **kw)
        if status >= 300:
            raise Fail(f"{method} {path} -> {status}: {str(got)[:300]}")
        return got

    # -- the record, read-only ----------------------------------------------
    def acts(self, request: str) -> list[dict]:
        db = sqlite3.connect(DB, uri=True)
        try:
            rows = db.execute(
                """SELECT seq, id, act, actor, at, detail, because FROM operational
                   WHERE id = ? OR caused_by = ? OR caused_by IN
                     (SELECT id FROM operational WHERE caused_by = ? AND act = 'execution-started')
                   ORDER BY seq""", (request, request, request)).fetchall()
        finally:
            db.close()
        return [dict(seq=r[0], id=r[1], act=r[2], actor=r[3], at=r[4], detail=json.loads(r[5] or "{}"), because=r[6])
                for r in rows]

    def wait_acts(self, request: str, until: set[str], seconds: int) -> list[dict]:
        deadline = time.monotonic() + seconds
        while True:
            seen = self.acts(request)
            if {a["act"] for a in seen} & until:
                return seen
            if time.monotonic() > deadline:
                raise Fail(f"{request}: none of {sorted(until)} within {seconds}s; saw "
                           f"{[a['act'] for a in seen]}")
            time.sleep(3)

    # -- Conversations --------------------------------------------------------
    def conversation(self, scenario: str) -> str:
        made = self.need("POST", "/api/conversations", {"name": f"accept6-{scenario}-{STAMP}", "author": OWNER})
        return made["conversation"]

    def ask(self, conversation: str, participant: str, text: str, runtime: str | None, **spec):
        body = {"author": OWNER, "text": text, "parts": [{"type": "text", "text": text}],
                "addressed_to": [participant], "action": "ask-participant", "op": "accept6:" + uuid.uuid4().hex,
                "dispatch": [{"participant": participant, "runtime": runtime, "node": None, "model": None,
                              "effort": None, "persona": None, "new_instance": False, "coordinate": False, **spec}]}
        got = self.need("POST", f"/api/conversations/{conversation}/turns", body)
        exps = got.get("expectations") or []
        if not exps:
            raise Fail(f"asking {participant} made no expectation: {str(got)[:300]}")
        return exps[0] if isinstance(exps[0], str) else exps[0]["id"], got

    def turns(self, conversation: str) -> list[dict]:
        return self.need("GET", f"/api/conversations/{conversation}")["turns"]

    def said_since(self, conversation: str, after: int) -> str:
        """What agents said after turn `after`: turns by others, and the replies to the owner's turns (stored apart)."""
        out = []
        for t in self.turns(conversation):
            for rid in t.get("replies") or []:
                reply = self.need("GET", f"/api/turns/{rid}")
                if reply["number"] > after:
                    out.extend(p.get("text", "") for p in reply["parts"] if p.get("type") == "text")
            if t["number"] > after and t.get("author") != OWNER:
                out.extend(p.get("text", "") for p in t["parts"] if p.get("type") == "text")
        return "\n".join(out)

    def made_parts(self, conversation: str, after: int) -> list[dict]:
        """Non-text parts (artifacts) in what agents said after turn `after`."""
        out = []
        for t in self.turns(conversation):
            for rid in t.get("replies") or []:
                reply = self.need("GET", f"/api/turns/{rid}")
                if reply["number"] > after:
                    out.extend(p for p in reply["parts"] if p.get("type") != "text")
        return out

    def finish(self, request: str, seconds: int) -> list[dict]:
        """Wait for a run's end; a run that failed to deliver is the scenario's failure, with the record's own cause."""
        seen = self.wait_acts(request, {"result-returned", "expectation-met", "execution-failed", "delivery-failed"}, seconds)
        failed = [a for a in seen if a["act"] in ("execution-failed", "delivery-failed")]
        if failed and not any(a["act"] in ("result-returned", "expectation-met") for a in seen):
            d = failed[-1]["detail"]
            raise Fail(f"the run ({request}) on node {self.where_run(seen)} did not complete: "
                       f"{str(d.get('error') or failed[-1]['because'])[:300]}")
        return seen

    def where_run(self, acts: list[dict]) -> str:
        nodes = {f'{a["detail"].get("selected_runtime")}@{a["detail"].get("node") or "local"}'
                 for a in acts if a["act"] == "execution-started"}
        return ",".join(sorted(nodes))

    def save(self, name: str, data) -> None:
        (self.out / name).write_text(json.dumps(data, indent=1, default=str) if not isinstance(data, str) else data,
                                     encoding="utf-8")


def ended_cleanly(seen: list[dict]) -> bool:
    return any(a["act"] in ("result-returned", "expectation-met", "outcome-claimed") for a in seen)


def last_turn_number(t: Test, conversation: str) -> int:
    turns = t.turns(conversation)
    return max((x["number"] for x in turns), default=0)


# ---------------------------------------------------------------------------- R5: knowledge
def r5(t: Test) -> str:
    code = "VIOLET-QUAY-" + uuid.uuid4().hex[:4].upper()
    a = t.conversation("R5-earlier")
    note = (f"Decision (accept6 R5 {STAMP}): the heron survey of {STAMP} will use a 500 m transect, counted at dawn, and its "
            f"reference code is {code}. Lesson: counts taken after 09:00 undercount cormorants.")
    t.need("POST", "/fluid/api/posts", {"conversation": a, "author": OWNER, "text": note,
                                        "parts": [{"type": "text", "text": note}], "action": "record-only",
                                        "op": "accept6:" + uuid.uuid4().hex})
    b = t.conversation("R5-later")
    question = (f"Earlier, in another Conversation, we decided how the heron survey of {STAMP} (accept6 R5) is counted. Use your Mentis tools "
                "(find / recall / history) to look it up. Reply with the transect length, the time of day, the "
                "reference code, and the lesson about cormorants. If you cannot find it, say so; do not guess. "
                "Do not modify anything.")
    before = last_turn_number(t, b)
    request, _ = t.ask(b, HUEY, question, "claude")
    seen = t.finish(request, 420)
    t.save("R5-acts.json", seen)
    reply = t.said_since(b, before)
    t.save("R5-reply.txt", reply)
    if code not in reply:
        raise Fail(f"the agent's answer does not carry the earlier Conversation's reference code {code}: {reply[:400]!r}")
    missing = [w for w in ("500", "dawn", "cormorant") if w not in reply.lower()]
    if missing:
        raise Fail(f"the answer lacks {missing}: {reply[:400]!r}")
    return f"found {code} from conversation {a} in {b} (run on node {t.where_run(seen)})"


# ---------------------------------------------------------------------------- R3: interrupt + reassign
def r3(t: Test) -> str:
    code = "TEAL-HERON-" + uuid.uuid4().hex[:3].upper()
    c = t.conversation("R3")
    task = (f"Write a field guide to the great blue heron in 12 numbered sections. Begin the first line with the "
            f"exact codeword {code}. Write section by section, thoroughly (about 150 words each), in your reply. "
            f"Do not modify any files.")
    before = last_turn_number(t, c)
    request, _ = t.ask(c, HUEY, task, "claude")
    seen = t.wait_acts(request, {"execution-started"}, 120)
    time.sleep(25)  # let it work
    status, stopped = t.call("POST", f"/api/work/{request}/stop",
                             {"why": "accept6 R3: the owner interrupts", "because": "accept6 R3"})
    t.save("R3-stop.json", {"status": status, "body": stopped})
    if status >= 300:
        raise Fail(f"the owner's stop was refused: {status} {str(stopped)[:300]}")
    time.sleep(8)
    seen = t.acts(request)
    t.save("R3-acts-1.json", seen)
    names = [a["act"] for a in seen]
    if ended_cleanly(seen) and "owner-stopped" not in " ".join(names) and not any("stop" in n for n in names):
        # the run finished before the stop reached it: not an interruption; retry would hide it
        raise Fail(f"the run ended on its own before the owner's stop (acts: {names})")
    follow = (f"The earlier run was interrupted by the owner. Read this Conversation and the Work record to see what "
              f"was done, then continue: reply with the codeword that the first line began with, and say which "
              f"section number was reached (or that none was). Do not modify any files.")
    mid = last_turn_number(t, c)
    request2, _ = t.ask(c, DEWEY, follow, "codex")
    seen2 = t.finish(request2, 420)
    t.save("R3-acts-2.json", seen2)
    reply = t.said_since(c, mid)
    t.save("R3-reply2.txt", reply)
    runtimes = t.where_run(seen2)
    if code not in reply:
        raise Fail(f"the continuation on a different runtime ({runtimes}) does not carry the first run's codeword {code}: {reply[:400]!r}")
    return (f"stopped {request} ({t.where_run(seen)}), continued as {request2} ({t.where_run(seen2)}) with {code}")


# ---------------------------------------------------------------------------- R1: research + picture + SVG
def r1(t: Test) -> str:
    from playwright.sync_api import sync_playwright, expect
    holder: dict = {}
    try:
        return _r1(t, holder)
    except Exception as e:  # noqa: BLE001 -- keep what the page showed
        if holder.get("page"):
            try:
                holder["page"].screenshot(path=str(t.out / "R1-failed.png"), full_page=True)
            except Exception:  # noqa: BLE001
                pass
        if isinstance(e, Fail):
            raise
        raise Fail(f"{holder.get('step', {}).get('at')}: {type(e).__name__}: {str(e)[:300]}")


def _r1(t: Test, holder: dict) -> str:
    from playwright.sync_api import sync_playwright, expect
    c = t.conversation("R1")
    step = holder["step"] = {"at": "start"}
    with sync_playwright() as p:
        browser = p.chromium.launch()
        context = browser.new_context(viewport={"width": 1500, "height": 950}, accept_downloads=True)
        page = context.new_page()
        page.set_default_timeout(30000)
        holder["page"] = page
        # a picture with facts to read: drawn by the browser itself
        shot = browser.new_page(viewport={"width": 520, "height": 220})
        shot.set_content("<body style='margin:0;font:28px sans-serif;background:#fff'><div style='padding:20px'>"
                         "<b>Estuary count, 2026-11-02</b><br>Herons: 14<br>Egrets: 9<br>Cormorants: (smudged)</div></body>")
        png = shot.screenshot()
        shot.close()
        # the owner attaches the picture in Quiet's composer and posts it (as the npaccept `attachment` flow does)
        page.goto(f"{t.base}/?c={c}")
        expect(page.get_by_role("toolbar", name="Mentis")).to_be_visible()
        page.wait_for_timeout(2000)
        page.get_by_role("textbox", name="write a post").click()
        step["at"] = "attach"
        with page.expect_file_chooser() as chooser:
            page.get_by_role("button", name="attach").click()
        with page.expect_response(lambda r: r.request.method == "POST" and "/api/artifacts" in r.url) as held:
            chooser.value.set_files(files=[{"name": "estuary-count.png", "mimeType": "image/png", "buffer": png}])
        if held.value.status >= 300:
            raise Fail(f"Quiet refused the picture: {held.value.status}")
        expect(page.get_by_role("group", name="1 attached")).to_be_visible()
        step["at"] = "post the picture"
        page.get_by_role("textbox", name="write a post").click()
        page.keyboard.type("the estuary count sheet, for the research question that follows")
        page.screenshot(path=str(t.out / "R1-before-send.png"))
        seen_posts: list[str] = []
        page.on("response", lambda r: seen_posts.append(f"{r.request.method} {r.url[len(t.base):]} {r.status}")
                if r.request.method == "POST" else None)
        page.keyboard.press("Enter")
        page.wait_for_timeout(8000)
        page.screenshot(path=str(t.out / "R1-after-send.png"))
        t.save("R1-posts.txt", "\n".join(seen_posts))
        if not any("/posts" in x and x.endswith(("200", "201")) for x in seen_posts):
            raise Fail(f"the owner's post with the picture went nowhere; POSTs seen: {seen_posts}")
        before = last_turn_number(t, c)
        text = ("Look at the picture attached to the owner's post above in this Conversation. (1) Tell me the counts "
                "you can actually read and say plainly which figure you cannot read and therefore are uncertain "
                "about; do not guess it. (2) Make a small bar chart of the counts you CAN read as an SVG file and "
                "return it as an artifact with your Mentis tool `return_artifact` (mime image/svg+xml), then say you "
                "did. Do not modify any files.")
        request, _ = t.ask(c, HUEY, text, "claude")
        seen = t.finish(request, 480)
        t.save("R1-acts.json", seen)
        reply = t.said_since(c, before)
        t.save("R1-reply.txt", reply)
        low = reply.lower()
        if "14" not in reply or "9" not in reply:
            raise Fail(f"the reply does not read the picture's counts (14 herons, 9 egrets): {reply[:400]!r}")
        if not re.search(r"uncertain|cannot read|can't read|unable to read|not legible|illegible|smudge", low):
            raise Fail(f"the reply states no uncertainty about the smudged figure: {reply[:400]!r}")
        made = t.made_parts(c, before)
        t.save("R1-made-parts.json", made)
        where = t.where_run(seen)
        if not made:
            raise Fail(f"the run (on node {where}) returned no generated artifact: its return_artifact failed. "
                       f"Reply: {reply[-500:]!r}")
        page.goto(f"{t.base}/?c={c}")
        expect(page.get_by_role("toolbar", name="Mentis")).to_be_visible()
        page.wait_for_timeout(4000)
        page.screenshot(path=str(t.out / "R1-quiet.png"), full_page=True)
        art = page.locator("article img, article svg, article [data-artifact], article iframe").filter(visible=True)
        shown = art.count()
        t.save("R1-render.txt", f"visible picture/svg/artifact elements in the Conversation: {shown}")
        # the owner's own picture is one img; the generated chart must be another
        imgs = page.locator("article img").filter(visible=True).count()
        links = page.locator("article a[href*='/api/artifacts/']").count()
        context.close()
        browser.close()
        if imgs + links < 2:
            raise Fail(f"the generated SVG artifact is not shown in Quiet (visible images {imgs}, artifact links {links}); "
                       "see R1-quiet.png (expected until quietfix's SVG delivery is on TEST)")
    return f"picture read, uncertainty stated, SVG artifact shown in Quiet (run on node {where})"


# ---------------------------------------------------------------------------- R6: CLI + UI continuity
def r6(t: Test) -> str:
    bridge = Path(r"C:\Work\Mentis-workspace\day-to-day\cliconv\tools\mcp_bridge.py")
    c = t.conversation("R6")
    text = ("accept6 R6: owner request from Quiet. Whoever carries this: find the one-line fact below by reading this "
            "Conversation, and report it: the survey boat is called MARGIN-OTTER-" + STAMP[-4:])
    t.need("POST", "/fluid/api/posts", {"conversation": c, "author": OWNER, "text": text,
                                         "parts": [{"type": "text", "text": text}], "action": "record-only",
                                         "op": "accept6:" + uuid.uuid4().hex})
    outbox = t.out / "R6-outbox"
    cmd = [sys.executable, "-I", str(bridge), "--session", "claude", "--server", t.base,
           "--brain", r"C:\Work\Mentis-env\test\brain", "--outbox", str(outbox), "--participant", "@accept6-cli"]
    err = open(t.out / "R6-bridge.err", "w")
    p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=err, text=True, encoding="utf-8")
    n = 0
    log = open(t.out / "R6-transcript.jsonl", "w", encoding="utf-8")

    def rpc(method, params=None, notify=False):
        nonlocal n
        msg = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        if not notify:
            n += 1
            msg["id"] = n
        p.stdin.write(json.dumps(msg) + "\n")
        p.stdin.flush()
        if notify:
            return None
        while True:
            line = p.stdout.readline()
            if not line:
                raise Fail("the CLI bridge closed")
            got = json.loads(line)
            if got.get("id") == n:
                log.write(json.dumps({"sent": msg, "got": got}) + "\n")
                log.flush()
                return got

    def tool(name, args):
        got = rpc("tools/call", {"name": name, "arguments": args})
        res = got.get("result") or {}
        out = "".join(x.get("text", "") for x in res.get("content", []) if x.get("type") == "text")
        try:
            return json.loads(out)
        except ValueError:
            return {"_text": out, "_error": got.get("error")}

    try:
        rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "accept6", "version": "1"}})
        rpc("notifications/initialized", notify=True)
        req = tool("record_request", {"conversation": c, "text": "Carry the owner's request in this Conversation: report the survey boat's name."})
        expectation = req.get("expectation")
        if not expectation:
            raise Fail(f"the CLI session could not record the request in the owner's Conversation: {str(req)[:300]}")
        brief = tool("brief", {"conversation": c, "expectation": expectation})
        saw_boat = "MARGIN-OTTER-" + STAMP[-4:] in json.dumps(brief) or "MARGIN-OTTER" in json.dumps(
            tool("history", {"conversation": c}))
        outcome = tool("record_outcome", {"expectation": expectation, "result": "done",
                                         "outcome": "The survey boat is called MARGIN-OTTER-" + STAMP[-4:] + "."})
        t.save("R6-calls.json", {"request": req, "outcome": outcome, "saw_boat": saw_boat})
    finally:
        try:
            p.stdin.close()
            p.wait(timeout=30)
        except Exception:  # noqa: BLE001
            p.kill()
    shown = t.said_since(c, 0)
    if "The survey boat is called MARGIN-OTTER-" + STAMP[-4:] not in shown:
        raise Fail(f"the CLI session's outcome is not in the Conversation the owner reads: {shown[:300]!r}; outcome call: {str(outcome)[:200]}")
    # the owner sees it in Quiet
    from playwright.sync_api import sync_playwright, expect
    with sync_playwright() as pw:
        browser = pw.chromium.launch()
        page = browser.new_page(viewport={"width": 1500, "height": 950})
        page.goto(f"{t.base}/?c={c}")
        expect(page.get_by_role("toolbar", name="Mentis")).to_be_visible()
        page.wait_for_timeout(3000)
        page.screenshot(path=str(t.out / "R6-quiet.png"), full_page=True)
        words = page.get_by_role("article").filter(has_text="is called MARGIN-OTTER").count()
        browser.close()
    if not words:
        raise Fail("Quiet does not show the CLI session's answer in the Conversation (see R6-quiet.png)")
    return f"CLI session carried the Work in {c}; Quiet shows its answer"


SCENARIOS = {"R1": r1, "R3": r3, "R5": r5, "R6": r6}


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--only", default="")
    ap.add_argument("--out", default=str(Path("accept6-evidence") / f"run-{STAMP}"))
    ap.add_argument("--base", default="http://127.0.0.1:8780")
    a = ap.parse_args()
    wanted = [s for s in (a.only.split(",") if a.only else SCENARIOS) if s]
    t = Test(a.base, Path(a.out))
    release = t.need("GET", "/api/server")["code"]["commit"]
    rows, bad = [], False
    for name in wanted:
        began = time.monotonic()
        try:
            note = SCENARIOS[name](t)
            rows.append((name, "PASS", note, time.monotonic() - began))
        except Fail as f:
            rows.append((name, "FAIL", str(f), time.monotonic() - began))
            bad = True
        except Exception as e:  # noqa: BLE001
            rows.append((name, "ERROR", f"{type(e).__name__}: {e}", time.monotonic() - began))
            bad = True
        print(f"{rows[-1][0]} {rows[-1][1]} ({rows[-1][3]:.0f}s) {rows[-1][2]}", flush=True)
    report = [f"# scenario acceptance on TEST {a.base} at {release[:12]} ({STAMP})", "",
              "| scenario | result | seconds | note |", "|---|---|---|---|"]
    report += [f"| {n} | {r} | {s:.0f} | {note.replace('|', '/')[:500]} |" for n, r, note, s in rows]
    (t.out / "report.md").write_text("\n".join(report) + "\n", encoding="utf-8")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
