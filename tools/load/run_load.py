"""MEASUREMENT ONLY. The load harness every Rust-first increment is measured with (lane F).

    python tools\\load\\run_load.py --levels 1 --duration 90            # validation (1 agent)
    python tools\\load\\run_load.py --levels 4,8,16 --duration 300      # the coordinator's levels

Against a RUNNING environment (TEST, http://127.0.0.1:8780), never one it starts. It refuses
DAY-TO-DAY: port 8760, or any server whose Brain is DAY-TO-DAY's.

Three lanes run together at each level, and each is measured on its own:

* **agent** -- N simulated agents through the real door. Each holds a real worker grant from the
  server's own grant table: `POST /api/worker/session` (the hand-started-session route, the one
  the machine-wide MCP bridge uses), and every call is `POST /api/worker` with the grant in
  `X-Mentis-Worker`, the body `mentis.worker`'s bridge sends (`{corpus, op, args}`). Each agent
  opens its own Conversation, then works in cycles the way a run does: `record_request` (the work
  it carries), a run's worth of calls drawn from `mix.json` (the op mix and the time between calls
  sampled read-only from DAY-TO-DAY), then `record_outcome` (what `respond` is for a session).
  Every write carries an `op_key`; a write whose answer is lost is resent under its key before the
  next call (as `mentis.outbox` does), and `--resend` of writes are deliberately sent twice.
  WHAT A SESSION GRANT CANNOT DO (`worker.SESSION_CARRIED`): `respond`, `await_work`,
  `request_decision`, `read_artifact`, `return_artifact`, `record_verdict` and the like need a
  dispatched run's grant, which only `agents_perform` mints, for a run MARS really starts. They are
  not sent; `respond` is replayed as `record_outcome`. `delegate` is sent only with
  `--allow-dispatch`, because every delegation dispatches a run: on TEST with agents on that is a
  real Claude/Codex/Antigravity/Kimi session. Run delegate-bearing levels on TEST with agents off
  (`environments.json` `"agents": false`: dispatch fails before start and is recorded as failed);
  the harness checks `/api/capacity` lists no runtime. The report lists the share of the sampled
  mix that was replayed, substituted and left out.
* **ui** -- Quiet Chat clients at human pace: opening the app (identity, participants, the
  Conversation list, needs-you), opening a Conversation (`?batch=30`, latest, its Turns), a
  thread view, needs-you items, and `/api/pulse?since=` every 1.2 s. Each request and each whole
  navigation (end to end) is timed.
* **api** -- external consumers of the public HTTP API: readers (`/api/activity`, a Conversation)
  and writers posting record-only Turns (`POST /api/conversations/<id>/turns`, keyed by `op`) into
  the harness's own Conversation. Record-only never dispatches.

Measured per level and lane: p50/p95/p99 latency, throughput, failures by kind (HTTP 503, other
HTTP errors, timeouts, connection errors, door refusals), backend CPU and RSS (front, Python, MARS,
sampled from `run/launch.json`'s processes), the front's own per-route counters from `front.log`
(forwarded, busy, client gone), and correctness after the run: the record's hash chains
(`mentis.spine.backup._chain`, read-only) and every keyed write the harness sent recorded exactly
once (`operation-keyed`).

`--workload write` replaces the agents' sampled mix with the write-heavy workload (`WriteAgent`):
concurrent keyed writes, contention (`--contend`: one Conversation, one request, one contested
lease), clients abandoning writes mid-flight, deliberately refused writes and resends after lost
answers. Its integrity check is stricter: each keyed write at most once, exactly once when it (or
its resend) was answered, never when it was refused, and no partial groups (every id an answer
names exists).

Also per level: SQLite contention seen from outside (the WAL's size and resets, a read-only
reader's latency, the backend log's `database is locked`), the backend's GIL (py-spy `--gil
--nonblocking`, if `C:\\Work\\Mentis-test-venv\\Scripts\\py-spy.exe` is there), and a summary
across levels naming the knee: the first level where a lane's p95 doubles or unasked-for
failures pass 1%, with the evidence at that level.

THE PRODUCTION GUARD: DAY-TO-DAY shares the machine and comes first. Before the run its pulse and
one ordinary read are measured three times; during the run every 10 s. Over 2x the baseline
(floored at 100 ms), any 503 or any timeout stops the run at once, and the report says why.

Writes go to the environment's record: open Conversations named `load harness ...`, requests and
outcomes in them, leases (ended with the session), record-only Turns. Nothing else.
"""
import argparse, collections, http.client, json, math, os, pathlib, random, sqlite3, sys, threading, time, uuid
import urllib.parse

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parent.parent
DAY_TO_DAY_PORT = 8760
DAY_TO_DAY_BRAIN = pathlib.Path(os.environ.get("LOCALAPPDATA", r"C:\Users\bhill\AppData\Local")) / "Mentis" / "Mark-IV" / "brain"
CLIENT = {"X-Mentis-Client": "1"}
WORKER = "X-Mentis-Worker"
AGENT_TIMEOUT_S = 30          # worker.ASK_TIMEOUT_S: what a bridge waits
UI_TIMEOUT_S = 60
PULSE_S = 1.2                 # identity/activity.ts: the pulse beat
WORDS = ["load", "magnet", "review", "brain", "delivery", "source", "topic", "release", "rust", "pulse"]

#: What each op of the sampled mix becomes for a session-grant agent.
DIRECT = {"resolve", "claim_resource", "release_resource", "record_discovered_work", "orient", "find",
          "history", "resources", "work_overview", "owner_decisions", "capabilities", "brief", "recall",
          "kinds", "governed", "record_outcome"}
#: Each task begins with `record_request` and ends with `record_outcome` (a sampled `respond` or
#: `record_outcome` ends it early), so neither is drawn mid-task.
SUBSTITUTED = {"respond": "record_outcome"}
DISPATCHING = {"delegate"}
WHY_LEFT_OUT = {
    "read_artifact": "carried (a dispatched run's grant)", "return_artifact": "carried",
    "record_verdict": "carried", "await_work": "carried", "request_decision": "carried",
    "answer": "carried", "arm_detached": "carried", "timer": "carried", "request_input": "carried",
    "record_material": "writes material into TEST's governance lists",
    "challenge": "opens disputes in TEST's record", "summon_participant": "creates Participants in TEST",
    "check_rendering": "needs a rendering to check", "attach_follow_up": "a follow-up on real work",
    "sources": "source reads, not in the agent hot path",
}
WRITES = {"claim_resource", "release_resource", "record_discovered_work", "record_outcome",
          "record_request", "delegate", "open_conversation"}


# -- recording ----------------------------------------------------------------------------------

class Recorder:
    """Every request: (lane, name, start, ms, kind). kind: ok | http503 | http4xx | http5xx |
    timeout | conn | refused (the door said no, 403) | error (answered 200 with `error`)."""

    def __init__(self):
        self.rows, self.lock = [], threading.Lock()
        self.notes = collections.Counter()

    def add(self, lane, name, start, ms, kind):
        with self.lock:
            self.rows.append((lane, name, start, ms, kind))

    def note(self, what, n=1):
        with self.lock:
            self.notes[what] += n


def ask(base, method, path, body=None, headers=None, timeout=30):
    """One request on a fresh connection: (status | None, parsed body | None, ms, kind)."""
    u = urllib.parse.urlsplit(base)
    c = http.client.HTTPConnection(u.hostname, u.port, timeout=timeout)
    data = json.dumps(body).encode() if body is not None else None
    hdrs = dict(CLIENT, **(headers or {}))
    if data is not None:
        hdrs["Content-Type"] = "application/json"
    t = time.perf_counter()
    try:
        c.request(method, path, body=data, headers=hdrs)
        r = c.getresponse()
        raw = r.read()
        ms = (time.perf_counter() - t) * 1000
        try:
            doc = json.loads(raw) if raw else None
        except ValueError:
            doc = None
        st = r.status
        if st == 200:
            kind = "error" if isinstance(doc, dict) and doc.get("error") else "ok"
        elif st == 503:
            kind = "http503"
        elif st == 403:
            kind = "refused"
        else:
            kind = "http4xx" if st < 500 else "http5xx"
        return st, doc, ms, kind
    except TimeoutError:
        return None, None, (time.perf_counter() - t) * 1000, "timeout"
    except OSError as e:
        kind = "timeout" if "timed out" in str(e) else "conn"
        return None, None, (time.perf_counter() - t) * 1000, kind
    except http.client.HTTPException:
        return None, None, (time.perf_counter() - t) * 1000, "conn"
    finally:
        c.close()


# -- the agent lane -----------------------------------------------------------------------------

class Agent(threading.Thread):
    def __init__(self, h, i):
        super().__init__(daemon=True, name=f"agent-{i}")
        self.h, self.i, self.rnd = h, i, random.Random(h.seed * 1000 + i)
        self.grant = self.conversation = self.expectation = None
        self.leases, self.kept, self.keys, self.recovered = [], [], [], []
        self.calls_left = 0

    def call(self, op, args, *, name=None, key=True, timeout=AGENT_TIMEOUT_S, grant=None, kind_of=None):
        """One worker call. `timeout` short of the answer is a client ABANDONING the request: the
        write is kept and resent under its key before the next call (`mentis.outbox`).
        `kind_of` names the write's family for the integrity check (abandoned, invalid, ...)."""
        grant = grant or self.grant
        if key and (op in WRITES or kind_of):
            args = dict(args, op_key=f"{self.h.run_id}-a{self.i}-{uuid.uuid4().hex[:12]}")
        body = {"corpus": self.h.corpus, "op": op, "args": args}
        # THE OUTBOX: a write whose answer was lost goes again, under its key, before this call.
        for kept, kgrant in self.kept[:]:
            st, doc, ms, kind = ask(self.h.base, "POST", "/api/worker", kept, {WORKER: kgrant}, AGENT_TIMEOUT_S)
            self.h.rec.add("agent", kept["op"] + ":resend-lost", time.time(), ms, kind)
            self.kept.remove((kept, kgrant))
            self.recovered.append((kept["args"]["op_key"], kind))
            if kind == "timeout":
                break
        start = time.time()
        st, doc, ms, kind = ask(self.h.base, "POST", "/api/worker", body, {WORKER: grant}, timeout)
        self.h.rec.add("agent", name or op, start, ms, kind)
        if "op_key" in args:
            self.keys.append((op, args["op_key"], kind, kind_of or "ordinary"))
            if kind == "timeout":
                self.kept.append((body, grant))
            elif kind == "ok" and self.rnd.random() < self.h.resend:
                st2, doc2, ms2, kind2 = ask(self.h.base, "POST", "/api/worker", body, {WORKER: grant}, AGENT_TIMEOUT_S)
                self.h.rec.add("agent", op + ":resend", time.time(), ms2, kind2)
                same = kind2 == "ok" and _same_answer(doc, doc2)
                self.h.rec.note("resend_same_answer" if same else "resend_different_answer")
        if kind != "ok" and not kind_of:
            self.h.rec.note(f"agent {op} {kind}: {str((doc or {}).get('error') or st)[:160]}")
        return doc if kind == "ok" else None

    def setup(self):
        st, doc, ms, kind = ask(self.h.base, "POST", "/api/worker/session",
                                {"runtime": f"LoadAgent{self.i}", "corpus": self.h.corpus}, None, 60)
        self.h.rec.add("agent", "session-grant", time.time(), ms, kind)
        if kind != "ok" or not doc.get("grant"):
            raise RuntimeError(f"no grant for agent {self.i}: {st} {doc}")
        self.grant, self.participant = doc["grant"], doc["participant"]
        got = self.call("open_conversation", {"name": f"load harness {self.h.run_id} agent {self.i}",
                                              "about": "load harness (tools/load): measurement traffic"})
        self.conversation = (got or {}).get("conversation")
        if not self.conversation:
            raise RuntimeError(f"agent {self.i} could not open a Conversation")
        self.h.conversations.append(self.conversation)

    def begin_task(self):
        got = self.call("record_request", {"conversation": self.conversation,
                                           "text": f"load harness task {uuid.uuid4().hex[:8]}: measure the door"})
        self.expectation = (got or {}).get("expectation")
        mean = self.h.mix["calls_per_execution"]["p50"] or 14
        self.calls_left = max(3, min(int(self.rnd.expovariate(1 / mean)) + 1, 120))

    def end_task(self):
        if self.expectation:
            self.call("record_outcome", {"expectation": self.expectation, "result": "done",
                                         "outcome": "load harness task finished"})
        self.expectation = None

    def args_for(self, op):
        h, r = self.h, self.rnd
        if op == "resolve":
            pool = h.refs + h.conversations + ([self.expectation] if self.expectation else [])
            return {"ref": r.choice(pool)}
        if op == "find":
            return {"q": r.choice(WORDS), "limit": 12}
        if op == "history":
            return {"conversation": r.choice([self.conversation] + h.read_convs), "limit": 50}
        if op in ("brief", "owner_decisions"):
            return {"conversation": self.conversation}
        if op == "recall":
            return {"work": "load harness: " + r.choice(WORDS), "conversation": self.conversation}
        if op == "work_overview":
            return {}
        if op == "claim_resource":
            kind, ttl = r.choice(h.claim_shapes)
            # A lease names an absolute path; this one is under the environment's workspace and
            # need not exist (`leases._windows_key`).
            name = h.env_dir / "workspace" / "load-harness" / h.run_id / f"agent{self.i}" / uuid.uuid4().hex[:6]
            return {"kind": kind, "name": str(name),
                    "mode": "exclusive", "ttl_s": ttl, "purpose": "load harness"}
        if op == "release_resource":
            return {"lease": self.leases.pop(r.randrange(len(self.leases))), "because": "load harness"}
        if op == "record_discovered_work":
            return {"work": f"load harness found work {uuid.uuid4().hex[:6]}", "under": self.expectation,
                    "because": "load harness"}
        if op == "delegate":
            return {"participant": h.delegate_to, "work": "load harness delegated work",
                    "under": self.expectation, "conversation": self.conversation}
        return {}

    def one_call(self):
        op = self.h.pick(self.rnd)
        op = SUBSTITUTED.get(op, op)
        if op == "release_resource" and not self.leases:
            op = "claim_resource"
        if op == "record_outcome":       # what `respond` is: the task ends here
            self.calls_left = 0
            return
        got = self.call(op, self.args_for(op))
        if op == "claim_resource" and got and got.get("lease"):
            self.leases.append(got["lease"])

    def run(self):
        try:
            self.setup()
        except Exception as e:                                   # noqa: BLE001
            self.h.rec.note(f"agent setup failed: {e}"[:300])
            return
        while not self.h.stop.is_set():
            self.begin_task()
            while self.calls_left > 0 and not self.h.stop.is_set():
                gap = min(self.rnd.choice(self.h.gaps), self.h.gap_cap) * self.h.pace
                if self.h.stop.wait(gap):
                    break
                self.one_call()
                self.calls_left -= 1
            self.end_task()

    def teardown(self):
        if self.grant:
            st, doc, ms, kind = ask(self.h.base, "POST", "/api/worker/session/end",
                                    {"grant": self.grant, "corpus": self.h.corpus}, None, 60)
            self.h.rec.add("agent", "session-end", time.time(), ms, kind)


class WriteAgent(Agent):
    """THE WRITE-HEAVY WORKLOAD (`--workload write`): keyed writes through the same door, fast, with
    what goes wrong in real use done on purpose.

    - concurrent keyed writes: record_request, record_outcome, contribute, record_discovered_work,
      claim_resource / release_resource;
    - contention (`--contend`): every agent writes into ONE Conversation under ONE session grant
      (one Participant issuing parallel calls, as a run with parallel tool calls does), much of it
      under ONE shared request, and all agents claim ONE path exclusively with their own grants;
    - cancellation: a write sent with a client timeout of 10-250 ms, the client hanging up before
      the answer; two of three are resent under their key before the next call (recovery, as
      `mentis.outbox` does), one of three never is;
    - failed writes: an op this grant may not call (`respond`), an op that does not exist, an
      invalid result, a relative lease path -- each keyed, and each must leave nothing recorded.
    """

    OPS = (("record_request", 3), ("record_outcome", 2), ("contribute", 3), ("record_discovered_work", 2),
           ("claim_resource", 2), ("release_resource", 2), ("contended_claim", 2), ("abandon", 1),
           ("invalid", 1))

    def setup(self):
        super().setup()
        self.wgrant, self.open = self.grant, []
        h = self.h
        if h.contend:
            if self.i == 0:
                got = self.call("record_request", {"conversation": self.conversation,
                                                   "text": f"load harness {h.run_id}: the contended request"})
                h.hot = {"grant": self.grant, "conversation": self.conversation,
                         "expectation": (got or {}).get("expectation")}
                h.hot_ready.set()
            elif not h.hot_ready.wait(120) or not h.hot:
                raise RuntimeError("the contended Conversation was never opened")
            self.wgrant, self.conversation = h.hot["grant"], h.hot["conversation"]

    def under(self):
        h = self.h
        if h.contend and h.hot.get("expectation") and self.rnd.random() < 0.5:
            return h.hot["expectation"]
        return self.rnd.choice(self.open) if self.open else None

    def write(self, op, args, **kw):
        return self.call(op, args, grant=kw.pop("grant", self.wgrant), **kw)

    def one_write(self):
        r, h = self.rnd, self.h
        x = r.random() * sum(w for _, w in self.OPS)
        for op, w in self.OPS:
            x -= w
            if x < 0:
                break
        if op in ("record_outcome", "contribute", "record_discovered_work") and not self.open:
            op = "record_request"
        if op == "release_resource" and not self.leases:
            op = "claim_resource"
        if op == "record_request":
            got = self.write("record_request", {"conversation": self.conversation,
                                                "text": f"load harness write {uuid.uuid4().hex[:8]}"})
            if got and got.get("expectation"):
                self.open.append(got["expectation"])
        elif op == "record_outcome":
            exp = self.open.pop(r.randrange(len(self.open)))
            self.write("record_outcome", {"expectation": exp, "result": r.choice(["done", "partial", "blocked"]),
                                          "outcome": "load harness outcome"})
        elif op == "contribute":
            self.write("contribute", {"kind": "observation", "text": f"load harness observation {uuid.uuid4().hex[:8]}",
                                      "under": self.under()})
        elif op == "record_discovered_work":
            self.write("record_discovered_work", {"work": f"load harness side work {uuid.uuid4().hex[:6]}",
                                                  "under": self.under(), "because": "load harness"})
        elif op == "claim_resource":
            got = self.call("claim_resource", self.args_for("claim_resource"))
            if got and got.get("lease"):
                self.leases.append(got["lease"])
        elif op == "release_resource":
            self.call("release_resource", self.args_for("release_resource"))
        elif op == "contended_claim":
            name = h.env_dir / "workspace" / "load-harness" / h.run_id / "contended"
            got = self.call("claim_resource", {"kind": "path", "name": str(name), "mode": "exclusive",
                                               "ttl_s": 60, "purpose": "load harness contention"},
                            name="claim_resource:contended")
            if got and got.get("lease"):
                self.leases.append(got["lease"])
                h.rec.note("contended claim won")
            elif got is not None:
                h.rec.note("contended claim answered without a lease")
        elif op == "abandon":
            gone = r.random() < 1 / 3
            what = r.choice(["record_request", "contribute"]) if self.open else "record_request"
            args = ({"conversation": self.conversation, "text": f"load harness abandoned {uuid.uuid4().hex[:8]}"}
                    if what == "record_request" else
                    {"kind": "observation", "text": f"load harness abandoned {uuid.uuid4().hex[:8]}", "under": self.under()})
            self.write(what, args, name=what + ":abandoned", timeout=r.uniform(0.01, 0.25),
                       kind_of="abandoned-gone" if gone else "abandoned")
            if gone:
                self.kept = [(b, g) for b, g in self.kept if b["args"].get("op_key") != self.keys[-1][1]]
        elif op == "invalid":
            which = r.choice(["respond", "no_such_op", "bad_result", "relative_lease"])
            if which == "respond":
                self.write("respond", {"text": "load harness: a session may not respond"}, name="invalid:respond", kind_of="invalid")
            elif which == "no_such_op":
                self.write("load_harness_no_such_op", {}, name="invalid:no-such-op", kind_of="invalid")
            elif which == "bad_result":
                self.write("record_outcome", {"expectation": self.under() or "ent-000000000000", "result": "bogus",
                                              "outcome": "x"}, name="invalid:bad-result", kind_of="invalid")
            else:
                self.call("claim_resource", {"kind": "path", "name": "relative/path", "mode": "exclusive"},
                          name="invalid:relative-lease", kind_of="invalid")

    def run(self):
        try:
            self.setup()
        except Exception as e:                                   # noqa: BLE001
            self.h.rec.note(f"agent setup failed: {e}"[:300])
            return
        while not self.h.stop.wait(self.rnd.expovariate(1 / self.h.write_gap)):
            self.one_write()
        if self.h.contend and self.i == 0 and (self.h.hot or {}).get("expectation"):
            self.open.append(self.h.hot["expectation"])
        for exp in self.open:              # what it opened, it closes
            self.write("record_outcome", {"expectation": exp, "result": "done", "outcome": "load harness: level ended"})


def _same_answer(a, b):
    """A replayed key answers what the first send answered (opkeys): compare what both carry."""
    if not (isinstance(a, dict) and isinstance(b, dict)):
        return a == b
    keys = (set(a) & set(b)) - {"warnings", "note", "replayed"}
    return all(a[k] == b[k] for k in keys)


# -- the UI lane --------------------------------------------------------------------------------

class UiProbe(threading.Thread):
    """A person with Quiet Chat open: the pulse every 1.2 s, and a navigation every so often."""

    def __init__(self, h, i):
        super().__init__(daemon=True, name=f"ui-{i}")
        self.h, self.i, self.rnd = h, i, random.Random(h.seed * 7000 + i)
        self.token = None

    def get(self, name, path):
        start = time.time()
        st, doc, ms, kind = ask(self.h.base, "GET", path, None, None, UI_TIMEOUT_S)
        self.h.rec.add("ui", name, start, ms, kind)
        return doc if kind == "ok" else None

    def navigation(self, name, steps):
        start, t = time.time(), time.perf_counter()
        ok = all([self.get(n, p) is not None for n, p in steps])
        self.h.rec.add("ui", "nav:" + name, start, (time.perf_counter() - t) * 1000, "ok" if ok else "error")

    def open_app(self):
        self.navigation("open-app", [
            ("brain-identity", "/api/brain?identity=1"),
            ("participants", "/fluid/api/participants?limit=500"),
            ("conversation-list", "/fluid/api/conversations?activity=1&limit=40&state=active"),
            ("home-needs-you", "/fluid/api/home/needs-you"),
            ("needs-you-items", "/fluid/api/needs-you/items")])

    def open_conversation(self):
        c = self.rnd.choice(self.h.read_convs)
        start, t = time.time(), time.perf_counter()
        doc = self.get("conversation-fields", f"/api/conversations/{c}?batch=30")
        ok = doc is not None
        turns = (doc or {}).get("turns") or []
        ids = [x["id"] for x in turns[-8:]]
        ok &= self.get("latest", f"/fluid/api/latest?conversation={c}") is not None
        if ids:
            ok &= self.get("turns", "/api/turns?ids=" + ",".join(ids)) is not None
        self.h.rec.add("ui", "nav:open-conversation", start, (time.perf_counter() - t) * 1000, "ok" if ok else "error")
        roots = [x.get("root") or x["id"] for x in turns if x.get("thread_replies")] or [x["id"] for x in turns]
        if roots and self.rnd.random() < 0.6:
            self.navigation("open-thread", [("thread-view", f"/api/conversations/{c}/thread/{self.rnd.choice(roots)}")])

    def run(self):
        self.open_app()
        next_nav = time.time() + self.rnd.uniform(3, 10)
        while not self.h.stop.is_set():
            doc = self.get("pulse", "/api/pulse" + (f"?since={urllib.parse.quote(self.token)}" if self.token else ""))
            if doc:
                self.token = doc.get("token") or self.token
            if time.time() >= next_nav:
                self.rnd.choice([self.open_conversation, self.open_conversation,
                                 lambda: self.navigation("needs-you", [("needs-you-items", "/fluid/api/needs-you/items")]),
                                 lambda: self.navigation("conversation-list", [
                                     ("conversation-list", "/fluid/api/conversations?activity=1&limit=40&state=active")])])()
                next_nav = time.time() + self.rnd.uniform(*self.h.ui_think)
            self.h.stop.wait(PULSE_S)


# -- the Operations lane ------------------------------------------------------------------------

class OpsViewer(threading.Thread):
    """A person with Operations open (quiet2/ops): the board's snapshot every `--ops-every` s (the
    poller's 30 s; `window=48h&limit=60&enrich=1`, source.ts), an Inspector opened on one of its
    items now and then (`/api/work/<expectation>`, Inspector.tsx), and the reads Quiet makes beside
    it: a Conversation's work (`/api/work?conversation=`, workHere.ts), `/api/working` and
    `/api/activity` (presence)."""

    def __init__(self, h, i):
        super().__init__(daemon=True, name=f"ops-{i}")
        self.h, self.i, self.rnd = h, i, random.Random(h.seed * 11000 + i)
        self.items = []

    def get(self, name, path):
        start = time.time()
        st, doc, ms, kind = ask(self.h.base, "GET", path, None, None, UI_TIMEOUT_S)
        self.h.rec.add("ops", name, start, ms, kind)
        return doc if kind == "ok" else None

    def board(self):
        doc = self.get("ops-board", "/fluid/api/operations/board?window=48h&limit=60&enrich=1")
        items = ((doc or {}).get("mentis") or {}).get("items") or []
        got = [x.get("expectation") for x in items if isinstance(x, dict) and x.get("expectation")]
        if got:
            self.items = got

    def run(self):
        h = self.h
        next_board = time.time() + self.rnd.uniform(0, 3)
        while not h.stop.is_set():
            if time.time() >= next_board:
                self.board()
                next_board = time.time() + h.ops_every
            r = self.rnd.random()
            if self.items and r < 0.45:
                self.get("work-detail", "/api/work/" + urllib.parse.quote(self.rnd.choice(self.items), safe=""))
            elif r < 0.7:
                c = self.rnd.choice(h.read_convs)
                self.get("work-conversation", f"/api/work?conversation={urllib.parse.quote(c)}")
            elif r < 0.85:
                self.get("working", "/api/working")
            else:
                self.get("activity", "/api/activity")
            h.stop.wait(self.rnd.uniform(*h.ops_think))


# -- the external API lane ----------------------------------------------------------------------

class ApiClient(threading.Thread):
    def __init__(self, h, i, writer):
        super().__init__(daemon=True, name=f"api-{'w' if writer else 'r'}{i}")
        self.h, self.i, self.writer, self.rnd = h, i, writer, random.Random(h.seed * 9000 + i)

    def run(self):
        h = self.h
        while not h.stop.wait(h.write_every if self.writer else h.read_every):
            start = time.time()
            if self.writer:
                key = f"{h.run_id}-w{self.i}-{uuid.uuid4().hex[:12]}"
                body = {"author": h.owner, "text": f"load harness record-only post {key}",
                        "action": "record-only", "op": key}
                st, doc, ms, kind = ask(h.base, "POST", f"/api/conversations/{h.api_conversation}/turns", body, None, UI_TIMEOUT_S)
                h.rec.add("api", "post-turn", start, ms, kind)
                h.post_keys.append((key, kind))
                if kind == "ok" and self.rnd.random() < h.resend:
                    st2, doc2, ms2, kind2 = ask(h.base, "POST", f"/api/conversations/{h.api_conversation}/turns", body, None, UI_TIMEOUT_S)
                    h.rec.add("api", "post-turn:resend", time.time(), ms2, kind2)
                    same = kind2 == "ok" and (doc or {}).get("turn") == (doc2 or {}).get("turn")
                    h.rec.note("post_resend_same_turn" if same else "post_resend_different")
                if kind != "ok":
                    h.rec.note(f"api post {kind}: {str((doc or {}).get('error') or st)[:160]}")
            else:
                if self.rnd.random() < 0.5:
                    st, doc, ms, kind = ask(h.base, "GET", "/api/activity?limit=50", None, None, UI_TIMEOUT_S)
                    h.rec.add("api", "read-activity", start, ms, kind)
                else:
                    st, doc, ms, kind = ask(h.base, "GET", f"/api/conversations/{h.api_conversation}?batch=30", None, None, UI_TIMEOUT_S)
                    h.rec.add("api", "read-conversation", start, ms, kind)


# -- process sampling and the front's counters --------------------------------------------------

class Sampler(threading.Thread):
    def __init__(self, h, every=2.0):
        super().__init__(daemon=True, name="sampler")
        self.h, self.every, self.samples = h, every, []
        self.done = threading.Event()      # its own: a level's stop is not the sampler's
        #: Each time the environment's processes changed under the run (a redeploy, a restart):
        #: {at, before, after, gap_s}, gap_s being the time since the last sample that found them.
        self.restarts = []

    def roots(self):
        try:
            launch = json.loads((self.h.env_dir / "run" / "launch.json").read_text(encoding="utf-8"))
            return {"front": launch["front"]["pid"], "python": launch["python"]["pid"]}
        except (OSError, ValueError, KeyError):
            return {}

    def run(self):
        try:
            import psutil
        except ImportError:
            self.h.rec.note("no psutil: CPU and RSS not sampled")
            return
        procs, roots, last_seen = {}, None, None
        while not self.done.is_set():
            # RE-READ EVERY SAMPLE: a redeploy mid-run gives new pids, and sampling the old ones
            # would report nothing at all for the rest of the run.
            now_roots = self.roots()
            if roots and now_roots and now_roots != roots:
                self.restarts.append({"at": time.time(), "before": roots, "after": now_roots,
                                      "gap_s": round(time.time() - last_seen, 1) if last_seen else None})
                procs = {}
                self._ro = None
            roots = now_roots or roots or {}
            row = {"t": time.time()}
            for role in ("front", "python", "mars"):
                row[role] = {"cpu": 0.0, "rss_mb": 0.0, "n": 0}
            for rname, pid in roots.items():
                try:
                    p = psutil.Process(pid)
                    tree = [p] + p.children(recursive=True)
                except psutil.Error:
                    continue
                for q in tree:
                    try:
                        name = q.name().lower()
                        role = "mars" if (rname == "python" and (name.startswith("mars") or _under_mars(q))) else rname
                        row[role]["rss_mb"] += q.memory_info().rss / 2**20
                        row[role]["n"] += 1
                        if q.pid not in procs:
                            # cpu_percent's first call only starts its clock: counted from next time.
                            procs[q.pid] = q
                            q.cpu_percent(None)
                            row[role]["primed"] = row[role].get("primed", 0) + 1
                        else:
                            row[role]["cpu"] += procs[q.pid].cpu_percent(None)
                    except psutil.Error:
                        pass
            if row["front"]["n"] or row["python"]["n"]:
                last_seen = row["t"]
            row["db"] = self.db_sample()
            self.samples.append(row)
            self.done.wait(self.every)

    def db_sample(self):
        """DATABASE CONTENTION, from outside and read-only: the WAL's size (it grows while readers
        hold old snapshots and the writer cannot checkpoint past them; it drops when a checkpoint
        resets it) and how long a read-only reader takes to read the newest position."""
        out = {}
        try:
            out["wal_mb"] = os.stat(self.h.brain / "corpus.db-wal").st_size / 2**20
        except OSError:
            out["wal_mb"] = None
        t = time.perf_counter()
        try:
            if getattr(self, "_ro", None) is None:
                self._ro = brain_ro(self.h.brain)
            self._ro.execute("SELECT max(seq) FROM operational").fetchone()
            out["ro_read_ms"] = (time.perf_counter() - t) * 1000
        except sqlite3.Error as e:
            out["ro_read_ms"], out["ro_error"] = None, str(e)[:120]
            self._ro = None
        return out

    def summary(self, frm, to):
        window = [r for r in self.samples if frm <= r["t"] <= to]
        rows = [r for r in window if any(r[k]["n"] for k in ("front", "python"))]
        # THE LONGEST STRETCH IN THE WINDOW WITH NO SERVER PROCESS FOUND: a restart, said as one.
        gap, start = 0.0, None
        for r in window:
            if any(r[k]["n"] for k in ("front", "python")):
                if start is not None:
                    gap = max(gap, r["t"] - start)
                start = None
            elif start is None:
                start = r["t"]
        if start is not None:
            gap = max(gap, to - start)
        restarts = [x for x in self.restarts if frm <= x["at"] <= to]
        out = {"samples": len(rows), "samples_without_server": len(window) - len(rows), "every_s": self.every,
               "environment_restarted_during_level": bool(restarts) or gap > 2 * self.every,
               "restarts": restarts, "longest_gap_without_server_s": round(gap, 1),
               "note": "cpu is percent of one core, summed over the role's processes; pids are re-read "
                       "from run/launch.json every sample"}
        for role in ("front", "python", "mars"):
            cpu = [r[role]["cpu"] for r in rows if not r[role].get("primed")]
            rss = [r[role]["rss_mb"] for r in rows]
            out[role] = {"cpu_mean": round(sum(cpu) / len(cpu), 1) if cpu else None,
                         "cpu_p95": pct(cpu, 95), "cpu_max": round(max(cpu), 1) if cpu else None,
                         "rss_mb_max": round(max(rss), 1) if rss else None,
                         "rss_mb_last": round(rss[-1], 1) if rss else None}
        dbs = [r.get("db") or {} for r in window]     # the Brain is read whether or not the pids were
        wal = [d["wal_mb"] for d in dbs if d.get("wal_mb") is not None]
        ro = [d["ro_read_ms"] for d in dbs if d.get("ro_read_ms") is not None]
        out["db"] = {"wal_mb_first": round(wal[0], 1) if wal else None, "wal_mb_max": round(max(wal), 1) if wal else None,
                     "wal_mb_last": round(wal[-1], 1) if wal else None,
                     "wal_resets": sum(1 for x, y in zip(wal, wal[1:]) if y < x),
                     "ro_read_ms_p50": pct(ro, 50), "ro_read_ms_p95": pct(ro, 95),
                     "ro_read_ms_max": round(max(ro), 1) if ro else None,
                     "ro_errors": sum(1 for d in dbs if d.get("ro_error"))}
        return out

    def backend_pid(self):
        """The interpreter that serves: the launcher's python.exe starts the venv's base python as
        its child, so the biggest python.exe in that tree."""
        try:
            import psutil
            root = psutil.Process(self.roots()["python"])
            cands = [q for q in [root] + root.children(recursive=True) if q.name().lower().startswith("python")]
            return max(cands, key=lambda q: q.memory_info().rss).pid
        except Exception:                                          # noqa: BLE001
            return None


def _under_mars(q):
    try:
        return any(a.name().lower().startswith("mars") for a in q.parents())
    except Exception:                                              # noqa: BLE001
        return False


def front_counts(log):
    """Each route's last cumulative count in the front log, and the log's size."""
    counts = {}
    try:
        with open(log, encoding="utf-8", errors="replace") as f:
            for line in f:
                if line.startswith("{") and '"latency"' in line:
                    try:
                        d = json.loads(line)
                    except ValueError:
                        continue
                    counts[d["route"]] = {"count": d["count"], "p50_ms": d["p50_ms"], "p95_ms": d["p95_ms"]}
    except OSError:
        pass
    return counts


def front_delta(before, after):
    out, groups = {}, collections.Counter()
    for route, a in after.items():
        n = a["count"] - before.get(route, {}).get("count", 0)
        if n < 0:            # the front restarted: its counts began again
            n = a["count"]
        if n:
            out[route] = n
            if ":busy" in route:
                groups["busy"] += n
            elif "client gone" in route:
                groups["client_gone"] += n
            elif (":forward:" in route or ":forwarded" in route or route.startswith("forwarded:")
                  or route in ("api", "fluid-api")):
                groups["forwarded"] += n
            else:
                groups["answered_by_rust"] += n
    return {"by_route": dict(sorted(out.items(), key=lambda kv: -kv[1])), "groups": dict(groups),
            "how": "differences of the front's cumulative per-route counters (front.log `latency` lines, "
                   "written every 10 s), over the whole window: it counts every client, not only the harness"}


def log_offset(path):
    try:
        return os.stat(path).st_size
    except OSError:
        return 0


def python_log_events(path, offset):
    """What the backend's log says since `offset` about the database being busy or locked, and
    tracebacks, by kind: the server's own word on SQLite contention."""
    kinds = collections.Counter()
    samples = []
    try:
        with open(path, "rb") as f:
            f.seek(offset)
            for raw in f:
                line = raw.decode("utf-8", "replace").lower()
                for k, words in (("locked", ("database is locked", "database table is locked")),
                                 ("busy", ("sqlite_busy", "database is busy")),
                                 ("traceback", ("traceback (most recent call last)",)),
                                 ("timeout", ("timed out",))):
                    if any(w in line for w in words):
                        kinds[k] += 1
                        if len(samples) < 8:
                            samples.append(raw.decode("utf-8", "replace").strip()[:240])
    except OSError:
        pass
    return {"by_kind": dict(kinds), "samples": samples}


class ProductionGuard(threading.Thread):
    """DAY-TO-DAY TAKES PRIORITY. Every 10 s: its pulse and one ordinary read. Latency over 2x
    the pre-run baseline (each probe's median of three, floored at 100 ms so that 2 ms of jitter
    is not a stop), any 503 or any timeout, and the run stops at once, saying why."""

    PROBES = (("pulse", "/api/pulse"), ("participants", "/fluid/api/participants?limit=1"))
    FLOOR_MS = 100.0

    def __init__(self, h, base, every=10.0):
        super().__init__(daemon=True, name="production-guard")
        self.h, self.base, self.every = h, base.rstrip("/"), every
        self.done, self.samples, self.tripped, self.baseline = threading.Event(), [], None, {}

    def measure(self):
        got = {}
        for name, path in self.PROBES:
            st, doc, ms, kind = ask(self.base, "GET", path, timeout=30)
            got[name] = (st, round(ms, 1), kind)
        return got

    def take_baseline(self):
        rounds = []
        for k in range(3):
            if k:
                time.sleep(2)
            rounds.append(self.measure())
        for name, _ in self.PROBES:
            bad = [r[name] for r in rounds if r[name][2] != "ok"]
            if bad:
                raise SystemExit(f"REFUSED: DAY-TO-DAY's {name} is not answering well before the run ({bad}); "
                                 f"no load while production is unwell")
            self.baseline[name] = sorted(r[name][1] for r in rounds)[1]
        return self.baseline

    def run(self):
        while not self.done.wait(self.every):
            got = self.measure()
            self.samples.append({"t": time.time(), **{k: v[1] for k, v in got.items()}})
            for name, (st, ms, kind) in got.items():
                limit = 2 * max(self.baseline[name], self.FLOOR_MS)
                why = (f"DAY-TO-DAY {name} answered {st}" if st == 503 else
                       f"DAY-TO-DAY {name} {kind}" if kind in ("timeout", "conn") else
                       f"DAY-TO-DAY {name} took {ms} ms, over 2x its baseline ({self.baseline[name]} ms, limit {limit} ms)"
                       if ms > limit else None)
                if why and not self.tripped:
                    self.tripped = {"at": time.strftime("%Y-%m-%dT%H:%M:%S"), "why": why, "level_agents": self.h.level}
                    print(f"PRODUCTION GUARD: {why}; stopping the run", flush=True)
                    self.h.stop.set()
                    self.h.abort.set()

    def report(self):
        lat = {name: [s[name] for s in self.samples] for name, _ in self.PROBES}
        return {"base": self.base, "every_s": self.every, "baseline_ms": self.baseline,
                "rule": "stop when a probe exceeds 2x max(baseline, 100 ms), answers 503, or times out",
                "samples": len(self.samples), "max_ms": {k: max(v) if v else None for k, v in lat.items()},
                "tripped": self.tripped}


class PySpy(threading.Thread):
    """Optional: py-spy's GIL-holding samples of the backend for most of a level (`--gil`, only
    threads holding the GIL; `--nonblocking`, the process is never paused)."""

    EXE = pathlib.Path(r"C:\Work\Mentis-test-venv\Scripts\py-spy.exe")

    def __init__(self, pid, seconds, out):
        super().__init__(daemon=True, name="py-spy")
        self.pid, self.seconds, self.out, self.result = pid, seconds, out, None

    def run(self):
        import subprocess
        try:
            p = subprocess.run([str(self.EXE), "record", "--pid", str(self.pid), "--duration", str(int(self.seconds)),
                                "--rate", "20", "--gil", "--nonblocking", "--format", "raw", "-o", str(self.out)],
                               capture_output=True, text=True, timeout=self.seconds + 60)
            self.result = {"exit": p.returncode, "said": (p.stderr or p.stdout)[-300:]}
        except Exception as e:                                         # noqa: BLE001
            self.result = {"error": repr(e)[:300]}

    def summary(self, top=12):
        out = {"pid": self.pid, "seconds": self.seconds, "file": str(self.out), **(self.result or {})}
        leaf, incl, total = collections.Counter(), collections.Counter(), 0
        try:
            for line in open(self.out, encoding="utf-8", errors="replace"):
                stack, _, n = line.rstrip().rpartition(" ")
                if not stack or not n.isdigit():
                    continue
                n = int(n)
                total += n
                frames = stack.split(";")
                leaf[frames[-1]] += n
                for fr in set(frames):
                    incl[fr] += n
        except OSError:
            return out

        def share(c):
            return [{"frame": f[:200], "share": round(v / total, 3)} for f, v in c.most_common(top * 2)] if total else []
        out.update({"gil_samples": total, "top_self": share(leaf)[:top],
                    "top_inclusive": [x for x in share(incl) if "threading.py" not in x["frame"]
                                      and "socketserver.py" not in x["frame"]][:top]})
        return out


# -- correctness --------------------------------------------------------------------------------

def brain_ro(brain):
    c = sqlite3.connect(f"file:{(pathlib.Path(brain) / 'corpus.db').as_posix()}?mode=ro", uri=True, timeout=10)
    c.execute("PRAGMA query_only=1")
    return c


def max_seq(brain):
    with brain_ro(brain) as c:
        return c.execute("SELECT max(seq) FROM operational").fetchone()[0]


def correctness(h, since_seq, agents):
    out = {}
    t = time.perf_counter()
    try:
        sys.path.insert(0, str(REPO))
        from mentis.spine import backup
        c = brain_ro(h.brain)
        c.row_factory = sqlite3.Row
        try:
            chain = backup._chain(c)
        finally:
            c.close()
        out["hash_chain"] = {"result": chain, "ok": (chain or {}).get("intact"),
            "seconds": round(time.perf_counter() - t, 1), "how": "mentis.spine.backup._chain over a mode=ro connection"}
    except Exception as e:                                             # noqa: BLE001
        out["hash_chain"] = {"error": repr(e)[:400]}
    # EVERY KEYED WRITE ONCE: the record's operation-keyed acts since the start, by key.
    sent = {}
    for a in agents:
        for op, key, kind, family in a.keys:
            sent.setdefault(key, [op, kind, family])
        for key, kind in a.recovered:              # an abandoned write's resend answered
            if key in sent and kind == "ok":
                sent[key][1] = "ok"
                sent[key][2] = "recovered"
    for key, kind in h.post_keys:
        sent.setdefault(key, ["post", kind, "post"])
    recorded = collections.defaultdict(list)       # key -> [result]
    with brain_ro(h.brain) as c:
        for (detail,) in c.execute("SELECT detail FROM operational WHERE seq > ? AND act = 'operation-keyed'", (since_seq,)):
            try:
                d = json.loads(detail)
            except ValueError:
                continue
            name = str(d.get("op") or "")
            if h.run_id not in name:
                continue
            key = name.rsplit(":", 1)[-1] if name.startswith("worker:") else name
            if key in sent:
                recorded[key].append(d.get("result"))
        # NO PARTIAL GROUPS: every record a keyed answer names exists (one transaction wrote both).
        ids = set()
        for results in recorded.values():
            for r in results:
                ids |= set(_ids_in(r))
        present = set()
        for chunk in [sorted(ids)[i:i + 400] for i in range(0, len(ids), 400)]:
            marks = ",".join("?" * len(chunk))
            for table in ("entry", "operational"):
                present |= {row[0] for row in c.execute(f"SELECT id FROM {table} WHERE id IN ({marks})", chunk)}
    absent = sorted(ids - present)
    fam = collections.defaultdict(lambda: collections.Counter())
    problems = []
    for key, (op, kind, family) in sent.items():
        n = len(recorded.get(key, ()))
        f = fam[family]
        f["sent"] += 1
        f["recorded"] += n
        f[f"answer_{kind}"] += 1
        if n > 1:
            problems.append(f"{family} {op} {key}: recorded {n} times")
        if family == "invalid" and n:
            problems.append(f"invalid {op} {key}: refused, yet recorded")
        if kind == "ok" and family != "invalid" and n == 0:
            problems.append(f"{family} {op} {key}: answered ok, not recorded")
    out["keyed_writes"] = {
        "by_family": {k: dict(v) for k, v in fam.items()},
        "sent": len(sent), "recorded": sum(len(v) for v in recorded.values()),
        "problems": problems[:40], "problem_count": len(problems),
        "partial_groups": {"ids_named": len(ids), "absent": absent[:20], "absent_count": len(absent)},
        "ok": not problems and not absent,
        "key_names": {"worker": "detail.op is `worker:<op>:<op_key>` (opkeys.remember)",
                      "post": "detail.op is the posting `op` itself, no prefix (conversation.anchors); "
                              "its answer is in detail.result"},
        "how": "operation-keyed acts since the level began, matched by the keys this level sent: each at "
               "most once, once if it was answered (or its resend after abandoning was), never if it was "
               "refused; every ent-/opr- id an answer names exists in entry or operational"}
    return out


def _ids_in(v):
    if isinstance(v, str):
        if (v.startswith("ent-") or v.startswith("opr-")) and len(v) == 16:
            yield v
    elif isinstance(v, dict):
        for x in v.values():
            yield from _ids_in(x)
    elif isinstance(v, list):
        for x in v:
            yield from _ids_in(x)


# -- summary ------------------------------------------------------------------------------------

def pct(xs, p):
    xs = sorted(xs)
    return round(xs[max(0, math.ceil(p / 100 * len(xs)) - 1)], 1) if xs else None


def summarise(rows, seconds):
    by = collections.defaultdict(list)
    for r in rows:
        by[r[1]].append(r)

    def one(rs):
        ms = [r[3] for r in rs if r[4] in ("ok", "error", "refused")]
        kinds = collections.Counter(r[4] for r in rs)
        return {"count": len(rs), "per_s": round(len(rs) / seconds, 2) if seconds else None,
                "p50_ms": pct(ms, 50), "p95_ms": pct(ms, 95), "p99_ms": pct(ms, 99),
                "max_ms": round(max(ms), 1) if ms else None,
                "failures": {k: v for k, v in kinds.items() if k != "ok"}}
    total = one(rows)
    return {"all": total, "by_name": {k: one(v) for k, v in sorted(by.items())}}


class Harness:
    def __init__(self, a):
        self.base, self.seed, self.pace, self.gap_cap = a.base.rstrip("/"), a.seed, a.pace, a.gap_cap
        self.resend, self.write_every, self.read_every = a.resend, a.write_every, a.read_every
        self.ui_think = (a.ui_think_min, a.ui_think_max)
        self.ops_every, self.ops_think = a.ops_every, (a.ops_think_min, a.ops_think_max)
        self.env_dir = pathlib.Path(a.env_dir)
        self.mix = json.loads(pathlib.Path(a.mix).read_text(encoding="utf-8"))
        self.gaps = self.mix["gaps_s"] or [5.0]
        self.allow_dispatch, self.delegate_to = a.allow_dispatch, a.delegate_to
        self.contend, self.write_gap = a.contend, a.write_gap
        self.abort, self.level, self.hot, self.hot_ready = threading.Event(), 0, {}, threading.Event()
        self.run_id = "lh" + time.strftime("%m%d%H%M%S")
        self.rec, self.stop = Recorder(), threading.Event()
        self.conversations, self.post_keys = [], []
        self.large, self.extra_convs = a.large, [c for c in a.conversations.split(",") if c]
        shapes = [s for s in self.mix.get("arg_shapes", {}).get("claim_resource", {})]
        # The sampled ttl_s are kept; every claim is a `path` (a port or worktree name would have to
        # be one that exists, and would mislead TEST's own agents).
        self.claim_shapes = [("path", int(s.split()[2].split("=")[1])) for s in shapes] or [("path", 3600)]
        self._weights()

    def _weights(self):
        ops = self.mix["ops"]
        total = sum(v["weight"] for v in ops.values())
        use, sub, out = {}, {}, {}
        for op, v in ops.items():
            if op in DIRECT or (op in DISPATCHING and self.allow_dispatch):
                use[op] = v["weight"]
            elif op in SUBSTITUTED:
                sub[op] = v["weight"]
                use[op] = v["weight"]
            else:
                out[op] = {"weight": v["weight"], "why": WHY_LEFT_OUT.get(op) or (
                    "dispatches a real run (pass --allow-dispatch on agents-off TEST)" if op in DISPATCHING else "not simulated")}
        self.ops, self.cum = list(use), []
        acc = 0
        for op in self.ops:
            acc += use[op]
            self.cum.append(acc)
        self.mix_use = {"replayed_share": round(sum(v for k, v in use.items() if k not in sub) / total, 3),
                        "substituted_share": round(sum(sub.values()) / total, 3),
                        "left_out_share": round(sum(v["weight"] for v in out.values()) / total, 3),
                        "replayed": {k: v for k, v in use.items() if k not in sub},
                        "substituted": {k: {"weight": v, "as": SUBSTITUTED[k]} for k, v in sub.items()},
                        "left_out": out}

    def pick(self, rnd):
        x = rnd.random() * self.cum[-1]
        for op, c in zip(self.ops, self.cum):
            if x < c:
                return op
        return self.ops[-1]

    def resolve_brain(self):
        """Which Brain the server serves NOW (asked again at each level: a redeploy between levels
        may move it), refusing DAY-TO-DAY's exactly as preflight does."""
        st, ident, ms, kind = ask(self.base, "GET", "/api/brain?identity=1", timeout=30)
        if kind != "ok":
            return False
        brain = pathlib.Path(ident["corpus_path"])
        try:
            if brain.resolve() == DAY_TO_DAY_BRAIN.resolve():
                raise SystemExit("REFUSED: this server now serves DAY-TO-DAY's Brain")
        except OSError:
            pass
        self.brain, self.corpus, self.identity = brain, ident["corpus_path"], ident
        return True

    def preflight(self):
        u = urllib.parse.urlsplit(self.base)
        if u.port == DAY_TO_DAY_PORT:
            raise SystemExit("REFUSED: port 8760 is DAY-TO-DAY; the harness never loads production")
        st, ident, ms, kind = ask(self.base, "GET", "/api/brain?identity=1", timeout=30)
        if kind != "ok":
            raise SystemExit(f"REFUSED: {self.base} did not say which Brain it serves ({st} {kind})")
        self.brain = pathlib.Path(ident["corpus_path"])
        try:
            if self.brain.resolve() == DAY_TO_DAY_BRAIN.resolve():
                raise SystemExit("REFUSED: this server serves DAY-TO-DAY's Brain")
        except OSError:
            pass
        self.corpus, self.identity = ident["corpus_path"], ident
        st, doc, ms, kind = ask(self.base, "GET", "/fluid/api/participants?limit=1", timeout=30)
        self.owner = (doc or {}).get("me")
        if self.allow_dispatch:
            st, cap, ms, kind = ask(self.base, "GET", "/api/capacity", timeout=30)
            listed = sorted(((cap or {}).get("capacity") or {}).keys())
            if listed:
                raise SystemExit(f"REFUSED: --allow-dispatch, but this server lists runtimes {listed}: every "
                                 f"delegate would start a real run. Start the environment with agents off.")
            if not self.delegate_to:
                raise SystemExit("--allow-dispatch needs --delegate-to <Participant id>")
        # WHAT THE AGENTS AND UI READ: recent Conversations and their newest Turns.
        st, doc, ms, kind = ask(self.base, "GET", "/fluid/api/conversations?activity=1&limit=40&state=active", timeout=60)
        listed = [c for c in (doc or {}).get("conversations") or [] if c.get("posts")]
        convs = [c["id"] for c in listed]
        self.read_convs = convs[:12] or convs
        # LARGE CONVERSATIONS: the recent ones with the most posts are read as often as the rest
        # (`--large`), since a big Conversation is where a read's cost grows.
        def posts(c):
            p = c.get("posts")
            return p if isinstance(p, int) else len(p) if isinstance(p, list) else 0
        big = [c["id"] for c in sorted(listed, key=posts, reverse=True)[:self.large] if c["id"] not in self.read_convs]
        self.read_convs += big + [c for c in self.extra_convs if c not in self.read_convs]
        self.refs = []
        for c in self.read_convs[:4]:
            st, d, ms, kind = ask(self.base, "GET", f"/api/conversations/{c}?batch=30", timeout=60)
            self.refs += [t["id"] for t in (d or {}).get("turns") or []][-10:]
        self.refs = self.refs or self.read_convs
        # THE API WRITERS' OWN CONVERSATION, created as the owner (Quiet's createConversation).
        st, doc, ms, kind = ask(self.base, "POST", "/fluid/api/conversations",
                                {"author": self.owner, "name": f"load harness {self.run_id} api", "op": f"{self.run_id}-conv"}, timeout=60)
        self.api_conversation = (doc or {}).get("conversation")
        if not self.api_conversation:
            raise SystemExit(f"could not create the API lane's Conversation: {st} {doc}")


def begin_level(h):
    """EVERYTHING SENT IS THIS LEVEL'S: the integrity check reads the record from this level's
    start, so keys sent at an earlier level would read as answered and never recorded."""
    h.post_keys = []


def run_level(h, n, a, sampler, out):
    h.resolve_brain()
    h.stop.clear()
    begin_level(h)
    h.rec, h.level, h.hot = Recorder(), n, {}
    h.hot_ready = threading.Event()
    kind = WriteAgent if a.workload == "write" else Agent
    agents = [kind(h, i) for i in range(n)]
    clients = ([UiProbe(h, i) for i in range(a.ui)] + [ApiClient(h, i, False) for i in range(a.api_readers)]
               + [ApiClient(h, i, True) for i in range(a.api_writers)] + [OpsViewer(h, i) for i in range(a.ops)])
    front_log = h.env_dir / "run" / "front.log"
    before = front_counts(front_log)
    since_seq = max_seq(h.brain)
    py_log = h.env_dir / "run" / "python.log"
    py_off = log_offset(py_log)
    t0 = time.time()
    for t in agents + clients:
        t.start()
    spy = None
    pid = sampler.backend_pid() if a.pyspy and PySpy.EXE.is_file() and a.duration > 20 else None
    if pid and not h.stop.wait(5):
        spy = PySpy(pid, min(a.duration - 10, 120), out / f"pyspy-gil-{n}.txt")
        spy.start()
    h.stop.wait(max(0.0, a.duration - (time.time() - t0)))
    h.stop.set()
    t1 = time.time()
    for t in agents + clients:
        t.join(AGENT_TIMEOUT_S + UI_TIMEOUT_S)
    for ag in agents:
        ag.teardown()
    if spy is not None and spy.is_alive():
        spy.join(a.duration + 60)
    time.sleep(11)                   # the front writes its counters every 10 s
    after = front_counts(front_log)
    rows = [r for r in h.rec.rows if r[2] <= t1]
    secs = t1 - t0
    lanes = {lane: summarise([r for r in rows if r[0] == lane], secs) for lane in LANES}
    return {"agents": n, "ui_clients": a.ui, "ops_viewers": a.ops, "api_readers": a.api_readers, "api_writers": a.api_writers,
            "started": time.strftime("%Y-%m-%dT%H:%M:%S", time.localtime(t0)), "seconds": round(secs, 1),
            "lanes": lanes, "process": sampler.summary(t0, t1), "front": front_delta(before, after),
            "correctness": correctness(h, since_seq, agents), "notes": dict(h.rec.notes),
            "workload": a.workload, "contend": a.contend, "stopped_by_guard": h.abort.is_set(),
            "python_log": python_log_events(py_log, py_off),
            "gil": spy.summary() if spy is not None and spy.result is not None else
                   {"not_sampled": "py-spy absent, --no-pyspy, or the level too short"},
            "agent_calls_per_agent": round(lanes["agent"]["all"]["count"] / n, 1) if n else 0}


LANES = ("agent", "ui", "api", "ops")
DELIBERATE = (":abandoned", "invalid:", ":contended")   # asked-for refusals and hang-ups


def lane_errors(lane):
    """Failures in a lane that were not asked for: deliberate refusals and abandoned requests are
    the workload, not degradation."""
    n = bad = 0
    for name, x in lane["by_name"].items():
        if any(d in name for d in DELIBERATE):
            continue
        n += x["count"]
        bad += sum(v for k, v in x["failures"].items())
    return n, bad


def knee(levels):
    """WHERE IT BEGINS TO DEGRADE: the first level after the first at which a lane's p95 is more
    than twice the first level's (and 200 ms more), or its unasked-for failures pass 1%; with what
    the server showed at that level."""
    rows, base = [], levels[0] if levels else None
    found = None
    for lv in levels:
        row = {"agents": lv["agents"], "seconds": lv["seconds"], "stopped_by_guard": lv.get("stopped_by_guard")}
        why = []
        for lane in LANES:
            s = lv["lanes"][lane]["all"]
            n, bad = lane_errors(lv["lanes"][lane])
            row[lane] = {"per_s": s["per_s"], "p50": s["p50_ms"], "p95": s["p95_ms"], "p99": s["p99_ms"],
                         "error_rate": round(bad / n, 4) if n else None}
            b = base["lanes"][lane]["all"]["p95_ms"] if base else None
            if lv is not base and b and s["p95_ms"] and s["p95_ms"] > 2 * b and s["p95_ms"] - b > 200:
                why.append(f"{lane} p95 {s['p95_ms']} ms vs {b} ms at {base['agents']}")
            if lv is not base and n and bad / n > 0.01:
                why.append(f"{lane} failures {bad}/{n}")
        p = lv["process"]
        row["python_cpu_mean"] = p["python"]["cpu_mean"]
        row["front_busy"] = lv["front"]["groups"].get("busy", 0)
        row["front_forwarded"] = lv["front"]["groups"].get("forwarded", 0)
        row["wal_mb_max"] = (p.get("db") or {}).get("wal_mb_max")
        row["ro_read_ms_p95"] = (p.get("db") or {}).get("ro_read_ms_p95")
        row["db_locked_logged"] = (lv.get("python_log") or {}).get("by_kind", {}).get("locked", 0)
        top = ((lv.get("gil") or {}).get("top_inclusive") or [])
        row["gil_top"] = top[:3]
        row["integrity_ok"] = bool((lv["correctness"].get("hash_chain") or {}).get("ok")
                                   and lv["correctness"]["keyed_writes"]["ok"])
        row["degraded"] = why
        rows.append(row)
        if why and found is None:
            found = row
    evidence = None
    if found:
        evidence = {"python_cpu_mean_pct": found["python_cpu_mean"],
                    "reads_as_gil_bound": bool(found["python_cpu_mean"] and found["python_cpu_mean"] >= 85),
                    "front_busy_503": found["front_busy"], "db_locked_logged": found["db_locked_logged"],
                    "wal_mb_max": found["wal_mb_max"], "ro_read_ms_p95": found["ro_read_ms_p95"],
                    "gil_top_frames": found["gil_top"]}
    return {"rule": "first level whose lane p95 > 2x (and +200 ms) the first level's, or unasked-for failures > 1%",
            "knee_at_agents": found["agents"] if found else None, "why": found["degraded"] if found else [],
            "bottleneck_evidence": evidence, "table": rows}


def markdown(rep):
    L = [f"# Load harness report {rep['run_id']}", "",
         f"Target {rep['target']['base']} (Brain {rep['target']['identity'].get('corpus_name')}, "
         f"{rep['target']['identity'].get('corpus_path')}), release {rep['target'].get('release')}.", "",
         f"Mix from `{rep['mix']['source']}` drawn {rep['mix']['drawn_at']} over {rep['mix']['window_days']} days: "
         f"replayed {rep['mix_use']['replayed_share']:.0%}, substituted {rep['mix_use']['substituted_share']:.0%}, "
         f"left out {rep['mix_use']['left_out_share']:.0%} (see JSON `mix_use`). Pace x{rep['settings']['pace']}, "
         f"gaps capped at {rep['settings']['gap_cap']} s.", ""]
    for lv in rep["levels"]:
        L += [f"## {lv['agents']} agent(s), {lv['seconds']} s ({lv['ui_clients']} UI, {lv['api_readers']}+{lv['api_writers']} API, {lv.get('ops_viewers', 0)} Ops)", "",
              "| lane | requests | per s | p50 ms | p95 ms | p99 ms | max ms | failures |", "|---|---|---|---|---|---|---|---|"]
        for lane, s in lv["lanes"].items():
            x = s["all"]
            L.append(f"| {lane} | {x['count']} | {x['per_s']} | {x['p50_ms']} | {x['p95_ms']} | {x['p99_ms']} | {x['max_ms']} | {x['failures'] or '-'} |")
        L += ["", "| lane / request | n | p50 | p95 | p99 | failures |", "|---|---|---|---|---|---|"]
        for lane, s in lv["lanes"].items():
            for name, x in s["by_name"].items():
                L.append(f"| {lane} {name} | {x['count']} | {x['p50_ms']} | {x['p95_ms']} | {x['p99_ms']} | {x['failures'] or '-'} |")
        p = lv["process"]
        L += ["", f"Process ({p['samples']} samples): " + "; ".join(
            f"{r} cpu mean {p[r]['cpu_mean']}% p95 {p[r]['cpu_p95']}% max {p[r]['cpu_max']}%, rss max {p[r]['rss_mb_max']} MB"
            for r in ("front", "python", "mars")), "",
              f"Front counters over the window: {lv['front']['groups']}", ""]
        c = lv["correctness"]
        k = c["keyed_writes"]
        L += [f"Correctness: hash chain ok={c.get('hash_chain', {}).get('ok')} "
              f"({c.get('hash_chain', {}).get('seconds')} s); keyed writes ok={k['ok']}: sent {k['sent']}, "
              f"recorded {k['recorded']}, problems {k['problem_count']}, partial groups "
              f"{k['partial_groups']['absent_count']} of {k['partial_groups']['ids_named']} ids; by family {k['by_family']}.", "",
              f"Database: {p.get('db')}; backend log: {lv.get('python_log', {}).get('by_kind') or '-'}.", "",
              f"GIL (py-spy): {(lv.get('gil') or {}).get('gil_samples', '-')} samples; top inclusive: "
              + "; ".join(f"{x['frame'][:90]} {x['share']:.0%}" for x in (lv.get('gil') or {}).get('top_inclusive', [])[:6]), "",
              f"Notes: {lv['notes'] or '-'}", ""]
    kn = rep.get("knee") or {}
    if kn.get("table"):
        L += ["## Summary across levels", "", f"Rule: {kn['rule']}.", "",
              "| agents | agent p95 | ui p95 | api p95 | ops p95 | agent/ui/api/ops err | agent per s | python cpu | busy | forwarded | WAL MB | ro read p95 | locked | integrity | degraded |",
              "|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|"]
        for r in kn["table"]:
            L.append(f"| {r['agents']} | {r['agent']['p95']} | {r['ui']['p95']} | {r['api']['p95']} | {r['ops']['p95']} | "
                     f"{r['agent']['error_rate']}/{r['ui']['error_rate']}/{r['api']['error_rate']}/{r['ops']['error_rate']} | {r['agent']['per_s']} | "
                     f"{r['python_cpu_mean']}% | {r['front_busy']} | {r['front_forwarded']} | {r['wal_mb_max']} | "
                     f"{r['ro_read_ms_p95']} | {r['db_locked_logged']} | {r['integrity_ok']} | {'; '.join(r['degraded']) or '-'} |")
        L += ["", f"**Knee:** {kn['knee_at_agents'] or 'not reached in these levels'}. {'; '.join(kn['why'])}", "",
              f"Bottleneck evidence at the knee: {kn['bottleneck_evidence']}", ""]
    g = rep.get("production_guard") or {}
    L += [f"Production guard ({g.get('base')}): baseline {g.get('baseline_ms')}, {g.get('samples')} samples, "
          f"max {g.get('max_ms')}, tripped: {g.get('tripped') or 'no'}.", ""]
    return "\n".join(L) + "\n"


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--base", default="http://127.0.0.1:8780")
    ap.add_argument("--env-dir", default=r"C:\Work\Mentis-env\test", help="for run/launch.json and run/front.log")
    ap.add_argument("--levels", default="1", help="comma-separated agent counts, run one after another")
    ap.add_argument("--duration", type=float, default=90, help="seconds per level")
    ap.add_argument("--settle", type=float, default=30, help="seconds of quiet between levels")
    ap.add_argument("--ui", type=int, default=2)
    ap.add_argument("--ops", type=int, default=0, help="Operations viewers (board, Inspector, work reads)")
    ap.add_argument("--ops-every", type=float, default=30.0, help="seconds between an Operations viewer's board reads")
    ap.add_argument("--ops-think-min", type=float, default=4.0)
    ap.add_argument("--ops-think-max", type=float, default=12.0)
    ap.add_argument("--large", type=int, default=3, help="the recent Conversations with most posts, read as well")
    ap.add_argument("--conversations", default="", help="comma-separated Conversation ids also read (e.g. the largest)")
    ap.add_argument("--api-readers", type=int, default=1)
    ap.add_argument("--api-writers", type=int, default=1)
    ap.add_argument("--read-every", type=float, default=3.0)
    ap.add_argument("--write-every", type=float, default=6.0)
    ap.add_argument("--ui-think-min", type=float, default=8.0)
    ap.add_argument("--ui-think-max", type=float, default=25.0)
    ap.add_argument("--pace", type=float, default=1.0, help="x the sampled gaps between an agent's calls")
    ap.add_argument("--gap-cap", type=float, default=60.0, help="the longest sampled gap used, seconds")
    ap.add_argument("--resend", type=float, default=0.05, help="share of answered writes sent again under their key")
    ap.add_argument("--allow-dispatch", action="store_true")
    ap.add_argument("--delegate-to", default=None)
    ap.add_argument("--mix", default=str(HERE / "mix.json"))
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--out-root", default=r"C:\Work\evidence\rust-first-2026-11-28\load")
    ap.add_argument("--workload", choices=("mix", "write"), default="mix",
                    help="mix: the sampled agent mix at real pace; write: the write-heavy workload (WriteAgent)")
    ap.add_argument("--contend", action="store_true", help="write: all agents into one Conversation and request")
    ap.add_argument("--write-gap", type=float, default=0.5, help="write: mean seconds between an agent's writes")
    ap.add_argument("--no-pyspy", dest="pyspy", action="store_false", help="do not sample the backend's GIL")
    ap.add_argument("--production", default="http://127.0.0.1:8760", help="DAY-TO-DAY, watched by the guard")
    a = ap.parse_args()
    h = Harness(a)
    h.preflight()
    st, server, ms, kind = ask(h.base, "GET", "/api/server", timeout=30)
    out = pathlib.Path(a.out_root) / time.strftime("%Y%m%d-%H%M%S")
    out.mkdir(parents=True, exist_ok=True)
    (out / "mix.json").write_text(json.dumps(h.mix, indent=1) + "\n", encoding="utf-8")
    guard = ProductionGuard(h, a.production)
    if a.production == "none":
        # A run against a server on a machine production does not share (devbox): nothing to guard.
        guard.baseline = {"not_guarded": "--production none"}
        guard.done.set()
    else:
        print(f"production baseline: {guard.take_baseline()}", flush=True)
        guard.start()
    sampler = Sampler(h)
    sampler.start()
    rep = {"format": 1, "run_id": h.run_id, "tool": "tools/load/run_load.py",
           "target": {"base": h.base, "identity": h.identity,
                      "release": ((server or {}).get("code") or {}).get("root"),
                      "commit": ((server or {}).get("code") or {}).get("commit")},
           "settings": {k: v for k, v in vars(a).items()},
           "mix": {k: h.mix[k] for k in ("source", "drawn_at", "window_days", "gap_summary",
                                         "executions_per_day", "calls_per_execution")},
           "mix_use": h.mix_use, "grant": {
               "how": "POST /api/worker/session {runtime: LoadAgent<i>} per agent: a manual-session grant from the "
                      "server's grant table (authority.grant_session), presented on every POST /api/worker as "
                      "X-Mentis-Worker, the way mentis.worker's bridge presents a run's grant. No code change.",
               "not_covered": "a dispatched run's grant (worker scope, carrying an expectation) is minted only in "
                              "agents_perform for a run MARS starts; carried ops are therefore left out or substituted"},
           "levels": []}
    levels = [int(x) for x in a.levels.split(",") if x.strip()]
    for k, n in enumerate(levels):
        if k and h.abort.wait(a.settle):
            break
        if h.abort.is_set():
            break
        print(f"level {n}: {a.duration} s", flush=True)
        rep["levels"].append(run_level(h, n, a, sampler, out))
        rep["production_guard"] = guard.report()
        (out / "report.json").write_text(json.dumps(rep, indent=1, default=str) + "\n", encoding="utf-8")
    sampler.done.set()
    guard.done.set()
    rep["production_guard"] = guard.report()
    rep["knee"] = knee(rep["levels"])
    (out / "report.json").write_text(json.dumps(rep, indent=1, default=str) + "\n", encoding="utf-8")
    (out / "report.md").write_text(markdown(rep), encoding="utf-8")
    print(f"wrote {out}")
    print(markdown(rep))


if __name__ == "__main__":
    main()
