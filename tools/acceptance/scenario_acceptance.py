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
  R2  development: claude fixes a fixture repository and commits, delegates a review to codex, the verdict reaches the owner
  R7  a returned SVG drawing is served as a sandboxed image and drawn in Quiet
R4  distributed: claude writes a file on a linked Windows node, codex reads it back there

Exit 0: every scenario that ran passed. 1: a scenario failed. 2: the run itself broke.
"""
from __future__ import annotations

import argparse
import contextlib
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
ENV = Path(r"C:\Work\Mentis-env\test")  # the environment behind --base: its Brain (read only) and run workspace
BRIDGE = Path(__file__).resolve().parents[1] / "mcp_bridge.py"
STAMP = time.strftime("%Y%m%d-%H%M%S")


class Fail(Exception):
    pass


class Test:
    def __init__(self, base: str, out: Path, env: Path = ENV) -> None:
        if ":8760" in base:
            raise SystemExit("refusing DAY-TO-DAY")
        self.base, self.out, self.env = base.rstrip("/"), out, env
        self.made: list[str] = []  # Conversations this run opened: intake may start runs in them too
        self.asked: list[str] = []  # requests this run dispatched: none is left waiting behind it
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
        db = sqlite3.connect(f"file:{(self.env / 'brain' / 'corpus.db').as_posix()}?mode=ro", uri=True)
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

    def no_permission_question(self, request: str, seen: list[dict] | None = None) -> None:
        """A run that stops to ask the owner's permission fails its scenario at once (and is stopped after it)."""
        seen = self.acts(request) if seen is None else seen
        asked = [a for a in seen if a["act"] == "decision-form" and a["detail"].get("permission")]
        if asked:
            op = asked[-1]["detail"].get("operation") or {}
            raise Fail(f"{request}: the run stopped to ask the owner's permission, which no scenario here should "
                       f"need: {op.get('summary')} ({str(op.get('command'))[:160]})")

    def wait_acts(self, request: str, until: set[str], seconds: int) -> list[dict]:
        deadline = time.monotonic() + seconds
        while True:
            seen = self.acts(request)
            if {a["act"] for a in seen} & until:
                return seen
            self.no_permission_question(request, seen)
            if time.monotonic() > deadline:
                raise Fail(f"{request}: none of {sorted(until)} within {seconds}s; saw "
                           f"{[a['act'] for a in seen]}")
            time.sleep(3)

    # -- Conversations --------------------------------------------------------
    def conversation(self, scenario: str) -> str:
        made = self.need("POST", "/api/conversations", {"name": f"accept6-{scenario}-{STAMP}", "author": OWNER})
        self.made.append(made["conversation"])
        return made["conversation"]

    def ask(self, conversation: str, participant: str, text: str, runtime: str | None, **spec):
        body = {"author": OWNER, "text": text, "parts": [{"type": "text", "text": text}],
                "addressed_to": [participant], "action": "ask-participant", "op": "accept6:" + uuid.uuid4().hex,
                "dispatch": [{"participant": participant, "runtime": runtime, "node": None, "model": None,
                              "effort": None, "persona": None, "new_instance": False, "coordinate": False, **spec}]}
        got = self.need("POST", f"/api/conversations/{conversation}/turns", body)
        self.save(f"ask-{conversation}-{len(self.asked)}.json", got)
        exps = got.get("expectations") or []
        if not exps:
            raise Fail(f"asking {participant} made no expectation: {str(got)[:300]}")
        request = exps[0] if isinstance(exps[0], str) else exps[0]["id"]
        self.asked.append(request)
        return request, got

    def open_decisions(self) -> list[str]:
        """Decisions asked in this run's Conversations that nobody has answered (a stop does not close one whose run
        has already ended): they stand in the owner's Needs You until answered."""
        db = sqlite3.connect(f"file:{(self.env / 'brain' / 'corpus.db').as_posix()}?mode=ro", uri=True)
        try:
            out = []
            for conversation in self.made:
                for (ref, detail) in db.execute(
                        "SELECT id, detail FROM operational WHERE act = 'expectation-recorded' AND conversation = ?",
                        (conversation,)).fetchall():
                    if json.loads(detail or "{}").get("expects") == "decision" and not db.execute(
                            "SELECT 1 FROM operational WHERE caused_by = ? AND act IN ('decision-answered', 'expectation-met')",
                            (ref,)).fetchone():
                        out.append(f"{ref} in {conversation}")
            return out
        finally:
            db.close()

    def withdraw(self, expectation: str, conversation: str) -> int:
        """Withdraw a question this run's work left unanswered: the reply answers the Turn that asked it, which the
        server names when a withdrawal replies to none."""
        words = "accept6: the scenario ended; withdrawing this question."
        body = {"author": OWNER, "text": words, "parts": [{"type": "text", "text": words}], "addressed_to": [],
                "action": "record-only", "dispatch": [], "replies_to": None,
                "chose": {"expectation": expectation, "withdraw": True},
                "because": f"withdrawing expectation {expectation}"}
        path = f"/api/conversations/{conversation}/turns"
        status, got = self.call("POST", path, {**body, "op": "accept6:" + uuid.uuid4().hex})
        if status == 422 and isinstance(got, dict) and got.get("asked_in"):
            status, got = self.call("POST", path, {**body, "replies_to": got["asked_in"],
                                                  "op": "accept6:" + uuid.uuid4().hex})
        return status

    def leave_nothing_waiting(self) -> list[str]:
        """Withdraw what this run's work asked and stop what it asked for and did not see end: an unanswered question
        blocks deploys and stands in the owner's Needs You."""
        stopped = []
        for conversation in self.made:
            self.conversation_runs(conversation)  # adds what intake or a delegation started there
        withdrawn = False
        for decision in self.open_decisions():
            expectation, conversation = decision.split(" in ")
            stopped.append(f"withdrew {decision} -> {self.withdraw(expectation, conversation)}")
            withdrawn = True
        for request in self.asked:
            seen = [a["act"] for a in self.acts(request)]
            ended = {"result-returned", "expectation-met", "execution-failed", "delivery-failed", "execution-stop-asked"}
            if withdrawn or not ended & set(seen):  # a withdrawal resumes the work that asked
                status, _ = self.call("POST", f"/api/work/{request}/stop",
                                      {"why": "accept6: the scenario ended", "because": "accept6 cleanup"})
                stopped.append(f"{request} -> {status}")
        stopped += [f"UNANSWERED DECISION, answer it in Quiet: {d}" for d in self.open_decisions()]
        self.asked.clear()
        self.made.clear()
        return stopped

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
        """Artifacts in what agents said after turn `after`: non-text parts, and files a reply was returned with."""
        out = []
        for t in self.turns(conversation):
            for rid in t.get("replies") or []:
                reply = self.need("GET", f"/api/turns/{rid}")
                if reply["number"] > after:
                    out.extend(p for p in reply["parts"] if p.get("type") != "text")
                    out.extend(reply.get("returned_with") or [])
        return out

    def conversation_runs(self, conversation: str) -> list[dict]:
        """Every run started for work of this Conversation, delegated ones included, from the record."""
        db = sqlite3.connect(f"file:{(self.env / 'brain' / 'corpus.db').as_posix()}?mode=ro", uri=True)
        try:
            starts = db.execute(
                """SELECT id, caused_by, at, detail FROM operational WHERE act = 'execution-started'
                   AND conversation = ? ORDER BY seq""", (conversation,)).fetchall()
            out = []
            for start, request, at, detail in starts:
                ended = db.execute(
                    """SELECT 1 FROM operational WHERE caused_by IN (?, ?) AND act IN
                       ('result-returned', 'expectation-met', 'execution-failed', 'delivery-failed')
                       AND at >= ?""", (start, request, at)).fetchone()
                out.append(dict(start=start, request=request, started=at,
                                runtime=json.loads(detail or "{}").get("selected_runtime"), ended=bool(ended)))
                if request not in self.asked:
                    self.asked.append(request)
            return out
        finally:
            db.close()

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


def open_folds_and_look(page) -> None:
    """Open the replies and scroll to each picture, as a reader would: Quiet loads a picture only once it is near
    the screen, so one further down has no size until then."""
    for fold in page.locator(".q2-fold-toggle").filter(visible=True).all()[:4]:
        fold.click()
    page.wait_for_timeout(3000)
    for picture in page.locator("img").all()[:60]:
        with contextlib.suppress(Exception):  # redrawn or hidden since it was listed
            picture.scroll_into_view_if_needed(timeout=2000)
            page.wait_for_timeout(200)
    page.wait_for_timeout(2000)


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
        # only the asked request's own reply and files count: whoever else the posts reached may answer too
        reply = "\n".join(a["detail"].get("collected_text") or "" for a in seen if a["act"] == "result-returned")
        t.save("R1-reply.txt", reply)
        t.save("R1-all-said.txt", t.said_since(c, before))
        low = reply.lower()
        if "14" not in reply or "9" not in reply:
            raise Fail(f"the reply does not read the picture's counts (14 herons, 9 egrets): {reply[:400]!r}")
        if not re.search(r"uncertain|cannot read|can't read|unable to read|not legible|illegible|smudge", low):
            raise Fail(f"the reply states no uncertainty about the smudged figure: {reply[:400]!r}")
        every = t.made_parts(c, before)
        t.save("R1-made-parts.json", every)
        own = {a["detail"].get("digest") for a in seen if a["act"] == "artifact-returned"}
        made = [m for m in every if m.get("digest") in own]
        where = t.where_run(seen)
        if not made:
            raise Fail(f"the run (on node {where}) returned no generated artifact: its return_artifact failed. "
                       f"Reply: {reply[-500:]!r}")
        page.goto(f"{t.base}/?c={c}")
        expect(page.get_by_role("toolbar", name="Mentis")).to_be_visible()
        page.wait_for_timeout(4000)
        open_folds_and_look(page)
        # the generated chart itself must be drawn: by its reference, or (drawn from a fetched blob) by the reply's
        # alternative text for it; the owner's own picture and the avatars do not count
        refs = [m["ref"] for m in made if m.get("ref")]
        alts = [a for ref in refs for a in re.findall(r"!\[([^\]]+)\]\(" + re.escape(ref) + r"\)", reply)]
        alts += [m["name"] for m in made if m.get("name")]
        # a name another run's file also carries cannot tell the two charts apart: then only the reference does
        theirs = {m.get("name") for m in every if m.get("digest") not in own}
        alts = [a for a in alts if a not in theirs]
        drawn = page.eval_on_selector_all(
            "img", "(els, want) => els.filter(e => want.refs.some(r => (e.getAttribute('src') || '').includes(r)) "
                   "|| want.alts.includes(e.alt)).map(e => ({alt: e.alt, src: (e.getAttribute('src') || '').slice(0, 80), "
                   "width: e.naturalWidth, shown: e.getBoundingClientRect().width}))", {"refs": refs, "alts": alts})
        page.screenshot(path=str(t.out / "R1-quiet.png"), full_page=True)
        t.save("R1-render.json", drawn)
        good = [d for d in drawn if d["width"] > 0 and d["shown"] > 0]
        if good:
            page.locator("img").filter(visible=True).and_(page.locator(f"img[alt={json.dumps(good[0]['alt'])}]")
                                                          ).first.screenshot(path=str(t.out / "R1-chart.png"))
        context.close()
        browser.close()
        if not good:
            raise Fail(f"the generated SVG artifact {refs} is not drawn in Quiet (matching images {drawn}); see R1-quiet.png")
    return f"picture read, uncertainty stated, SVG artifact shown in Quiet (run on node {where})"


# ---------------------------------------------------------------------------- a hand-started CLI session
@contextlib.contextmanager
def cli_session(t: Test, label: str):
    """A hand-started CLI session over the MCP bridge; yields `tool(name, arguments) -> answer`."""
    cmd = [sys.executable, "-I", str(BRIDGE), "--session", "claude", "--server", t.base,
           "--brain", str(t.env / "brain"), "--outbox", str(t.out / f"{label}-outbox"), "--participant", "@accept6-cli"]
    err = open(t.out / f"{label}-bridge.err", "w")
    p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=err, text=True, encoding="utf-8")
    n = 0
    log = open(t.out / f"{label}-transcript.jsonl", "w", encoding="utf-8")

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
        yield tool
    finally:
        try:
            p.stdin.close()
            p.wait(timeout=30)
        except Exception:  # noqa: BLE001
            p.kill()
        err.close()
        log.close()


# ---------------------------------------------------------------------------- R6: CLI + UI continuity
def r6(t: Test) -> str:
    c = t.conversation("R6")
    text = ("accept6 R6: owner request from Quiet. Whoever carries this: find the one-line fact below by reading this "
            "Conversation, and report it: the survey boat is called MARGIN-OTTER-" + STAMP[-4:])
    t.need("POST", "/fluid/api/posts", {"conversation": c, "author": OWNER, "text": text,
                                         "parts": [{"type": "text", "text": text}], "action": "record-only",
                                         "op": "accept6:" + uuid.uuid4().hex})
    with cli_session(t, "R6") as tool:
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


# ---------------------------------------------------------------------------- R2: build + review across runtimes
CALC = """def median(values):
    ordered = sorted(values)
    return ordered[len(ordered) // 2]
"""
CHECK = """import pathlib, sys
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from calc import median
assert median([3, 1, 2]) == 2
assert median([4, 1, 3, 2]) == 2.5
print("OK")
"""


def git(repo: Path, *args: str) -> str:
    done = subprocess.run(["git", "-C", str(repo), "-c", "user.name=accept6", "-c", "user.email=accept6@invalid", *args],
                          capture_output=True, text=True, timeout=60)
    if done.returncode:
        raise Fail(f"git {' '.join(args)}: {done.stderr[:200]}")
    return done.stdout.strip()


# a verdict is the reviewer's own line, not the sentence of a request or report that quotes one
VERDICT = re.compile(r"^VERDICT: (?:ACCEPT|CHANGES) [0-9a-f]{7,40}[ \t\r]*$", re.M)


def came_back(runs: list[dict]) -> bool:
    """The builder ran again after the review started, and that run ended."""
    reviews = [r["started"] for r in runs if r["runtime"] == "codex"]
    return bool(reviews) and any(r["runtime"] == "claude" and r["ended"] and r["started"] > max(reviews) for r in runs)


def r2(t: Test) -> str:
    repo = t.env / "workspace" / f"accept6-R2-{STAMP}"
    repo.mkdir(parents=True)
    (repo / "calc.py").write_text(CALC, encoding="utf-8")
    (repo / "check.py").write_text(CHECK, encoding="utf-8")
    git(repo, "init", "-q")
    git(repo, "add", "-A")
    git(repo, "commit", "-qm", "fixture: median is wrong for an even count")
    base = git(repo, "rev-parse", "HEAD")
    c = t.conversation("R2")
    task = (f"There is a small git repository at {repo}. `python check.py` fails there. (1) Fix the bug in calc.py "
            "(do not edit check.py), run the check, and commit the fix in that repository with a plain one-line "
            "message (`git commit -am \"fix median\"`; no heredoc or command substitution). (2) Then ask @Dewey to review "
            "your commit: use your Mentis tool `delegate` to @Dewey with runtime codex, naming the repository path and "
            "the commit hash, asking for a read-only review (say in your brief that `python check.py` must print OK) "
            "that ends with a line `VERDICT: ACCEPT <hash>` or "
            "`VERDICT: CHANGES <hash>`. (3) When the review is back, tell me the commit hash and @Dewey's verdict line. "
            "Do not write outside that repository.")
    before = last_turn_number(t, c)
    request, _ = t.ask(c, HUEY, task, "claude",
                       consent={"mode": "task", "workspaces": [str(repo)]})
    deadline = time.monotonic() + 900
    while True:
        said = t.said_since(c, before)
        runs = t.conversation_runs(c)
        for run in runs:  # fails at once on a permission question
            t.no_permission_question(run["request"])
        verdict = VERDICT.search(said)
        head = git(repo, "rev-parse", "HEAD")
        if verdict and head != base and came_back(runs) and all(r["ended"] for r in runs):
            break
        if runs and all(r["ended"] for r in runs):
            time.sleep(45)  # a delegated result releases its asker; give that continuation time to start
            if all(r["ended"] for r in t.conversation_runs(c)) and len(t.conversation_runs(c)) == len(runs):
                break
        if time.monotonic() > deadline:
            break
        time.sleep(10)
    said = t.said_since(c, before)
    runs = t.conversation_runs(c)
    t.save("R2-reply.txt", said)
    t.save("R2-runs.json", runs)
    t.save("R2-acts.json", t.acts(request))
    head = git(repo, "rev-parse", "HEAD")
    t.save("R2-git.txt", git(repo, "log", "--stat", "--format=%h %an %s") + "\n" + git(repo, "status", "--short"))
    if head == base:
        raise Fail(f"the builder committed no fix (runs {runs}): {said[-400:]!r}")
    checked = subprocess.run([sys.executable, "check.py"], cwd=repo, capture_output=True, text=True, timeout=60)
    if checked.returncode or git(repo, "diff", base, "HEAD", "--", "check.py"):
        raise Fail(f"the committed fix does not pass the unchanged check: {checked.stderr[-300:]}")
    if not any(r["runtime"] == "codex" for r in runs):
        raise Fail(f"no review ran on a different runtime (codex); runs: {runs}; said: {said[-400:]!r}")
    verdict = VERDICT.search(said)
    if not verdict:
        raise Fail(f"no reviewer verdict reached the Conversation the owner reads: {said[-500:]!r}")
    if head[:7] not in verdict.group(0):
        raise Fail(f"the verdict does not name the commit {head[:7]}: {said[-400:]!r}")
    if not came_back(runs):
        raise Fail(f"the builder never resumed after the review to report it: {runs}")
    final =[r for r in runs if r["runtime"] == "claude"]
    if len(runs) < 2 or not all(r["ended"] for r in runs):
        raise Fail(f"runs are still open after the scenario's bound: {runs}")
    return (f"claude committed {head[:7]} (check passes), codex reviewed, '{verdict.group(0)[:60]}' is in the "
            f"Conversation; runs: {len(final)} claude, {len(runs) - len(final)} other")


# ---------------------------------------------------------------------------- R7: a returned SVG drawing in Quiet
DRAWING = ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 320 160" width="320" height="160">'
           '<rect width="320" height="160" fill="#1d4ed8"/><circle cx="80" cy="80" r="50" fill="#facc15"/>'
           '<text x="150" y="85" fill="#fff" font-size="18">accept6 route</text></svg>')


def r7(t: Test) -> str:
    from playwright.sync_api import sync_playwright, expect
    c = t.conversation("R7")
    with sync_playwright() as pw:
        browser = pw.chromium.launch()
        page = browser.new_page(viewport={"width": 1500, "height": 950})
        page.set_default_timeout(30000)
        page.goto(f"{t.base}/?c={c}")
        expect(page.get_by_role("toolbar", name="Mentis")).to_be_visible()
        page.wait_for_timeout(2000)
        page.get_by_role("textbox", name="write a post").click()
        with page.expect_file_chooser() as chooser:
            page.get_by_role("button", name="attach").click()
        with page.expect_response(lambda r: r.request.method == "POST" and "/api/artifacts" in r.url) as held:
            chooser.value.set_files(files=[{"name": "route.svg", "mimeType": "image/svg+xml", "buffer": DRAWING.encode()}])
        if held.value.status >= 300:
            raise Fail(f"Quiet refused the drawing: {held.value.status}")
        expect(page.get_by_role("group", name="1 attached")).to_be_visible()
        page.get_by_role("textbox", name="write a post").click()
        page.keyboard.type("accept6 R7: the survey route drawing")
        with page.expect_response(lambda r: r.request.method == "POST" and "/posts" in r.url):
            page.keyboard.press("Enter")
        page.wait_for_timeout(3000)
        parts = [p for x in t.turns(c) for p in x["parts"] if p.get("type") != "text"]
        t.save("R7-parts.json", parts)
        found = re.search(r"adm-[0-9a-f]{12}", json.dumps(parts))
        if not found:
            raise Fail(f"the posted drawing has no artifact reference: {parts}")
        ref = found.group(0)
        # a CLI session answers with the drawing referenced in its words, as the agents did on 12-04
        with cli_session(t, "R7") as tool:
            req = tool("record_request", {"conversation": c, "text": "Show the owner the survey route drawing."})
            if not req.get("expectation"):
                raise Fail(f"the CLI session could not record the request: {str(req)[:300]}")
            tool("record_outcome", {"expectation": req["expectation"], "result": "done",
                                    "outcome": f"Here is the route drawing.\n\n![The survey route]({ref})"})
        with urllib.request.urlopen(f"{t.base}/api/artifacts/{ref}", timeout=60) as r:
            headers = {k.lower(): v for k, v in r.headers.items()}
        t.save("R7-headers.json", headers)
        if not headers.get("content-type", "").startswith("image/svg+xml"):
            raise Fail(f"the drawing is served as {headers.get('content-type')}")
        if "sandbox" not in headers.get("content-security-policy", "") or headers.get("x-content-type-options") != "nosniff":
            raise Fail(f"the drawing is served without its protections: {headers}")
        page.goto(f"{t.base}/?c={c}")
        expect(page.get_by_role("toolbar", name="Mentis")).to_be_visible()
        page.wait_for_timeout(4000)
        open_folds_and_look(page)
        drawn = page.eval_on_selector_all(
            "img", "(els, ref) => els.filter(e => (e.getAttribute('src') || '').includes(ref)).map(e => "
                   "({alt: e.alt, width: e.naturalWidth, shown: e.getBoundingClientRect().width}))", ref)
        # Quiet may draw a reference from a blob it fetched: count the reply's own picture by its alternative text too
        by_alt = page.eval_on_selector_all(
            "img", "els => els.filter(e => e.alt.includes('survey route')).map(e => ({alt: e.alt, width: e.naturalWidth, shown: e.getBoundingClientRect().width}))")
        page.screenshot(path=str(t.out / "R7-quiet.png"), full_page=True)
        t.save("R7-images.json", {"by_ref": drawn, "by_alt": by_alt})
        browser.close()
    if not any(i["width"] > 0 and i["shown"] > 0 for i in drawn + by_alt):
        raise Fail(f"Quiet does not draw the SVG (images for {ref}: {drawn + by_alt}); see R7-quiet.png")
    return f"drawing {ref} served as a sandboxed image and drawn in Quiet"


# ---------------------------------------------------------------------------- R4: work on a linked machine
def r4(t: Test) -> str:
    nodes = [n for n in t.need("GET", "/api/owner/security")["nodes"]
             if n.get("status") == "linked" and "Windows" in n.get("label", "")]
    if not nodes:
        raise Fail("no linked Windows execution node on this server")
    node = nodes[0]["node"]
    code = "AMBER-SKUA-" + uuid.uuid4().hex[:4].upper()
    name = f"accept6-R4-{STAMP}.txt"
    c = t.conversation("R4")
    note = f"accept6 R4: the mooring code for this survey is {code}."
    t.need("POST", "/fluid/api/posts", {"conversation": c, "author": OWNER, "text": note,
                                        "parts": [{"type": "text", "text": note}], "action": "record-only",
                                        "op": "accept6:" + uuid.uuid4().hex})
    consent = {"mode": "task", "workspaces": []}  # a node run works in the node's own declared workspace
    before = last_turn_number(t, c)
    first, _ = t.ask(c, HUEY, f"Read this Conversation for the mooring code. Write a file named {name} in your working "
                     "directory containing only that code (use your file writing tool, not a shell command). Reply with "
                     "the file's full path.", "claude", node=node, consent=consent)
    seen = t.finish(first, 420)
    t.save("R4-acts-1.json", seen)
    wrote = t.said_since(c, before)
    t.save("R4-reply1.txt", wrote)
    mid = last_turn_number(t, c)
    second, _ = t.ask(c, DEWEY, f"Read the file {name} in your working directory and reply with its exact content and "
                      "the directory you read it from. Do not modify anything.", "codex", node=node, consent=consent)
    seen2 = t.finish(second, 420)
    t.save("R4-acts-2.json", seen2)
    read = t.said_since(c, mid)
    t.save("R4-reply2.txt", read)
    where = (t.where_run(seen), t.where_run(seen2))
    if where != (f"claude@{node}", f"codex@{node}"):
        raise Fail(f"the runs were not placed where asked ({node}): {where}")
    if code not in read:
        raise Fail(f"the second runtime on the node does not read the code the first wrote there: {read[:400]!r}")
    if (t.env / "workspace" / name).exists():
        raise Fail(f"{name} was written on this machine, not on the node")
    return f"claude wrote {name} on {node}, codex read {code} back there"


SCENARIOS = {"R1": r1, "R2": r2, "R3": r3, "R4": r4, "R5": r5, "R6": r6, "R7": r7}


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--only", default="")
    ap.add_argument("--out", default=str(Path("accept6-evidence") / f"run-{STAMP}"))
    ap.add_argument("--base", default="http://127.0.0.1:8780")
    ap.add_argument("--env", default=str(ENV), help="the directory of the environment --base serves (brain, workspace)")
    a = ap.parse_args()
    wanted = [s for s in (a.only.split(",") if a.only else SCENARIOS) if s]
    t = Test(a.base, Path(a.out), Path(a.env))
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
        try:
            left = t.leave_nothing_waiting()
            if left:
                print(f"{name} stopped what was still open: {left}", flush=True)
        except Exception as e:  # noqa: BLE001
            print(f"{name} Error: could not check for open requests: {e}", flush=True)
        print(f"{rows[-1][0]} {rows[-1][1]} ({rows[-1][3]:.0f}s) {rows[-1][2]}", flush=True)
    report = [f"# scenario acceptance on TEST {a.base} at {release[:12]} ({STAMP})", "",
              "| scenario | result | seconds | note |", "|---|---|---|---|"]
    report += [f"| {n} | {r} | {s:.0f} | {note.replace('|', '/')[:500]} |" for n, r, note, s in rows]
    (t.out / "report.md").write_text("\n".join(report) + "\n", encoding="utf-8")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
