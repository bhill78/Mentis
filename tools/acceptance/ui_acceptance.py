"""The UI-driven acceptance of the Python-free core: the owner's flows through the real Quiet build.

Run by tools/acceptance/ui_acceptance.sh, which makes the installation this drives. Every flow is
a fresh browser context signed in as the owner. A flow FAILS if, while it runs,

  * any request of a Quiet page is answered 503 (or any other 5xx), or any 4xx that is not
    listed for that flow in ALLOWED (the Python-attached reference run meets none),
  * any operation an agent sends to the worker door is answered 5xx or not answered,
  * a page says "Nothing was sent",
  * or the owner's goal is not reached on screen (or in the record the page reads).

A flow that could not reach its goal still reports every refusal it met on the way. What a flow
puts in the Brain beforehand, it puts there through the same HTTP routes (or the offline stand-in
runtime's worker operations); everything the flow is named for is done with the page's controls.

Besides the owner's flows there are refusal cases (what must answer 4xx and change nothing), the
agent-side cases (a dispatched run's work overview, an organising call outside its grant, a
hand-started session's bridge leaving an empty outbox after a refused write) and an interrupted
restore of the installed Brain, continued with the installation's own CLI.

The one request every page load makes for the cosmetic Look (/api/presentation*) is judged once,
by the `page-load` flow, so that it does not hide every other flow's own result.

Exit 0: every flow passed. 1: a flow failed. 2: the run itself broke. 3: every flow that ran
passed, but only a subset was run (--only), which is not an acceptance.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import re
import secrets
import shutil
import signal
import subprocess
import sys
import time
import traceback

from playwright.sync_api import expect, sync_playwright

BASE = os.environ["BASE"]
PASSPHRASE = os.environ["PASSPHRASE"]
RUN = pathlib.Path(os.environ["RUN"])
BRAIN = os.environ["BRAIN"]
ORACLE = bool(os.environ.get("ORACLE"))
SUPPLY_BINDING = bool(os.environ.get("SUPPLY_BINDING"))
INSTALL = pathlib.Path(os.environ["INSTALL"])
SERVE = pathlib.Path(os.environ["SERVE"])
HEADERS = {"X-Mentis-Client": "1", "Origin": BASE}
WAIT_MS = 12000
PAGE_LOAD = "/api/presentation"
NOTHING_SENT = "nothing was sent"
#: The 4xx answers a flow's pages are expected to meet: {flow: [(method, path pattern, status)]}.
#: Empty: the reference run meets none, so any 4xx a Quiet page is given fails the flow. Add a
#: row only for an answer the Python-attached reference gives too.
ALLOWED: dict[str, list[tuple[str, str, int]]] = {}
PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c489"
    "0000000d4944415478da63fcff9fa11e000782027f3dc848ef0000000049454e44ae426082")

#: (method or None, path pattern, the np lane that owns it). First match wins.
LANES = [
    ("WORKER", r"^/api/worker", "npagent"),
    (None, r"^/api/presentation", "unassigned (reconA: compatibility, cosmetic)"),
    (None, r"^/fluid/api/needs-you/brain", "npbind"),
    (None, r"/export(\?|$)", "npbind"),
    (None, r"^/fluid/api/needs-you/(about|decisions)", "npactivity"),
    (None, r"^/fluid/api/(work|runs)\?", "npactivity"),
    (None, r"^/api/runs/[^/]+/feed", "npactivity"),
    (None, r"^/fluid/api/home/", "unassigned (reconA: Fluid-only, but Quiet calls it)"),
    ("GET", r"^/api/artifacts/", "npcompose"),
    (None, r"^/api/(execution|continuation)|^/fluid/api/result-ref", "npcompose"),
    (None, r"conversation-deletion|deletion-impact|/tombstone|/(delete|cleanup)(\?|$)", "nperase"),
    ("POST", r"^/api/entries/[^/]+/(adopt|decline|establish|set-aside|supersede|establish-replacement)", "npgov"),
    (None, r"/governs|/instructions|^/api/personas|/(rename|runtime-default|designated-persona)", "nppersona"),
    ("POST", r"^/api/entries", "npladder"),
    (None, r"response-sets|interpretations|^/api/timers|^/api/operations", "npforms"),
    (None, r"^/api/anchors|/workflow(\?|$)", "npanno"),
    ("GET", r"^/api/(entries/|kinds|operational|provenance|neighborhood|who/|ladder/resolve)", "nprecord"),
    (None, r"^/api/(brain/overview|context|space)", "npbrainview"),
    (None, r"^/api/(sources|references)", "npsources"),
    (None, r"/topics|^/fluid/api/conversations|/(name|archive|unarchive|trash|restore|members|group)(\?|$)", "npconv"),
]


def lane(method: str, path: str) -> str:
    for wanted, pattern, name in LANES:
        if (wanted is None or wanted == method) and re.search(pattern, path):
            return name
    return "unassigned"


class Goal(Exception):
    """The owner's goal was not reached."""


class Flow:
    def __init__(self, world: "World", name: str, context, judge_page_load: bool) -> None:
        self.world, self.name, self.context = world, name, context
        self.judge_page_load = judge_page_load
        self.refused: list[dict] = []
        self.other: list[dict] = []
        self.allowed: list[dict] = []
        self.door_read = len(world.door())
        self.page_errors: list[str] = []
        self.said: list[str] = []
        self.notes: list[str] = []
        self.at = "sign in"
        self.shots = 0
        self.api = context.request
        self.page = context.new_page()
        self.page.set_default_timeout(WAIT_MS)
        expect.set_options(timeout=WAIT_MS)
        self.page.on("response", self._response)
        self.page.on("pageerror", lambda error: self.page_errors.append(f"{self.at}: {str(error)[:300]}"))

    # -- what is watched -------------------------------------------------
    def _response(self, response) -> None:
        if response.status < 400 or not response.url.startswith(BASE):
            return
        path = response.url[len(BASE):]
        if path.startswith(PAGE_LOAD) and not self.judge_page_load:
            return
        method = response.request.method
        try:
            body = response.json()
            kind = body.get("capability") or body.get("kind") or str(body.get("error", ""))[:120]
        except Exception:  # noqa: BLE001 -- a body that isn't JSON is still recorded
            kind = ""
        self.judge(method, path, response.status, kind, response.request.post_data or "")

    def judge(self, method: str, path: str, status: int, kind: str, sent: str = "") -> None:
        row = {"at": self.at, "method": method, "path": path, "status": status,
               "kind": kind, "lane": lane(method, path), "sent": sent[:600]}
        if status >= 500 or status == 0:
            self.refused.append(row)
        elif any(m == method and status == wanted and re.search(pattern, path)
                 for m, pattern, wanted in ALLOWED.get(self.name, [])):
            self.allowed.append(row)
        else:
            self.other.append(row)

    def refuses(self, what: str, answer) -> None:
        """A request that must be refused: 4xx. A 5xx is a refused request of the flow, a 2xx a
        goal not reached."""
        if answer.status >= 500:
            self.judge("API", answer.url[len(BASE):], answer.status, answer.text()[:120])
        if not 400 <= answer.status < 500:
            self.notes.append(f"goal: {what} must be refused (4xx), answered {answer.status}: "
                              f"{answer.text()[:160]}")

    def judge_door(self) -> None:
        """What agents sent to the worker door while this flow ran."""
        for said in self.world.door()[self.door_read:]:
            if said["status"] >= 500 or said["status"] == 0:
                self.judge("WORKER", f"/api/worker {said['op']}", said["status"], str(said["body"])[:160])

    def step(self, name: str) -> None:
        """Look at what the page says, keep a picture, and name what comes next."""
        self.look()
        self.at = name

    def look(self) -> None:
        try:
            text = self.page.inner_text("body", timeout=3000)
        except Exception:  # noqa: BLE001 -- no page yet
            return
        for line in text.splitlines():
            if NOTHING_SENT in line.lower() and "marked" not in line.lower():
                said = f"{self.at}: {line.strip()[:300]}"
                if said not in self.said:
                    self.said.append(said)

    def keep(self) -> None:
        folder = self.world.out / "flows" / self.name
        folder.mkdir(parents=True, exist_ok=True)
        try:
            self.page.screenshot(path=str(folder / "end.png"))
            (folder / "end.aria.txt").write_text(
                self.page.url + "\n" + self.page.locator("body").aria_snapshot(), encoding="utf-8")
        except Exception as failed:  # noqa: BLE001
            (folder / "end.aria.txt").write_text(f"no picture: {failed}", encoding="utf-8")

    @property
    def passed(self) -> bool:
        return not (self.refused or self.other or self.said
                    or any(n.startswith("goal:") for n in self.notes))

    # -- the page --------------------------------------------------------
    def open(self, query: str = "", conversation: str | None = None) -> None:
        self.page.goto(f"{BASE}/?c={conversation or self.world.conversation}{query}")
        expect(self.page.get_by_role("toolbar", name="Mentis")).to_be_visible()
        self.page.wait_for_timeout(1500)

    def composer(self):
        return self.page.get_by_role("textbox", name="write a post")

    def write(self, text: str, address: str | None = None) -> None:
        box = self.composer()
        box.click()
        if address:
            self.page.keyboard.type(address)
            expect(self.page.get_by_role("dialog", name="address someone")).to_be_visible()
            self.page.keyboard.press("Enter")
            self.page.wait_for_timeout(400)
            self.page.keyboard.type(" ")
        self.page.keyboard.type(text)
        self.page.wait_for_timeout(300)

    def send(self, text: str) -> None:
        with self.page.expect_response(lambda r: r.request.method == "POST" and "/fluid/api/posts" in r.url) as sent:
            self.page.keyboard.press("Enter")
        if sent.value.status >= 300:
            raise Goal(f"the post {text!r} was refused: {sent.value.status}")

    def article(self, text: str):
        return self.page.get_by_role("article").filter(has_text=text).first

    def activity(self):
        self.page.get_by_role("toolbar", name="Mentis").locator("button").first.click()
        dialog = self.page.get_by_role("dialog", name="Activity")
        expect(dialog).to_be_visible()
        self.page.wait_for_timeout(1500)
        return dialog

    def brain(self):
        self.page.get_by_role("button", name="Brain", exact=True).click()
        dialog = self.page.get_by_role("dialog", name="Brain")
        expect(dialog).to_be_visible()
        self.page.wait_for_timeout(1000)
        return dialog

    def record_page(self):
        return self.page.locator("[data-brain-page='record']").first

    def conversations(self):
        self.page.get_by_role("button", name="Show every one of the conversations").click()
        dialog = self.page.get_by_role("dialog", name="Conversations")
        expect(dialog).to_be_visible()
        self.page.wait_for_timeout(800)
        return dialog

    def row_action(self, name: str, action: str, tab: str = "Active") -> None:
        self.open()
        dialog = self.conversations()
        dialog.get_by_role("tab", name=tab).click()
        row = dialog.get_by_role("listitem").filter(has_text=name).first
        row.hover()
        dialog.locator(f"button[aria-label='Actions for {name}']").click()
        self.page.locator(".q2-cl-menu").get_by_role("menuitem", name=action).click()
        self.page.wait_for_timeout(2000)

    def new_conversation(self, name: str) -> str:
        self.open()
        self.step("new conversation")
        with self.page.expect_response(lambda r: r.request.method == "POST" and r.url.endswith("/fluid/api/conversations")) as made:
            self.page.get_by_role("button", name="New conversation").click()
        if made.value.status >= 300:
            raise Goal(f"a new Conversation was refused: {made.value.status}")
        conversation = made.value.json()["conversation"]
        self.page.wait_for_timeout(1500)
        self.step("first post in it")
        self.write(f"notes for {name}")
        self.send(name)
        self.page.wait_for_timeout(1500)
        self.step("rename it")
        self.page.get_by_role("button", name="Rename", exact=True).click()
        dialog = self.page.get_by_role("dialog", name="Rename this conversation")
        dialog.get_by_role("textbox").fill(name)
        dialog.get_by_role("textbox").press("Enter")
        expect(self.page.get_by_role("heading", name=name, level=1)).to_be_visible()
        return conversation


class World:
    def __init__(self, browser, out: pathlib.Path) -> None:
        self.browser, self.out = browser, out
        context = self.context()
        api = context.request
        participants = api.get(BASE + "/api/participants", headers=HEADERS).json()["participants"]
        self.owner = next(p["participant"] for p in participants if p["alias"] == "@owner")
        conversations = api.get(BASE + "/api/conversations", headers=HEADERS).json()["conversations"]
        self.conversation = next(c["id"] for c in conversations if c["name"] == "Welcome")
        added = api.post(BASE + f"/api/conversations/{self.conversation}/participants",
                         data={"alias": "@Bea", "author": self.owner}, headers=HEADERS)
        if not added.ok:
            raise RuntimeError(f"no agent participant: {added.status} {added.text()[:300]}")
        self.agent = added.json()["participant"]
        corpus = api.get(BASE + "/api/brain?identity=1", headers=HEADERS).json()["corpus_id"]
        instance = hashlib.sha256(f"{corpus}\0{os.path.realpath(BRAIN)}\0".encode()).hexdigest()[:16]
        self.binding = {"brain": {"corpus_id": corpus, "instance": instance}}
        context.close()

    def flow_folder(self, f: Flow) -> pathlib.Path:
        folder = self.out / "flows" / f.name
        folder.mkdir(parents=True, exist_ok=True)
        return folder

    def door(self) -> list[dict]:
        """Every answer the worker door gave the stand-in runtime so far."""
        log = RUN / "stand-in" / "door.jsonl"
        if not log.exists():
            return []
        lines = log.read_text(encoding="utf-8").split("\n")[:-1]
        return [json.loads(line) for line in lines]

    def answered(self, f: Flow, ops: list[str], seconds: int = 60) -> dict[str, dict]:
        """The door's answers to the operations a run of this flow sends, by `op`."""
        deadline = time.monotonic() + seconds
        while True:
            said = {x["op"]: x for x in self.door()[f.door_read:]}
            if all(op in said for op in ops):
                return said
            if time.monotonic() > deadline:
                missing = ", ".join(op for op in ops if op not in said)
                raise Goal(f"the dispatched run never sent {missing}")
            time.sleep(1)

    def context(self):
        context = self.browser.new_context(viewport={"width": 1500, "height": 950}, accept_downloads=True)
        signed = context.request.post(BASE + "/api/owner/login", data={"passphrase": PASSPHRASE}, headers=HEADERS)
        if not signed.ok:
            raise RuntimeError(f"the owner could not sign in: {signed.status} {signed.text()[:300]}")
        if SUPPLY_BINDING:
            context.route("**/fluid/api/needs-you/brain", lambda route: route.fulfill(json=self.binding))
        return context

    # -- what a flow finds already there ----------------------------------
    def post(self, f: Flow, text: str) -> str:
        answer = f.api.post(BASE + "/fluid/api/posts", headers=HEADERS, data={
            "conversation": self.conversation, "author": self.owner, "text": text,
            "parts": [{"type": "text", "text": text}], "action": "record-only",
            "op": "op-" + secrets.token_hex(6)})
        if not answer.ok:
            raise Goal(f"setup: a post was refused: {answer.status} {answer.text()[:200]}")
        return answer.json()["post"]

    def ask(self, f: Flow, text: str) -> None:
        answer = f.api.post(BASE + f"/api/conversations/{self.conversation}/turns", headers=HEADERS, data={
            "author": self.owner, "text": f"@Bea {text}", "action": "ask-participant",
            "dispatch": [{"participant": self.agent, "runtime": None}]})
        if not answer.ok:
            raise Goal(f"setup: asking the agent was refused: {answer.status} {answer.text()[:200]}")

    def needs(self, f: Flow, kind: str, words: str, present: bool = True, seconds: int = 40) -> None:
        deadline = time.monotonic() + seconds
        while True:
            answer = f.api.get(BASE + "/fluid/api/needs-you/items", headers=HEADERS)
            if answer.status >= 500:
                f.judge("GET", "/fluid/api/needs-you/items", answer.status, answer.text()[:120])
            items = answer.json().get("items", []) if answer.ok else []
            found = any(i.get("kind") == kind and words in json.dumps(i) for i in items)
            if found == present:
                return
            if time.monotonic() > deadline:
                what = "never appeared" if present else "is still owed"
                door = RUN / "stand-in" / "door.jsonl"
                tail = door.read_text(encoding="utf-8")[-600:] if door.exists() else "the stand-in was never asked"
                raise Goal(f"the Needs You {kind} about {words!r} {what}; door: {tail}")
            time.sleep(1)


# -- the flows -------------------------------------------------------------

def page_load(f: Flow, w: World) -> None:
    f.step("open the Conversation")
    f.open()
    f.page.wait_for_timeout(3000)
    expect(f.page.get_by_role("heading", name="Welcome", level=1)).to_be_visible()


def attach(f: Flow) -> None:
    """Hold the test picture in the composer of the open Conversation."""
    f.composer().click()
    with f.page.expect_file_chooser() as chooser:
        f.page.get_by_role("button", name="attach").click()
    with f.page.expect_response(lambda r: r.request.method == "POST" and "/api/artifacts" in r.url) as held:
        chooser.value.set_files(files=[{"name": "estuary.png", "mimeType": "image/png", "buffer": PNG}])
    if held.value.status >= 300:
        raise Goal(f"the picture was refused: {held.value.status}")
    expect(f.page.get_by_role("group", name="1 attached")).to_be_visible()
    expect(f.page.get_by_text("still sending an attachment")).to_be_hidden()
    f.page.wait_for_timeout(1000)


def attachment(f: Flow, w: World) -> None:
    f.open()
    f.step("attach a picture in the composer")
    attach(f)
    f.step("post it")
    f.write("a picture of the estuary")
    f.send("a picture of the estuary")
    f.step("open the Conversation with the attachment")
    f.open()
    picture = f.article("a picture of the estuary").locator("img").first
    expect(picture).to_be_visible()
    f.page.wait_for_timeout(1500)
    if not picture.evaluate("i => i.complete && i.naturalWidth > 0"):
        raise Goal("the attached picture is a broken image")
    f.step("view it larger")
    f.page.get_by_role("button", name="View estuary.png larger").first.click()
    expect(f.page.get_by_role("dialog").last).to_be_visible()
    f.page.wait_for_timeout(2000)


def post(f: Flow, w: World) -> None:
    f.open()
    f.step("write and send a post")
    f.write("the owner writes about the shallows")
    f.send("the owner writes about the shallows")
    f.step("read it again after a reload")
    f.open()
    expect(f.article("the owner writes about the shallows")).to_be_visible()


def ask_agent(f: Flow, w: World) -> None:
    f.open()
    f.step("address an agent")
    f.write("", address="@Bea")
    f.step("look at where it runs")
    f.page.get_by_role("button", name="Operations for @Bea").click()
    operations = f.page.get_by_role("dialog", name="Operations for @Bea")
    operations.get_by_role("button", name="Runtime").click()
    try:
        expect(f.page.get_by_text(re.compile("stand-in", re.I)).first).to_be_visible()
    except AssertionError:
        f.notes.append("goal: the composer lists no runtime for the agent")
    f.page.keyboard.press("Escape")
    f.page.keyboard.press("Escape")
    f.step("ask")
    f.composer().click()
    f.page.keyboard.press("End")
    f.page.keyboard.type("please look at the heron")
    f.send("please look at the heron")
    f.step("read the answer")
    status = f.article("please look at the heron").get_by_role("button", name=re.compile("^Status:"))
    met = re.compile("Objective met")
    try:
        expect(status).to_have_accessible_name(met, timeout=30000)
    except AssertionError:
        f.notes.append("the answer's status did not reach the open page in 30 s; read again after a reload")
        f.open()
        expect(status).to_have_accessible_name(met, timeout=20000)
    f.open()
    f.article("please look at the heron").locator("xpath=following::button[normalize-space()='Read the thread'][1]").click()
    expect(f.page.get_by_text("Done by the stand-in runtime.").first).to_be_visible()


def needs_you(f: Flow, w: World) -> None:
    w.ask(f, "UIA-DECIDE please plan the survey")
    w.needs(f, "decision", "Which tide table")
    f.open()
    f.step("open Needs You")
    dialog = f.activity()
    f.step("open the decision where it is listed")
    dialog.get_by_role("button", name=re.compile("^Answer here: Which tide table")).click()
    f.page.wait_for_timeout(2000)
    f.step("choose and decide")
    dialog.get_by_role("radio", name=re.compile("The spring table")).click()
    dialog.get_by_role("button", name="Decide", exact=True).click()
    f.page.wait_for_timeout(2500)
    w.needs(f, "decision", "Which tide table", present=False, seconds=15)


def adopt_proposal(f: Flow, w: World) -> None:
    w.ask(f, "UIA-PROPOSE tidy the rules")
    w.needs(f, "decision", "decision", seconds=40)
    f.open()
    f.step("open Needs You")
    dialog = f.activity()
    f.step("open the proposed record")
    dialog.get_by_role("button", name=re.compile("^Open the record: rule")).click()
    record = f.record_page()
    expect(record).to_be_visible()
    expect(record.get_by_text("Always date a tide table before quoting it.").first).to_be_visible()
    f.step("adopt it")
    record.get_by_role("button", name="Adopt", exact=True).click()
    expect(record.get_by_text(re.compile("Adopted\\. The rule is in effect"))).to_be_visible()


def form(f: Flow, w: World) -> None:
    text = ("Please fill this in.\n\n```form version=1 name=survey title=\"Survey\"\n"
            "topic: text \"Topic\" required\nremote: checkbox \"Join remotely\"\n```")
    asked = w.post(f, text)
    (RUN / "stand-in" / "form-post").write_text(asked, encoding="utf-8")
    w.ask(f, "UIA-FORM prepare the survey")
    w.needs(f, "input", asked)
    f.open()
    f.step("open Needs You")
    dialog = f.activity()
    expect(dialog.get_by_text("You are asked to fill in").first).to_be_visible()
    f.step("go to the form")
    dialog.get_by_role("button", name=re.compile("^Go to the post: the form")).click()
    f.page.wait_for_timeout(2000)
    f.step("fill it in and mark it")
    block = f.page.get_by_role("region", name="Survey").first
    expect(block).to_be_visible()
    block.get_by_role("textbox", name="Topic").click()
    f.page.keyboard.type("estuary herons")
    f.page.keyboard.press("Tab")
    f.page.wait_for_timeout(1000)
    block.get_by_role("button", name="Mark as ready").click()
    f.page.wait_for_timeout(2500)
    expect(block.get_by_role("textbox", name="Topic")).to_have_value("estuary herons")
    f.notes.append("limit: Quiet keeps what is filled in a posted form in the tab only, on the "
                   "Python-attached server too (Post.tsx scopes blocks q2:, experimental/answers.ts "
                   "saves only 'Turn ' scopes), so the page never reads or writes response sets")


def activity(f: Flow, w: World) -> None:
    w.ask(f, "count the herons")
    f.page.wait_for_timeout(6000)
    f.open()
    f.step("Needs You")
    dialog = f.activity()
    f.step("Working")
    dialog.get_by_role("tab", name="Working").click()
    f.page.wait_for_timeout(1500)
    f.step("Recent runs")
    dialog.get_by_role("tab", name="Recent").click()
    try:
        row = dialog.get_by_role("listitem").filter(has_text="count the herons").first
        expect(row).to_be_visible()
        expect(row).to_contain_text("native-stand-in")
        f.step("a run's activity")
        row.get_by_role("button", name="Activity", exact=True).click()
        expect(dialog.get_by_role("region", name="Recorded end").first).to_be_visible()
    except AssertionError as failed:
        f.notes.append(f"goal: Recent does not show the run and its activity: {first_line(failed)}")
    f.step("Capacity")
    dialog.get_by_role("tab", name="Capacity").click()
    dialog.get_by_role("button", name=re.compile("Read capacity now|Check again")).click()
    expect(dialog.get_by_role("button", name=re.compile("native-stand-in"))).to_be_visible()


def brain_record(f: Flow, w: World) -> None:
    lesson = "A tide table without its year misleads whoever reads it next."
    basis = w.post(f, "the last survey quoted a table with no year")
    (RUN / "stand-in" / "lesson-basis").write_text(basis, encoding="utf-8")
    w.ask(f, "UIA-RECORD what did the last survey teach")
    f.page.wait_for_timeout(7000)
    f.open()
    f.step("open the Brain")
    dialog = f.brain()
    f.step("open a record")
    dialog.get_by_role("tab", name="All").click()
    dialog.get_by_text(lesson).first.click()
    record = f.record_page()
    expect(record).to_be_visible()
    expect(record.get_by_text(lesson).first).to_be_visible()
    f.page.wait_for_timeout(1500)
    f.step("its history")
    record.get_by_role("button", name=re.compile("^History")).click()
    f.page.wait_for_timeout(2000)


def manage_brain(f: Flow, w: World) -> None:
    f.open()
    f.step("Manage Brain: about this Brain")
    dialog = f.brain()
    dialog.get_by_role("button", name="About this Brain").click()
    try:
        expect(dialog.get_by_role("heading", name=re.compile("What it holds"))).to_be_visible()
    except AssertionError:
        f.notes.append("goal: Manage Brain shows no overview")
    f.step("Manage Brain: what an agent will receive")
    f.open()
    dialog = f.brain()
    dialog.get_by_role("button", name="Make, import, preview").click()
    f.page.get_by_role("menuitem", name=re.compile("See what an agent will receive")).click()
    expect(f.page.get_by_text(re.compile("would be given")).first).to_be_visible()


def sources(f: Flow, w: World) -> None:
    w.post(f, "the cormorant was counted twice")
    f.open()
    f.step("Manage Sources")
    f.page.get_by_role("button", name="Sources", exact=True).click()
    dialog = f.page.get_by_role("dialog", name="Sources")
    expect(dialog).to_be_visible()
    f.page.wait_for_timeout(1500)
    f.step("add a folder")
    dialog.get_by_role("button", name="Add a source", exact=True).click()
    f.page.get_by_role("radio", name="Folder on this machine").click()
    f.page.get_by_role("textbox", name="Or type or paste a path").fill(str(RUN / "source" / "notes"))
    f.page.get_by_role("button", name="Use this path").click()
    f.step("preview it")
    f.page.get_by_role("button", name="Preview", exact=True).click()
    take = f.page.get_by_role("button", name=re.compile("^Take \\d+ file"))
    expect(take).to_be_visible(timeout=30000)
    f.step("take it")
    take.click()
    try:
        expect(f.page.get_by_role("heading", name="notes", level=1)).to_be_visible(timeout=30000)
        f.page.wait_for_timeout(1500)
    except AssertionError:
        f.notes.append("goal: the source's own page does not open after taking it")
    f.step("list the sources")
    f.open()
    f.page.get_by_role("button", name="Sources", exact=True).click()
    try:
        dialog.get_by_role("button", name=re.compile("^notes")).click()
        f.step("search inside the source")
        f.page.get_by_role("group", name="search by").get_by_role("button", name="Contents").click()
        box = f.page.get_by_role("textbox", name="search file contents")
        box.fill("shallows")
        box.press("Enter")
        expect(f.page.get_by_role("button", name=re.compile("heron\\.md · line 1"))).to_be_visible()
    except Exception as failed:  # noqa: BLE001 -- the Brain's search is judged after it
        f.notes.append(f"goal: the added source cannot be listed and searched: {first_line(failed)}")
    f.step("search the Brain with a source declared")
    f.open()
    f.page.get_by_role("button", name="More: Search, Saved passages, Settings").click()
    f.page.get_by_role("button", name="Search Mentis").click()
    f.page.get_by_role("searchbox").last.fill("cormorant")
    expect(f.page.get_by_role("dialog", name="Search").get_by_text("the cormorant was counted twice").first).to_be_visible()


def space(f: Flow, w: World) -> None:
    f.open()
    f.step("3D Brain")
    f.page.get_by_role("button", name="3D Brain", exact=True).click()
    expect(f.page.get_by_role("application", name=re.compile("\\d+ things"))).to_be_visible(timeout=30000)
    f.page.wait_for_timeout(2500)


def instructions(f: Flow, w: World) -> None:
    f.open()
    f.step("open Instructions")
    f.page.get_by_role("button", name="Instructions", exact=True).click()
    panel = f.page.get_by_role("dialog", name="instructions for Welcome")
    try:
        expect(panel.get_by_role("heading", name=re.compile("In effect here"))).to_be_visible()
    except AssertionError:
        f.notes.append("goal: the Instructions panel does not show what is in effect")
    f.step("record an instruction")
    panel.get_by_role("button", name="New instruction…").click()
    new = f.page.get_by_role("dialog", name="New conversation instruction")
    new.get_by_role("textbox", name="What should happen in this conversation?").fill("Quote tides in metres.")
    new.get_by_role("button", name="Record", exact=True).click()
    f.step("open its record")
    f.page.get_by_role("button", name="Open the record").click()
    expect(f.record_page().get_by_text("Quote tides in metres.").first).to_be_visible()
    f.page.wait_for_timeout(1500)


def conversations(f: Flow, w: World) -> None:
    name = "Heron notes"
    f.new_conversation(name)
    f.step("archive it")
    f.row_action(name, "Archive")
    f.step("find it among the archived and unarchive it")
    f.row_action(name, "Unarchive", tab="Archived")
    f.step("it is active again")
    f.open()
    expect(f.conversations().get_by_role("listitem").filter(has_text=name).first).to_be_visible()


def topic(f: Flow, w: World) -> None:
    f.open()
    f.step("make a Topic from the composer")
    f.composer().click()
    f.page.keyboard.type("#quahog")
    expect(f.page.get_by_role("dialog", name="refer to something")).to_be_visible()
    with f.page.expect_response(lambda r: r.request.method == "POST" and r.url.endswith("/topics")) as made:
        f.page.get_by_role("button", name=re.compile('^Create topic "Quahog"')).click()
    if made.value.status >= 300:
        raise Goal(f"the Topic was refused: {made.value.status}")
    f.page.wait_for_timeout(1000)
    f.step("post under it")
    f.page.keyboard.type(" the neap tide notes")
    f.send("the neap tide notes")
    f.step("open the Topic")
    f.open()
    f.page.get_by_role("navigation", name="Topics in this conversation").get_by_role(
        "button", name=re.compile("^#Quahog")).click()
    expect(f.page.get_by_text(re.compile("Filtered posts under #Quahog"))).to_be_visible()
    expect(f.article("the neap tide notes")).to_be_visible()


def export(f: Flow, w: World) -> None:
    asked = w.post(f, "a post to take away")
    f.open()
    f.notes.append("limit: Quiet draws no export control; the page asks for the download as "
                   "api.ts exportConversation / exportTurn do (the control is in /fluid)")
    for what, path in (("export the Conversation", f"/api/conversations/{w.conversation}/export"),
                       ("export one post", f"/api/turns/{asked}/export")):
        f.step(what)
        got = f.page.evaluate(
            """async path => { const r = await fetch(path, {headers: {'X-Mentis-Client': '1'}});
               const bytes = new Uint8Array(await r.arrayBuffer());
               return {status: r.status, magic: String.fromCharCode(...bytes.slice(0, 2)),
                       named: r.headers.get('content-disposition')}; }""", path)
        if got["status"] != 200 or got["magic"] != "PK" or "attachment" not in (got["named"] or ""):
            f.notes.append(f"goal: {what}: no archive ({got['status']})")


def danger_zone(f: Flow, w: World) -> None:
    name = "Throwaway"
    conversation = w.conversation
    try:
        conversation = f.new_conversation(name)
    except Exception as failed:  # noqa: BLE001 -- recorded; the DangerZone is still driven
        f.notes.append(f"goal: no test Conversation could be made ({first_line(failed)}); "
                       "the DangerZone is driven on Welcome instead")
        name = "Welcome"
    f.step("move it to Trash")
    f.row_action(name, "Move to Trash")
    f.step("open the DangerZone")
    f.row_action(name, "Permanently delete", tab="Trash")
    zone = f.page.get_by_role("alertdialog")
    expect(zone.get_by_role("heading", name="Removed")).to_be_visible()
    f.step("nothing is deleted without the typed confirmation")
    confirm = zone.get_by_role("button", name="Delete permanently")
    expect(confirm).to_be_disabled()
    zone.get_by_role("textbox", name="Type delete to confirm").fill("delet")
    expect(confirm).to_be_disabled()
    f.refuses("a permanent deletion without the impact token the DangerZone confirms",
              f.api.post(BASE + f"/fluid/api/conversations/{conversation}/delete", headers=HEADERS,
                         data={"author": w.owner}))
    trashed = f.api.get(BASE + "/fluid/api/conversations?activity=1&limit=40&state=trashed", headers=HEADERS)
    if not trashed.ok or conversation not in trashed.text():
        f.notes.append(f"goal: the Conversation is not in Trash after the refusals ({trashed.status})")
    f.step("delete permanently")
    zone.get_by_role("textbox", name="Type delete to confirm").fill("delete")
    zone.get_by_role("button", name="Delete permanently").click()
    expect(zone).to_be_hidden(timeout=30000)
    f.step("see what is left")
    f.open(conversation=None if name != "Welcome" else w.conversation)
    dialog = f.conversations()
    dialog.get_by_role("tab", name="Trash").click()
    dialog.get_by_role("button", name="Deleted conversations").click()
    dialog.get_by_role("button", name=re.compile("^Deleted conversation,")).first.click()
    expect(f.page.get_by_role("region", name="What is left of a deleted conversation")).to_be_visible()


def refusals(f: Flow, w: World) -> None:
    """What must be refused, and leave nothing behind."""
    text = "a stranger writes " + secrets.token_hex(4)
    stranger = w.browser.new_context()
    try:
        f.step("sign in with a wrong passphrase")
        f.refuses("a wrong passphrase", stranger.request.post(
            BASE + "/api/owner/login", data={"passphrase": PASSPHRASE + "-not"}, headers=HEADERS))
        f.step("write without a session")
        f.refuses("a post without an owner session", stranger.request.post(
            BASE + "/fluid/api/posts", headers=HEADERS, data={
                "conversation": w.conversation, "author": w.owner, "text": text,
                "parts": [{"type": "text", "text": text}], "action": "record-only",
                "op": "op-" + secrets.token_hex(6)}))
    finally:
        stranger.close()
    f.step("read the Conversation: the refused post is not there")
    f.open()
    f.page.wait_for_timeout(1500)
    if f.page.get_by_text(text).count():
        f.notes.append("goal: the refused post is in the Conversation")


def agent_overview(f: Flow, w: World) -> None:
    """A dispatched run reads what is going on (reconB R1, R4)."""
    timed = w.post(f, "a post whose time an agent asks about")
    (RUN / "stand-in" / "conversation").write_text(w.conversation, encoding="utf-8")
    (RUN / "stand-in" / "timed-post").write_text(timed, encoding="utf-8")
    f.step("ask an agent that reads the work overview")
    w.ask(f, "UIA-OVERVIEW what is going on")
    ops = ["work_overview", "work_overview here", "timer"]
    said = w.answered(f, ops)
    for op in ops:
        if said[op]["status"] != 200:
            f.notes.append(f"goal: a dispatched run's {op} answered {said[op]['status']}: "
                           f"{str(said[op]['body'])[:160]}")


def agent_refused(f: Flow, w: World) -> None:
    """A dispatched run asks for what its grant does not admit: a 403, not a 503 (reconB R2)."""
    (RUN / "stand-in" / "conversation").write_text(w.conversation, encoding="utf-8")
    f.step("ask an agent that tries to organise")
    w.ask(f, "UIA-ORGANISE reorganise the estuary")
    ops = ["open_conversation", "open_topic", "propose_material", "respond"]
    said = w.answered(f, ops)
    for op in ops:
        if said[op]["status"] != 403:
            f.notes.append(f"goal: {op} outside the grant must answer 403, answered "
                           f"{said[op]['status']}: {str(said[op]['body'])[:160]}")


def kept_writes(outbox: pathlib.Path) -> list[str]:
    """The writes a session's outbox still holds: put and never acknowledged."""
    held: dict[str, str] = {}
    for path in sorted(outbox.rglob("*.jsonl")):
        for line in path.read_text(encoding="utf-8").splitlines():
            row = json.loads(line)
            if row["t"] == "put":
                held[row["key"]] = str(row.get("op"))
            else:
                held.pop(row["key"], None)
    return list(held.values())


def agent_bridge(f: Flow, w: World) -> None:
    """A hand-started session through the installation's own MCP bridge (reconB R2, R3)."""
    outbox = RUN / "outbox"
    calls = [
        ("record_request", {"conversation": w.conversation, "text": "count the waders"}, False),
        ("respond", {"text": "a session cannot answer a dispatched request"}, True),
        ("propose_material", {"kind": "rule", "body": {"text": "Count waders at high water."},
                              "in_context": "ent-000000000000"}, True),
        # A rule that says where it came from: the reference records it.
        ("propose_material", {"kind": "rule", "body": {"text": "Count waders at low water."},
                              "in_context": w.conversation}, False),
        ("orient", {}, False),
    ]
    lines = [{"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}]
    lines += [{"jsonrpc": "2.0", "id": n, "method": "tools/call", "params": {"name": op, "arguments": args}}
              for n, (op, args, _) in enumerate(calls, 1)]
    f.step("run a session's calls through mentis-mcp")
    ran = subprocess.run(
        [str(INSTALL / "app" / "bin" / "mentis-mcp"), "--record", os.path.realpath(BRAIN),
         "--via", BASE, "--session", "claude", "--outbox", str(outbox)],
        input="".join(json.dumps(line) + "\n" for line in lines), capture_output=True,
        text=True, timeout=120, env={"HOME": str(RUN / "home"), "PATH": str(RUN / "empty")},
        cwd=RUN / "home")
    (w.flow_folder(f) / "bridge.log").write_text(
        ran.stdout + "\n--- stderr\n" + ran.stderr, encoding="utf-8")
    replies = {}
    for line in ran.stdout.splitlines():
        said = json.loads(line)
        replies[said.get("id")] = said.get("result") or {}
    for n, (op, _, refused) in enumerate(calls, 1):
        if n not in replies:
            f.notes.append(f"goal: the bridge gave no answer to {op}: {ran.stderr.strip()[-200:]}")
            continue
        words = " ".join(c.get("text", "") for c in replies[n].get("content", []))
        if "KEPT IN THIS SESSION'S OUTBOX" in words or "Python is not answering" in words:
            f.judge("WORKER", f"/api/worker {op} (session)", 503, words[:200])
        if bool(replies[n].get("isError")) != refused:
            f.notes.append(f"goal: the session's {op} should {'be refused' if refused else 'succeed'}: "
                           f"{words[:200]}")
    held = kept_writes(outbox)
    if held:
        f.notes.append(f"goal: the session's outbox still holds {', '.join(held)}")


def mentis(w: World, f: Flow, *args: str, fails: bool = False) -> str:
    """The installation's own CLI, with no Python (and nothing else) on its PATH."""
    ran = subprocess.run(
        [str(INSTALL / "app" / "bin" / "mentis"), *args], capture_output=True, text=True, timeout=180,
        env={"HOME": str(RUN / "home"), "PATH": str(RUN / "empty")}, cwd=RUN / "home")
    with open(w.flow_folder(f) / "cli.log", "a", encoding="utf-8") as log:
        log.write(f"$ mentis {' '.join(args)}\n{ran.stdout}{ran.stderr}exit {ran.returncode}\n")
    if (ran.returncode != 0) != fails:
        raise Goal(f"mentis {' '.join(args[:2])} {'succeeded' if fails else 'failed'}: "
                   f"{(ran.stderr or ran.stdout).strip()[:300]}")
    return ran.stdout


def stop_server() -> None:
    held = RUN.parent / "server.pid"
    group = int(held.read_text())
    os.killpg(group, signal.SIGTERM)
    deadline = time.monotonic() + 30
    while True:
        listed = subprocess.run(["ps", "-eo", "pgid=,stat="], capture_output=True, text=True,
                                check=True).stdout
        if not any(line.split()[0] == str(group) and not line.split()[1].startswith("Z")
                   for line in listed.splitlines()):
            break
        if time.monotonic() > deadline:
            os.killpg(group, signal.SIGKILL)
        time.sleep(0.3)
    held.unlink()


def start_server(expected: bool = True) -> bool:
    ran = subprocess.run(["sh", str(SERVE)], capture_output=True, text=True, timeout=120)
    if expected and ran.returncode != 0:
        raise Goal(f"the server did not start again: {ran.stderr.strip()[-400:]}")
    return ran.returncode == 0


def interrupted_restore(f: Flow, w: World) -> None:
    """A restore that stops half way is refused to everything but its own continuation."""
    config = str(INSTALL / "config" / "mentis.json")
    brain = pathlib.Path(BRAIN)
    words = "the file the restore must bring back"
    f.open()
    f.step("post a file to keep")
    attach(f)
    f.write(words)
    f.send(words)
    f.page.wait_for_timeout(1000)
    f.page.goto("about:blank")
    f.step("take a portable backup")
    backup = str(RUN / "backup")
    mentis(w, f, "backup", "create", "--config", config, "--dest", backup, "--portable")
    mentis(w, f, "backup", "verify", "--backup", backup, "--config", config)
    f.step("interrupt the restore")
    stop_server()
    held = sorted((brain / "artifacts" / "sha256").glob("??/*"))
    if not held:
        start_server()
        raise Goal("the Brain holds no stored file")
    # A file where a stored file's directory belongs: the restore moves the Brain aside, then
    # cannot put that file back, and stops there.
    obstacle = held[0].parent
    shutil.rmtree(obstacle)
    obstacle.write_text("in the way", encoding="utf-8")
    plan = json.loads(mentis(w, f, "backup", "restore-plan", "--backup", backup, "--config", config))
    mentis(w, f, "backup", "restore", "--backup", backup, "--config", config,
           "--confirm", plan["digest"], fails=True)
    marker = brain / ".mentis.restoring"
    if not marker.exists():
        start_server(expected=False)
        raise Goal("the failed restore left no interrupted-restore marker (see cli.log)")
    restore = json.loads(marker.read_text(encoding="utf-8"))["quarantine_id"]
    f.step("an interrupted Brain is not served or discarded")
    if start_server(expected=False):
        f.notes.append("goal: the server serves a Brain in the middle of an interrupted restore")
        stop_server()
    mentis(w, f, "backup", "discard-quarantine", "--config", config, "--id", restore,
           "--confirm", restore, fails=True)
    f.step("continue the restore")
    obstacle.unlink()
    mentis(w, f, "backup", "resume", "--config", config, "--id", restore)
    mentis(w, f, "backup", "list", "--config", config)
    if marker.exists():
        raise Goal("the continued restore left the interrupted-restore marker")
    start_server()
    f.step("the owner reads the restored Brain")
    f.page.context.clear_cookies()
    signed = f.api.post(BASE + "/api/owner/login", data={"passphrase": PASSPHRASE}, headers=HEADERS)
    if not signed.ok:
        raise Goal(f"the owner cannot sign in after the restore: {signed.status}")
    f.open()
    picture = f.article(words).locator("img").first
    expect(picture).to_be_visible()
    f.page.wait_for_timeout(1500)
    if not picture.evaluate("i => i.complete && i.naturalWidth > 0"):
        f.notes.append("goal: the restored file is a broken image")
    f.page.goto("about:blank")
    f.step("discard what the restore set aside")
    stop_server()
    mentis(w, f, "backup", "discard-quarantine", "--config", config, "--id", restore,
           "--confirm", restore)
    start_server()
    f.open()
    expect(f.article(words)).to_be_visible()


#: In the order they run. The flows share one Brain: the attachment comes late, because a picture
#: the core can't serve would be asked for by every later page of that Conversation, and the one
#: that deletes a Conversation comes after the other owner flows; the interrupted restore, which
#: stops and restarts the server, is last.
FLOWS = [
    ("page-load", page_load), ("post", post), ("ask-agent", ask_agent),
    ("needs-you", needs_you), ("adopt-proposal", adopt_proposal), ("form", form),
    ("activity", activity), ("brain-record", brain_record), ("manage-brain", manage_brain),
    ("sources", sources), ("3d-brain", space), ("instructions", instructions),
    ("conversations", conversations), ("topic", topic), ("export", export),
    ("attachment", attachment),
    ("danger-zone", danger_zone), ("refusals", refusals), ("agent-overview", agent_overview),
    ("agent-refused", agent_refused), ("agent-bridge", agent_bridge),
    ("interrupted-restore", interrupted_restore),
]


def first_line(failed: BaseException) -> str:
    lines = [line.strip() for line in str(failed).splitlines() if line.strip()]
    waiting = next((line for line in lines if "waiting for" in line), "")
    return " | ".join(x for x in (lines[0] if lines else type(failed).__name__, waiting) if x)[:400]


def python_processes(server: int) -> list[str]:
    """The Python processes in the server's process group that are not the stand-in runtime."""
    listed = subprocess.run(["ps", "-eo", "pgid=,pid=,args="], capture_output=True, text=True, check=True).stdout
    found = []
    for line in listed.splitlines():
        group, pid, command = line.split(None, 2)
        program = command.split()[0].rsplit("/", 1)[-1]
        if int(group) == server and program.startswith("python") and "ui_stand_in.py" not in command:
            found.append(f"{pid} {command[:200]}")
    return found


def report(out: pathlib.Path, results: list[dict], python: list[str], seconds: float,
           partial: bool) -> None:
    mode = ("REFERENCE (Python-attached server)" if ORACLE else
            "DIAGNOSIS, NOT ACCEPTANCE (the client supplied the Brain binding read)" if SUPPLY_BINDING else
            "acceptance of the Python-free core")
    if partial:
        mode = f"PARTIAL ({len(results)} of {len(FLOWS)} flows), NOT AN ACCEPTANCE: {mode}"
    failed = [r for r in results if not r["passed"]]
    lines = [f"# UI acceptance: {mode}", "",
             f"Commit `{os.environ.get('COMMIT', '?')}`. {len(results) - len(failed)} of {len(results)} "
             f"flows passed in {seconds:.0f} s.", ""]
    if not ORACLE:
        lines += ["Python under the server (besides the stand-in runtime): "
                  + ("none." if not python else "; ".join(python)), ""]
    lines += ["| Flow | Result | Stopped at / goal not reached | 5xx | unlisted 4xx |",
              "|---|---|---|---|---|"]
    for r in results:
        goals = "; ".join(n[len("goal: "):] for n in r["notes"] if n.startswith("goal:"))
        lines.append(f"| {r['flow']} | {'pass' if r['passed'] else '**FAIL**'} | "
                     f"{goals.replace('|', '/')[:300]} | {len(r['refused'])} | {len(r['other'])} |")
    gaps: dict[tuple[str, str, str], set[str]] = {}
    for r in results:
        for row in r["refused"] + r["other"]:
            path = re.sub(r"(ent|opr|adm|dlv|col|run)-[0-9a-f]+", r"<\1>", row["path"].split("?")[0])
            gaps.setdefault((row["lane"], f"{row['method']} {path}", f"{row['status']} {row['kind']}"), set()).add(r["flow"])
    lines += ["", "## Refused requests by lane area", ""]
    if gaps:
        lines += ["| Lane | Request | Answer | Flows |", "|---|---|---|---|"]
        lines += [f"| {k[0]} | `{k[1]}` | {k[2]} | {', '.join(sorted(v))} |" for k, v in sorted(gaps.items())]
    else:
        lines.append("None.")
    sent = sorted({f"- {row['method']} {row['path']} ({row['kind']}): `{row['sent']}`"
                   for r in results for row in r["refused"] + r["other"] if row["sent"]})
    if sent:
        lines += ["", "## What the refused writes sent", ""] + sent[:40]
    for title, key in (("A page said \"Nothing was sent\"", "said"), ("Notes", "notes"),
                       ("4xx answers listed as expected", "allowed"), ("Page errors (not judged)", "page_errors")):
        rows = []
        for r in results:
            for item in r[key]:
                if key == "allowed":
                    item = f"{item['status']} {item['method']} {item['path']} {item['kind']}"
                rows.append(f"- {r['flow']}: {item}")
        if rows:
            lines += ["", f"## {title}", ""] + rows[:80]
    (out / "report.md").write_text("\n".join(lines) + "\n", encoding="utf-8")
    (out / "report.json").write_text(json.dumps(
        {"commit": os.environ.get("COMMIT"), "mode": mode, "python": python, "flows": results}, indent=1),
        encoding="utf-8")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", required=True, type=pathlib.Path)
    parser.add_argument("--server-pid", type=int)
    parser.add_argument("--only", default="")
    given = parser.parse_args()
    only = {x for x in given.only.split(",") if x}
    partial = bool(only) and len(only) < len(FLOWS)
    unknown = only - {name for name, _ in FLOWS}
    if unknown:
        parser.error(f"no such flow: {', '.join(sorted(unknown))}")
    started, results = time.monotonic(), []
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch()
        world = World(browser, given.out)
        for name, run in FLOWS:
            if only and name not in only:
                continue
            context = world.context()
            flow = Flow(world, name, context, judge_page_load=name == "page-load")
            try:
                run(flow, world)
                flow.page.wait_for_timeout(1000)
            except Exception as failed:  # noqa: BLE001 -- every failure is the flow's result
                flow.notes.append(f"goal: at '{flow.at}': {first_line(failed)}")
                (given.out / "flows" / name).mkdir(parents=True, exist_ok=True)
                (given.out / "flows" / name / "error.txt").write_text(traceback.format_exc(), encoding="utf-8")
            flow.judge_door()
            flow.look()
            flow.keep()
            context.close()
            results.append({"flow": name, "passed": flow.passed, "refused": flow.refused, "said": flow.said,
                            "notes": flow.notes, "other": flow.other, "allowed": flow.allowed, "page_errors": flow.page_errors})
            print(f"{'pass' if flow.passed else 'FAIL'}  {name}", flush=True)
            for note in flow.notes:
                if note.startswith("goal:"):
                    print(f"      {note[:300]}", flush=True)
            for row in sorted({(r['status'], r['method'], r['path'].split('?')[0], r['lane'])
                               for r in flow.refused + flow.other}):
                print("      ", *row, flush=True)
        browser.close()
    # The interrupted restore restarts the server: the group to look at is the one serving now.
    held = RUN.parent / "server.pid"
    server = int(held.read_text()) if held.exists() else given.server_pid
    python = [] if ORACLE or not server else python_processes(server)
    report(given.out, results, python, time.monotonic() - started, partial)
    failed = [r["flow"] for r in results if not r["passed"]]
    print(f"\n{len(results) - len(failed)} of {len(results)} passed; report: {given.out / 'report.md'}")
    if python:
        print("Python processes under the Python-free server:", python)
    if failed or python:
        return 1
    if partial:
        print("PARTIAL: only a subset ran; this is not an acceptance")
        return 3
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except SystemExit:
        raise
    except BaseException:  # noqa: BLE001
        traceback.print_exc()
        sys.exit(2)
