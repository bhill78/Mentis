"""Python's side of `tests/current_work.rs`: transitions written to a Brain, one per call, and
Python's kept model's answers on it.

    step <brain> <state> <seed> <name>   one transition (`init` sets the world up); prints whether
                                          the record took it
    owed <brain>                          `GET /api/owed`'s answer for every Participant the
                                          record holds and for two limits, as Python's route words
                                          it from its kept model (`read_model.owed`, `owed_by`)

The transitions are `tests/test_current_work_incremental.py`'s `Work`, with the decisions and
forms obligations read beside them.
"""
from __future__ import annotations

import json
import os
import pickle
import random
import sys

from mentis import api
from mentis.conversation import text, versions
from mentis.operational import current_work as cw
from mentis.operational import work_overview as wo
from mentis.operational.work import owed_by


def _cv(brain):
    return api.brain(api.open_corpus(brain)).conversations


class Work:
    def __init__(self, cv, owner, rng):
        self.cv, self.owner, self.rng = cv, owner, rng
        self.doer = cv.create_participant("@Doer", about="does work")
        self.other = cv.create_participant("@Other", about="takes work over")
        self.cids = [cv.open_conversation(f"Place {n}", attributed_to=owner) for n in range(2)]
        self.requests, self.turns, self.runs, self.decisions, self.forms = [], [], [], [], []
        self.n = 0
        for _ in range(4):
            self.request()

    def _pick(self, rows):
        return self.rng.choice(rows) if rows else None

    def _cid(self, exp=None):
        if exp:
            return (self.cv._act(exp) or {}).get("conversation") or self.cids[0]
        return self.rng.choice(self.cids)

    def _words(self, what):
        self.n += 1
        return f"{what} {self.n}"

    def request(self):
        cid = self._cid()
        turn = self.cv.say(cid, self.owner, [text(self._words("please do"))])
        self.turns.append(turn)
        of = self.rng.choice([self.doer, self.owner, None])
        self.requests.append(self.cv.expect(turn, of=of, kind="result", by=self.owner,
                                            conversation=cid))

    def reply(self):
        turn = self._pick(self.turns)
        cid = self.cv.conversation_of(turn) or self.cids[0]
        who = self.rng.choice([self.doer, self.owner, self.other])
        self.turns.append(self.cv.say(cid, who, [text(self._words("a reply"))],
                                      replies_to=turn))

    def run_started(self):
        exp = self._pick(self.requests)
        inst = f"inst-{self._words('run').split()[1]}"
        start = self.cv.record_act(actor=self.doer, act="execution-started",
                                   conversation=self._cid(exp), caused_by=exp,
                                   execution=inst, runtime="codex")
        self.runs.append((exp, start, inst))

    def _run_end(self, act, **kw):
        if not self.runs:
            return self.run_started()
        exp, start, inst = self.runs.pop(self.rng.randrange(len(self.runs)))
        self.cv.record_act(actor=self.doer, act=act, conversation=self._cid(exp),
                           caused_by=start, execution=inst, **kw)

    def run_ended(self):
        self._run_end("result-returned")

    def run_failed(self):
        self._run_end("delivery-failed", because="it fell over")

    def claim(self):
        exp = self._pick(self.requests)
        self.cv.record_act(actor=self.doer, act="outcome-claimed", conversation=self._cid(exp),
                           caused_by=exp, about=[exp],
                           detail={"claim": "met", "summary": self._words("done")})

    def met(self):
        exp = self._pick(self.requests)
        self.cv.record_act(actor=self.owner, act="expectation-met", conversation=self._cid(exp),
                           caused_by=exp, about=[exp], detail={"met_by": "owner"})

    def withdrawn(self):
        exp = self._pick(self.requests)
        self.cv.record_act(actor=self.owner, act="expectation-met", conversation=self._cid(exp),
                           caused_by=exp, about=[exp], because="not wanted",
                           detail={"withdrawn": True})

    def delegated(self):
        parent = self._pick(self.requests)
        cid = self._cid(parent)
        turn = self.cv.say(cid, self.doer, [text(self._words("a part"))])
        child = self.cv.expect(turn, of=self.other, kind="result", by=self.doer,
                               caused_by=parent, conversation=cid)
        self.cv.record_act(actor=self.doer, act="work-delegated", conversation=cid,
                           caused_by=parent, about=[child])
        self.requests.append(child)

    def reassigned(self):
        exp = self._pick(self.requests + self.decisions)
        self.cv.record_act(actor=self.owner, act="expectation-assigned",
                           conversation=self._cid(exp), caused_by=exp,
                           about=[self.rng.choice([self.doer, self.other, self.owner])])

    def coordinated(self):
        """The owner names who coordinates a piece of work (`coordination-assigned`)."""
        exp = self._pick(self.requests)
        who = self.rng.choice([self.doer, self.other, self.owner])
        self.cv.record_act(actor=self.owner, act="coordination-assigned",
                           conversation=self._cid(exp), caused_by=exp, about=[who],
                           detail={"coordinator": who})

    def awaited(self):
        a, b = self._pick(self.requests), self._pick(self.requests)
        if a != b:
            self.cv.await_work(a, b, by=self.owner, because="needs it first")

    def decision(self):
        """A decision asked as its own Turn, of the owner, under some work."""
        work = self._pick(self.requests)
        cid = self._cid(work)
        turn = self.cv.say(cid, self.doer, [text(self._words("which way?"))])
        self.turns.append(turn)
        self.decisions.append(self.cv.expect(
            turn, of=self.owner, kind="decision", by=self.doer, caused_by=work,
            conversation=cid, detail={"options": ["left", "right"]}))

    def answered(self):
        """Any reply of the person asked answers a decision asked as its own Turn."""
        d = self._pick(self.decisions)
        if d is None:
            return self.decision()
        act = self.cv._act(d)
        self.turns.append(self.cv.say(act["conversation"], self.owner,
                                      [text(self._words("left"))], replies_to=act["turn"]))

    def form(self):
        """A form of two questions on a post, each its own decision expectation."""
        work = self._pick(self.requests)
        cid = self._cid(work)
        post = self.cv.say(cid, self.doer, [text(self._words("two questions"))])
        self.turns.append(post)
        form = self.cv.record_act(actor=self.doer, act="decision-form", conversation=cid,
                                  caused_by=work, turn=post, detail={"questions": 2})
        for i in range(2):
            q = self.cv.expect(post, of=self.owner, kind="decision", by=self.doer,
                               caused_by=work, conversation=cid,
                               detail={"form": form, "index": i,
                                       "question": self._words("which?"),
                                       "options": ["a", "b"]})
            self.forms.append((q, post, cid))

    def form_answered(self):
        if not self.forms:
            return self.form()
        q, post, cid = self.forms.pop(self.rng.randrange(len(self.forms)))
        reply = self.cv.say(cid, self.owner, [text(self._words("a"))], replies_to=post)
        self.turns.append(reply)
        self.cv.record_act(actor=self.owner, act="decision-answered", conversation=cid,
                           caused_by=q, turn=reply,
                           detail={"reply": reply, "option": "a"})

    def turn_edited(self):
        turn = self._pick(self.turns)
        try:
            versions.edit(self.cv, turn, by=self.owner, text=self._words("said better"),
                          because="a slip")
        except versions.Refused:
            pass

    def turn_deleted(self):
        if len(self.turns) < 3:
            return
        turn = self.turns.pop(self.rng.randrange(len(self.turns)))
        try:
            versions.delete(self.cv, turn, by=self.owner, because="review")
        except versions.Refused:
            pass

    def conversation_renamed(self):
        self.cv.rename_conversation(self._cid(), self._words("Renamed"), by=self.owner)

    def run_recovered(self):
        self._run_end("result-recovered", because="its waiter died")

    def claim_partly(self):
        exp = self._pick(self.requests)
        self.cv.record_act(actor=self.doer, act="outcome-claimed", conversation=self._cid(exp),
                           caused_by=exp, about=[exp],
                           detail={"result": "partly", "summary": self._words("half"),
                                   "claimed_by": f"inst-{self.n}"})

    def claim_not_met(self):
        exp = self._pick(self.requests)
        self.cv.record_act(actor=self.doer, act="outcome-claimed", conversation=self._cid(exp),
                           caused_by=exp, about=[exp],
                           detail={"result": "not-met", "summary": self._words("no")})

    def delegated_back(self):
        """A child delegated to be handed back: the work waits on it (`returns_to`)."""
        parent = self._pick(self.requests)
        cid = self._cid(parent)
        turn = self.cv.say(cid, self.doer, [text(self._words("a part to return"))])
        child = self.cv.expect(turn, of=self.other, kind="result", by=self.doer,
                               caused_by=parent, conversation=cid,
                               detail={"returns_to": parent})
        self.cv.record_act(actor=self.doer, act="work-delegated", conversation=cid,
                           caused_by=parent, about=[child])
        self.requests.append(child)

    def continued(self):
        """The owner continues a request: theirs, under it, with authority whose origin is it."""
        work = self._pick(self.requests)
        act = self.cv._act(work)
        if act is None or act.get("actor") != self.owner:
            raise ValueError("only the requester continues it")
        cid = self._cid(work)
        turn = self.cv.say(cid, self.owner, [text(self._words("go on"))])
        cont = self.cv.expect(turn, of=self.doer, kind="result", by=self.owner,
                              caused_by=work, conversation=cid)
        self.cv.record_act(actor=self.owner, act="authority-granted", conversation=cid,
                           caused_by=cont, detail={"operations": [], "source": "continued",
                                                   "origin": work})
        self.requests.append(cont)

    def owner_followed(self):
        """The doer answers a request on a post; the owner replies to that answer and records a
        request on the reply: a later round of the same work (`threads.owner_replied_later`)."""
        exp = self._pick(self.requests)
        act = self.cv._act(exp)
        if act is None:
            raise ValueError("no request")
        cid = act.get("conversation") or self.cids[0]
        answer = self.cv.say(cid, self.doer, [text(self._words("here it is"))],
                             replies_to=act.get("turn"))
        self.cv.record_act(actor=self.doer, act="turn-said", conversation=cid,
                           caused_by=exp, turn=answer,
                           detail={"answers_request": exp, "answers_turn": act.get("turn")})
        reply = self.cv.say(cid, self.owner, [text(self._words("now this"))],
                            replies_to=answer)
        self.turns.extend([answer, reply])
        self.requests.append(self.cv.expect(reply, of=self.doer, kind="result",
                                            by=self.owner, conversation=cid))

    # -- produced work (`stage.py`'s git path): a repository the test made, named by
    # MENTIS_STAGE_REPO; worktrees, commits on them, review children and their verdicts
    MISSING = "0123456789abcdef0123456789abcdef01234567"

    def _workflows(self):
        have = getattr(self, "wfs", None)
        if have:
            return have
        body = lambda name, text: {
            "name": name, "about": name, "text": text, "projects": [],
            "activities": [{"key": "do", "what": "do the work", "who": {"role": "the carrier"},
                            "done_when": "done"},
                           {"key": "check", "what": "check it", "who": {"role": "a reviewer"},
                            "done_when": "checked"}],
            "decisions": [], "done_when": "all of it done", "requires": []}
        self.wfs = [self.cv.corpus.create_and_establish(
            kind="workflow", body=body(f"Flow {n}", f"text {n}"), attributed_to=self.owner)
            for n in range(3)]
        return self.wfs

    def wf_named(self):
        exp = self._pick(self.requests)
        wf = self.rng.choice(self._workflows())
        self.cv.record_act(actor=self.owner, act="expectation-assigned",
                           conversation=self._cid(exp), caused_by=exp, about=[],
                           detail={"governed": [wf]})

    def wf_changed(self):
        from mentis.conversation import workflow_change
        exp = self._pick(self.requests)
        wf = self.rng.choice(self._workflows())
        change = workflow_change.check(self.cv, exp, wf, because="it turned out different",
                                       evidence=[self.rng.choice(self.turns)], role="owner")
        workflow_change.record(self.cv, change, by=self.owner)

    def wf_placed(self):
        from mentis.conversation import SCOPED_TO
        wf = self.rng.choice(self._workflows())
        where = self.rng.choice(self.cids + [self.cv.whole_brain(create=True, by=self.owner)])
        self.cv._c.write(body={"reason": "applies here"}, attributed_to=self.owner,
                         link={"from": wf, "to": where, "relation": SCOPED_TO})

    def wf_delegated(self):
        wf = self.rng.choice(self._workflows())
        parent = self._pick(self.requests)
        cid = self._cid(parent)
        turn = self.cv.say(cid, self.doer, [text(self._words("a step"))])
        child = self.cv.expect(turn, of=self.other, kind="result", by=self.doer,
                               caused_by=parent, conversation=cid,
                               detail={"activity": f"{wf}#" + self.rng.choice(["do", "check"])})
        self.cv.record_act(actor=self.doer, act="work-delegated", conversation=cid,
                           caused_by=parent, about=[child])
        self.requests.append(child)

    def _git(self):
        import subprocess
        repo = os.environ.get("MENTIS_STAGE_REPO")
        if not repo:
            raise ValueError("no repository for produced work")
        shas = subprocess.run(["git", "-C", repo, "rev-list", "--all"], capture_output=True,
                              text=True, check=True).stdout.split()
        return repo, sorted(shas)

    def provisioned(self):
        repo, shas = self._git()
        exp = self._pick(self.requests)
        self.cv.record_act(actor=self.doer, act="worktree-provisioned",
                           conversation=self._cid(exp), caused_by=exp,
                           detail={"repo": repo, "branch": f"work-{self.n}",
                                   "integration_target": self.rng.choice(
                                       ["main", "side", None, "mentis/x", "nosuch"]),
                                   "base_commit": self.rng.choice(shas + [None])})
        self.worktrees = getattr(self, "worktrees", []) + [exp]

    def committed(self):
        repo, shas = self._git()
        # mostly where a worktree was provisioned, so the stage has a repository to read
        held = getattr(self, "worktrees", [])
        exp = self._pick(held if held and self.rng.random() < 0.85 else self.requests)
        self.cv.record_act(actor=self.doer, act="worktree-committed",
                           conversation=self._cid(exp), caused_by=exp,
                           detail={"commit": self.rng.choice(shas + [self.MISSING])})

    def verdict(self):
        repo, shas = self._git()
        exp = self._pick(getattr(self, "reviews", []) or self.requests)
        self.cv.record_act(actor=self.doer, act="review-verdict", conversation=self._cid(exp),
                           caused_by=exp, about=[exp],
                           detail={"verdict": self.rng.choice(["pass", "PASS", "block",
                                                               "incomplete"]),
                                   "commit": self.rng.choice(shas + [None]),
                                   "lacks": self.rng.choice([[], ["tests"]])})

    def review_delegated(self):
        parent = self._pick(self.requests)
        cid = self._cid(parent)
        turn = self.cv.say(cid, self.doer, [text(self._words("Review the change"))])
        child = self.cv.expect(turn, of=self.other, kind="result", by=self.doer,
                               caused_by=parent, conversation=cid)
        self.cv.record_act(actor=self.doer, act="work-delegated", conversation=cid,
                           caused_by=parent, about=[child])
        self.requests.append(child)
        self.reviews = getattr(self, "reviews", []) + [child]

    def review_ended(self):
        """A review child's run ends, its answer a verdict in words (or none)."""
        reviews = set(getattr(self, "reviews", []))
        mine = [r for r in self.runs if r[0] in reviews]
        if not mine:
            child = self._pick(sorted(reviews))
            if child is None:
                raise ValueError("no review")
            inst = f"inst-{self._words('run').split()[1]}"
            start = self.cv.record_act(actor=self.doer, act="execution-started",
                                       conversation=self._cid(child), caused_by=child,
                                       execution=inst, runtime="codex")
            mine = [(child, start, inst)]
        exp, start, inst = self.rng.choice(mine)
        if (exp, start, inst) in self.runs:
            self.runs.remove((exp, start, inst))
        self.cv.record_act(actor=self.doer, act="result-returned", conversation=self._cid(exp),
                           caused_by=start, execution=inst,
                           because=self.rng.choice(["PASS - all good", "Verdict: block",
                                                    "could not run the suite", "done"]))

    # -- results (`result_destinations.structural`): what work returned, attached, claimed, and
    # the edges that make other requests part of it
    def _admit(self, words):
        from mentis import artifacts
        return artifacts.hold(self.cv.corpus, self.cv, words.encode(), act="artifact-returned",
                              actor=self.doer, source="test", door="runtime")

    def returned_artifact(self):
        """A run hands bytes back and returns them, with a foreign Admission beside them."""
        from mentis import artifacts
        if not self.runs:
            self.run_started()
        exp, start, inst = self.runs.pop(self.rng.randrange(len(self.runs)))
        cid = self._cid(exp)
        held = artifacts.hold(self.cv.corpus, self.cv, self._words("bytes").encode(),
                              act="artifact-returned", actor=self.doer, source="test",
                              door="runtime", execution=inst, conversation=cid,
                              caused_by=start)
        foreign = self._admit(self._words("foreign"))
        self.admissions = getattr(self, "admissions", []) + [held["admission"]]
        answer = self.cv.say(cid, self.doer, [text(self._words("here it is"))])
        self.cv.record_act(actor=self.doer, act="result-returned", conversation=cid,
                           caused_by=start, execution=inst, turn=answer,
                           detail={"returned_artifacts": self.rng.choice([
                               [held["admission"], foreign["admission"]],
                               [held["admission"], "not-an-admission", 7],
                               [foreign["admission"]]])})

    def attached(self):
        """A result Turn with a file attached, submitted on that Turn."""
        from mentis import artifacts
        from mentis.conversation import PRODUCED
        exp = self._pick(self.requests)
        cid = self._cid(exp)
        corpus = self.cv.corpus
        held = self._admit(self._words("attached"))
        adm = held["admission"]
        turn = self.cv.say(cid, self.doer, [text(self._words("attached")),
                                            {"type": "file", "ref": adm}])
        made = self.cv.record_act(actor=self.doer, act="artifact-submitted", conversation=cid,
                                  turn=turn, about=[adm], caused_by=exp)
        corpus.write(body={"reason": "submitted"}, attributed_to=self.doer,
                     link={"from": made, "to": adm, "relation": PRODUCED})
        self.cv.record_act(actor=self.doer, act=self.rng.choice(["outcome-claimed",
                                                                 "result-recovered"]),
                           conversation=cid, caused_by=exp, about=[exp],
                           detail={"reply_turn": turn, "claim": "met",
                                   "summary": self._words("attached")})
        self.admissions = getattr(self, "admissions", []) + [adm]

    def claimed_results(self):
        exp = self._pick(self.requests)
        refs = list(getattr(self, "admissions", []))[-2:] + [self._pick(self.turns), exp,
                                                              "ent-nothinghere"]
        self.cv.record_act(actor=self.doer, act="outcome-claimed", conversation=self._cid(exp),
                           caused_by=exp, about=[exp],
                           detail={"claim": "met", "summary": self._words("claimed"),
                                   "results": refs})

    def picked_up(self):
        a, b = self._pick(self.requests), self._pick(self.requests)
        if a == b:
            raise ValueError("the same request")
        self.cv.record_act(actor=self.owner, act="expectation-assigned",
                           conversation=self._cid(a), caused_by=a, about=[self.doer],
                           detail={"picked_up_under": b})

    def carried(self):
        a, b = self._pick(self.requests), self._pick(self.requests)
        if a == b:
            raise ValueError("the same request")
        self.cv.record_act(actor=self.doer, act="expectation-met", conversation=self._cid(a),
                           caused_by=a, about=[a], detail={"carried_under": b})

    def follow_up(self):
        a, b = self._pick(self.requests), self._pick(self.requests)
        if a == b:
            raise ValueError("the same request")
        self.cv.record_act(actor=self.owner, act="follow-up-attached",
                           conversation=self._cid(a), caused_by=a, detail={"request": b})

    TRANSITIONS = ("request", "reply", "run_started", "run_ended", "run_failed", "claim", "met",
                   "withdrawn", "delegated", "reassigned", "awaited", "decision", "answered",
                   "form", "form_answered", "turn_edited", "turn_deleted",
                   "conversation_renamed", "run_recovered", "claim_partly",
                   "claim_not_met", "delegated_back", "continued", "owner_followed")


GIT_TRANSITIONS = ("provisioned", "committed", "verdict", "review_delegated", "review_ended")


def _deployed():
    """What the server runs, as the test says (MENTIS_STAGE_DEPLOYED: a commit, or empty for
    none), the same both sides; else this process's own."""
    from mentis.operational import stage
    dep = os.environ.get("MENTIS_STAGE_DEPLOYED")
    if dep is not None:
        stage.deployed_commit = lambda: ((dep or None),
                                         (None if dep else "nothing is deployed here"))
    return list(stage.deployed_commit())


def step(brain, state, seed, name):
    cv = _cv(brain)
    if name == "init":
        owner = wo.owner_of(cv) or cv.create_participant("@Owner", about="owns it")
        work = Work(cv, owner, random.Random(int(seed)))
    else:
        with open(state, "rb") as f:
            kept = pickle.load(f)
        work = Work.__new__(Work)
        work.__dict__.update(kept)
        work.cv = cv
        try:
            getattr(work, name)()
        except (ValueError, versions.Refused):
            print(json.dumps(False))
            return
    kept = {k: v for k, v in work.__dict__.items() if k != "cv"}
    with open(state, "wb") as f:
        pickle.dump(kept, f)
    print(json.dumps(True))


def owed(brain):
    cv = _cv(brain)
    model = cw.CurrentWork(cv, None).current(wait=True)
    who = sorted({s["expected_of"] for s in model.states.values() if s["expected_of"]}
                 | {s["requested_by"] for s in model.states.values() if s["requested_by"]}
                 | {"ent-nobody"})
    out = {"trunks": list(model.trunks)}
    for p in who:
        rows = model.owed(participant=p)
        for limit in (10, 1000):
            out[f"{p} {limit}"] = json.dumps(owed_by(cv, p, limit=limit, owed=rows),
                                             default=str)
    print(json.dumps(out))


def status(brain, every=1, runtime=None):
    """`trunk_status` of every trunk (every `every`th), as an item reads it, for the record's
    owner."""
    from mentis.operational.work import trunk_status
    cv = _cv(brain)
    trunks = [a["id"] for a in wo._trunks(cv)][::every]
    viewer = wo.owner_of(cv)
    out = {}
    for t in trunks:
        try:
            ts = trunk_status(cv, t, viewer=viewer, runtime=runtime or cw.RUNTIME)
        except Exception as exc:                          # noqa: BLE001
            out[t] = f"error: {type(exc).__name__}: {exc}"
            continue
        out[t] = json.dumps({"state": ts["state"], "you_owe": ts["you_owe"],
                             "children": ts["children"], "last_act": ts["last_act"],
                             "carrier": ts["carrier"]["value"]["participant"]},
                            default=str)
    print(json.dumps({"viewer": viewer, "items": out}))


def items(brain, every=1, runtime=None):
    """`work_overview.project` of every trunk (every `every`th) for the record's owner, as the
    kept model projects each (`current_work._project`: its own motion), the result index and
    update Turns included."""
    cv = _cv(brain)
    deployed = _deployed()
    trunks = wo._trunks(cv)[::every]
    viewer = wo.owner_of(cv)
    ctx = wo._Ctx(cv)
    out = {}
    for a in trunks:
        ctx.motion, ctx.visiting = {}, set()
        try:
            item = wo.project(ctx, a, viewer=viewer, runtime=runtime or cw.RUNTIME)
        except Exception as exc:                          # noqa: BLE001
            out[a["id"]] = f"error: {type(exc).__name__}: {exc}"
            continue
        out[a["id"]] = json.dumps(item, default=str)
    print(json.dumps({"viewer": viewer, "items": out, "deployed": deployed}))


def op(brain, runtime=None):
    """`Surface.work_overview` Brain-wide and for every Conversation with work, at two limits,
    as the agent door answers it (`json.dumps(result, default=str)`)."""
    from mentis.worker import Surface
    cv = _cv(brain)
    cids = sorted({a.get("conversation") for a in wo._trunks(cv) if a.get("conversation")})
    surface = Surface(brain)
    if runtime is not None:
        cw.current_work(surface.cv, observe=lambda: runtime)
    out = {}
    for cid in [None] + cids:
        for limit in (None, 2):
            got = surface.work_overview(cid, limit)
            out[f"{cid or ''}|{limit or ''}"] = json.dumps(got, default=str)
        # Every page of one, walked by `next_offset` to the end (D5).
        got = surface.work_overview(cid, 1)
        while got.get("next_offset") is not None:
            at = got["next_offset"]
            got = surface.work_overview(cid, 1, offset=at)
            out[f"{cid or ''}|1|{at}"] = json.dumps(got, default=str)
    print(json.dumps(out))


def work(brain, runtime=None):
    """`GET /api/work` as Python's route answers the owner (`wo.overview`, then the owner binding
    `result_destinations.overview`), for a spread of queries: every Conversation, a limit, today's
    ledger from a few points in the record's time, `completed_since`. `{query: body}`; the body is
    `json.dumps(answer, default=str)`, as `_send` sends it."""
    import urllib.parse
    from mentis.operational import result_destinations as rd
    cv = _cv(brain)
    viewer = wo.owner_of(cv)
    trunks = wo._trunks(cv)
    cids = sorted({a.get("conversation") for a in trunks if a.get("conversation")})
    ats = sorted(float(a["at"]) for a in cv.history(act="expectation-recorded"))
    points = [wo.iso(ats[len(ats) * k // 4]) for k in (1, 2, 3)] if ats else []
    queries = [{}, {"limit": "1"}] + [{"conversation": c} for c in cids]
    for p in points:
        queries += [{"active_since": p}, {"active_since": p, "completed_since": points[0]},
                    {"completed_since": p, "limit": "2"}]
    out = {}
    for q in queries:
        got = wo.overview(cv, viewer=viewer, runtime=runtime or cw.RUNTIME,
                          conversation=q.get("conversation"),
                          completed_since=q.get("completed_since"),
                          active_since=q.get("active_since"),
                          limit=int(q["limit"]) if "limit" in q else None)
        out[urllib.parse.urlencode(q)] = json.dumps(rd.overview(cv, got), default=str)
    print(json.dumps(out))


def standing(brain):
    """`GET /api/work` for the owner from a model that failed and has fallen behind: built, then a
    new request recorded in one Conversation, then answered from the model as it stood, with its
    `standing`. `{query: body}`, Brain-wide, that Conversation and another."""
    import urllib.parse
    from mentis.operational import read_model as rm
    from mentis.operational import result_destinations as rd
    cv = _cv(brain)
    viewer = wo.owner_of(cv)
    reading = rm.PythonReadModel(cv)
    kept = reading._kept
    kept.refresh()
    held = kept._model
    cids = sorted({a.get("conversation") for a in held.trunks.values()
                   if a.get("conversation")})
    turn = cv.say(cids[0], viewer, [text("please do this too")])
    cv.expect(turn, of=None, kind="result", by=viewer, conversation=cids[0])
    kept.current = lambda **_: held
    kept.failed = "forced"
    out = {}
    for q in [{}, {"conversation": cids[0]}, {"conversation": cids[-1]}]:
        view = reading.work_items(rm.Scope(conversation=q.get("conversation")))
        got = wo.overview(cv, viewer=viewer, runtime=view.runtime,
                          conversation=q.get("conversation"), kept=view)
        got = rd.overview(cv, got)
        if view.standing:
            got = {**got, "standing": view.standing}
        out[urllib.parse.urlencode(q)] = json.dumps(got, default=str)
    print(json.dumps(out))


def detail(brain, runtime=None):
    """`GET /api/work/<id>` as Python's route answers the owner (`wo.detail`, then the owner binding
    `result_destinations.detail`), for every trunk, plain and with the owner named. `{id?query: body}`;
    a cursor is asked too, and is Python's. The body is `json.dumps(answer, default=str)`."""
    import urllib.parse
    from mentis.operational import result_destinations as rd
    cv = _cv(brain)
    viewer = wo.owner_of(cv)
    out = {}
    for a in wo._trunks(cv):
        for q in ({}, {"viewer": viewer}):
            got = wo.detail(cv, a["id"], viewer=q.get("viewer") or viewer,
                            runtime=runtime or cw.RUNTIME)
            got = rd.detail(cv, got)
            out[a["id"] + "?" + urllib.parse.urlencode(q)] = json.dumps(got, default=str)
    print(json.dumps(out))


def grow(brain, count):
    """`count` Turns in unrelated Conversations (none linked to any request): history the drawer must not read."""
    cv = _cv(brain)
    owner = wo.owner_of(cv)
    count = int(count)
    turns = 0
    for at in range(max(1, count // 20)):
        home = cv.open_conversation(f"Unrelated archive {at}", attributed_to=owner)
        for number in range(20):
            if turns >= count:
                break
            cv.say(home, owner, [text(f"archived background material {at} {number}")])
            turns += 1
    print(json.dumps({"turns": turns}))


def runtime_of(brain):
    """A run observation for every run the record leaves open, in turn going (its handle busy),
    ended by the runtime (one with a zero exit, one with an error), and not held here; the same
    JSON both sides project with. `why_not` None: it could be asked."""
    cv = _cv(brain)
    starts = [a for a in cv.history(act="execution-started") if a.get("execution")]
    ended = {a.get("caused_by") for a in cv.history(
        act=("result-returned", "delivery-failed", "result-recovered"))}
    runs, instances = {}, {}
    for n, s in enumerate(a for a in starts if a["id"] not in ended):
        at = float(s["at"])
        kind = n % 4
        if kind == 3:
            continue
        o = {"run": s["id"], "instance": s["execution"], "opened_at": at,
             "performing_since": at + 1.0, "ended_at": None, "running": kind == 0,
             "last_event": {"kind": "tool", "at": at + 2.0, "what": "tool call: Read"},
             "activity": "Reading a file" if kind == 0 else None,
             "activity_at": at + 2.0 if kind == 0 else None,
             "stop": None, "outcome": None, "permission": None, "permissions": [],
             "workers": []}
        if kind in (1, 2):
            o["ended_at"] = at + 3.0
            o["exit_code"] = 0 if kind == 1 else 2
        runs[s["id"]] = o
        instances[s["execution"]] = "busy" if kind == 0 else "finished"
    return {"runs": runs, "instances": instances, "why_not": None}


def _runtime(argv, at):
    """The runtime a command was given (`--runtime <file>`), else no live feed."""
    if "--runtime" in argv:
        with open(argv[argv.index("--runtime") + 1], encoding="utf-8") as f:
            return json.load(f)
    return cw.RUNTIME


def _dispatch(argv):
    what = argv[1]
    rt = _runtime(argv, None) if "--runtime" in argv else None
    args = [a for i, a in enumerate(argv) if a != "--runtime"
            and (i == 0 or argv[i - 1] != "--runtime")]
    if what == "step":
        step(*args[2:6])
    elif what == "owed":
        owed(args[2])
    elif what == "op":
        op(args[2], rt)
    elif what == "work":
        work(args[2], rt)
    elif what == "standing":
        standing(args[2])
    elif what == "detail":
        detail(args[2], rt)
    elif what == "grow":
        grow(args[2], args[3])
    elif what == "items":
        items(args[2], int(args[3]) if len(args) > 3 else 1, rt)
    elif what == "status":
        status(args[2], int(args[3]) if len(args) > 3 else 1, rt)
    elif what == "runtime":
        with open(args[3], "w", encoding="utf-8") as f:
            json.dump(runtime_of(args[2]), f)
    else:
        raise SystemExit(f"unknown {what}")


def _serve():
    import contextlib
    import io
    import traceback
    from mentis.operational import stage

    orig_open_corpus = api.open_corpus
    orig_deployed = stage.deployed_commit
    opened = []

    def tracked_open_corpus(*a, **kw):
        corpus = orig_open_corpus(*a, **kw)
        opened.append(corpus)
        return corpus

    api.open_corpus = tracked_open_corpus
    base_env = os.environ.copy()
    real_out = sys.stdout
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        req = json.loads(line)
        req_args = req["args"]
        req_env = req.get("env") or []
        buf = io.StringIO()
        try:
            os.environ.clear()
            os.environ.update(base_env)
            for k, v in req_env:
                os.environ[k] = v
            stage.deployed_commit = orig_deployed
            for cache_name in ("_ANCESTORS", "_FAILED", "_GRAPHS", "_VERSIONS", "_SEEN_REPOS", "_ANSWER"):
                cache_obj = getattr(stage, cache_name, None)
                if hasattr(cache_obj, "clear"):
                    cache_obj.clear()
            with contextlib.redirect_stdout(buf):
                _dispatch(["current_work_side.py", *req_args])
            resp = {"ok": True, "stdout": buf.getvalue()}
        except BaseException:  # noqa: BLE001
            resp = {"ok": False, "error": traceback.format_exc(), "stdout": buf.getvalue()}
        finally:
            while opened:
                c = opened.pop()
                with contextlib.suppress(Exception):
                    c.close()
            stage.deployed_commit = orig_deployed
            os.environ.clear()
            os.environ.update(base_env)
        real_out.write(json.dumps(resp) + "\n")
        real_out.flush()


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "serve":
        _serve()
    else:
        _dispatch(sys.argv)
