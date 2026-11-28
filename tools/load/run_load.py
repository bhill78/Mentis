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
        self.leases, self.kept, self.keys = [], [], []
        self.calls_left = 0

    def call(self, op, args, *, name=None, key=True):
        if key and op in WRITES:
            args = dict(args, op_key=f"{self.h.run_id}-a{self.i}-{uuid.uuid4().hex[:12]}")
        body = {"corpus": self.h.corpus, "op": op, "args": args}
        # THE OUTBOX: a write whose answer was lost goes again, under its key, before this call.
        for kept in self.kept[:]:
            st, doc, ms, kind = ask(self.h.base, "POST", "/api/worker", kept, {WORKER: self.grant}, AGENT_TIMEOUT_S)
            self.h.rec.add("agent", kept["op"] + ":resend-lost", time.time(), ms, kind)
            self.kept.remove(kept)
            if kind == "timeout":
                break
        start = time.time()
        st, doc, ms, kind = ask(self.h.base, "POST", "/api/worker", body, {WORKER: self.grant}, AGENT_TIMEOUT_S)
        self.h.rec.add("agent", name or op, start, ms, kind)
        if "op_key" in args:
            self.keys.append((op, args["op_key"], kind))
            if kind == "timeout":
                self.kept.append(body)
            elif kind == "ok" and self.rnd.random() < self.h.resend:
                st2, doc2, ms2, kind2 = ask(self.h.base, "POST", "/api/worker", body, {WORKER: self.grant}, AGENT_TIMEOUT_S)
                self.h.rec.add("agent", op + ":resend", time.time(), ms2, kind2)
                same = kind2 == "ok" and _same_answer(doc, doc2)
                self.h.rec.note("resend_same_answer" if same else "resend_different_answer")
        if kind != "ok":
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
        procs = {}
        roots = self.roots()
        while not self.done.is_set():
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
                        if q.pid not in procs:
                            procs[q.pid] = q
                            q.cpu_percent(None)
                            continue
                        row[role]["cpu"] += procs[q.pid].cpu_percent(None)
                        row[role]["rss_mb"] += q.memory_info().rss / 2**20
                        row[role]["n"] += 1
                    except psutil.Error:
                        pass
            self.samples.append(row)
            self.done.wait(self.every)

    def summary(self, frm, to):
        rows = [r for r in self.samples if frm <= r["t"] <= to and any(r[k]["n"] for k in ("front", "python"))]
        out = {"samples": len(rows), "every_s": self.every,
               "note": "cpu is percent of one core, summed over the role's processes"}
        for role in ("front", "python", "mars"):
            cpu = [r[role]["cpu"] for r in rows]
            rss = [r[role]["rss_mb"] for r in rows]
            out[role] = {"cpu_mean": round(sum(cpu) / len(cpu), 1) if cpu else None,
                         "cpu_p95": pct(cpu, 95), "cpu_max": round(max(cpu), 1) if cpu else None,
                         "rss_mb_max": round(max(rss), 1) if rss else None,
                         "rss_mb_last": round(rss[-1], 1) if rss else None}
        return out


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
            elif ":forwarded" in route or route.startswith("forwarded:") or route in ("api", "fluid-api"):
                groups["forwarded"] += n
            else:
                groups["answered_by_rust"] += n
    return {"by_route": dict(sorted(out.items(), key=lambda kv: -kv[1])), "groups": dict(groups),
            "how": "differences of the front's cumulative per-route counters (front.log `latency` lines, "
                   "written every 10 s), over the whole window: it counts every client, not only the harness"}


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
    # EVERY KEYED WRITE ONCE: the record's operation-keyed acts since the start, by name.
    sent = {}
    for a in agents:
        for op, key, kind in a.keys:
            sent.setdefault(key, (op, kind))
    for key, kind in h.post_keys:
        sent.setdefault(key, ("post", kind))
    names = collections.Counter()
    with brain_ro(h.brain) as c:
        for (detail,) in c.execute("SELECT detail FROM operational WHERE seq > ? AND act = 'operation-keyed'", (since_seq,)):
            try:
                op = str(json.loads(detail).get("op") or "")
            except ValueError:
                continue
            if h.run_id in op:
                names[op] += 1
    recorded_keys = collections.Counter()
    for op, n in names.items():
        for key in sent:
            if op.endswith(key):
                recorded_keys[key] += n
    dups = {k: n for k, n in recorded_keys.items() if n > 1}
    answered = [k for k, (op, kind) in sent.items() if kind == "ok"]
    missing = [k for k in answered if not recorded_keys.get(k)]
    out["keyed_writes"] = {"sent": len(sent), "answered_ok": len(answered),
                           "recorded": sum(recorded_keys.values()), "duplicates": dups,
                           "answered_but_not_recorded": missing[:20], "missing_count": len(missing),
                           "ok": not dups and not missing,
                           "how": "operation-keyed acts since the run began whose name ends with a key this run sent"}
    return out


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
        self.env_dir = pathlib.Path(a.env_dir)
        self.mix = json.loads(pathlib.Path(a.mix).read_text(encoding="utf-8"))
        self.gaps = self.mix["gaps_s"] or [5.0]
        self.allow_dispatch, self.delegate_to = a.allow_dispatch, a.delegate_to
        self.run_id = "lh" + time.strftime("%m%d%H%M%S")
        self.rec, self.stop = Recorder(), threading.Event()
        self.conversations, self.post_keys = [], []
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
        convs = [c["id"] for c in (doc or {}).get("conversations") or [] if c.get("posts")]
        self.read_convs = convs[:12] or convs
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


def run_level(h, n, a, sampler):
    h.stop.clear()
    h.rec = Recorder()
    agents = [Agent(h, i) for i in range(n)]
    clients = ([UiProbe(h, i) for i in range(a.ui)] + [ApiClient(h, i, False) for i in range(a.api_readers)]
               + [ApiClient(h, i, True) for i in range(a.api_writers)])
    front_log = h.env_dir / "run" / "front.log"
    before = front_counts(front_log)
    since_seq = max_seq(h.brain)
    t0 = time.time()
    for t in agents + clients:
        t.start()
    h.stop.wait(a.duration)
    h.stop.set()
    t1 = time.time()
    for t in agents + clients:
        t.join(AGENT_TIMEOUT_S + UI_TIMEOUT_S)
    for ag in agents:
        ag.teardown()
    time.sleep(11)                   # the front writes its counters every 10 s
    after = front_counts(front_log)
    rows = [r for r in h.rec.rows if r[2] <= t1]
    secs = t1 - t0
    lanes = {lane: summarise([r for r in rows if r[0] == lane], secs) for lane in ("agent", "ui", "api")}
    return {"agents": n, "ui_clients": a.ui, "api_readers": a.api_readers, "api_writers": a.api_writers,
            "started": time.strftime("%Y-%m-%dT%H:%M:%S", time.localtime(t0)), "seconds": round(secs, 1),
            "lanes": lanes, "process": sampler.summary(t0, t1), "front": front_delta(before, after),
            "correctness": correctness(h, since_seq, agents), "notes": dict(h.rec.notes),
            "agent_calls_per_agent": round(lanes["agent"]["all"]["count"] / n, 1) if n else 0}


def markdown(rep):
    L = [f"# Load harness report {rep['run_id']}", "",
         f"Target {rep['target']['base']} (Brain {rep['target']['identity'].get('corpus_name')}, "
         f"{rep['target']['identity'].get('corpus_path')}), release {rep['target'].get('release')}.", "",
         f"Mix from `{rep['mix']['source']}` drawn {rep['mix']['drawn_at']} over {rep['mix']['window_days']} days: "
         f"replayed {rep['mix_use']['replayed_share']:.0%}, substituted {rep['mix_use']['substituted_share']:.0%}, "
         f"left out {rep['mix_use']['left_out_share']:.0%} (see JSON `mix_use`). Pace x{rep['settings']['pace']}, "
         f"gaps capped at {rep['settings']['gap_cap']} s.", ""]
    for lv in rep["levels"]:
        L += [f"## {lv['agents']} agent(s), {lv['seconds']} s ({lv['ui_clients']} UI, {lv['api_readers']}+{lv['api_writers']} API)", "",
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
        L += [f"Correctness: hash chain ok={c.get('hash_chain', {}).get('ok')} "
              f"({c.get('hash_chain', {}).get('seconds')} s); keyed writes sent {c['keyed_writes']['sent']}, "
              f"recorded {c['keyed_writes']['recorded']}, duplicates {len(c['keyed_writes']['duplicates'])}, "
              f"answered-but-missing {c['keyed_writes']['missing_count']}.", "",
              f"Notes: {lv['notes'] or '-'}", ""]
    return "\n".join(L) + "\n"


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--base", default="http://127.0.0.1:8780")
    ap.add_argument("--env-dir", default=r"C:\Work\Mentis-env\test", help="for run/launch.json and run/front.log")
    ap.add_argument("--levels", default="1", help="comma-separated agent counts, run one after another")
    ap.add_argument("--duration", type=float, default=90, help="seconds per level")
    ap.add_argument("--settle", type=float, default=30, help="seconds of quiet between levels")
    ap.add_argument("--ui", type=int, default=2)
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
    a = ap.parse_args()
    h = Harness(a)
    h.preflight()
    st, server, ms, kind = ask(h.base, "GET", "/api/server", timeout=30)
    out = pathlib.Path(a.out_root) / time.strftime("%Y%m%d-%H%M%S")
    out.mkdir(parents=True, exist_ok=True)
    (out / "mix.json").write_text(json.dumps(h.mix, indent=1) + "\n", encoding="utf-8")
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
        if k:
            time.sleep(a.settle)
        print(f"level {n}: {a.duration} s", flush=True)
        rep["levels"].append(run_level(h, n, a, sampler))
        (out / "report.json").write_text(json.dumps(rep, indent=1, default=str) + "\n", encoding="utf-8")
    sampler.done.set()
    (out / "report.json").write_text(json.dumps(rep, indent=1, default=str) + "\n", encoding="utf-8")
    (out / "report.md").write_text(markdown(rep), encoding="utf-8")
    print(f"wrote {out}")
    print(markdown(rep))


if __name__ == "__main__":
    main()
