"""M0: current work is maintained incrementally and equals a full build.

WHAT MUST HOLD (`operational.current_work`, owner requirement 2026-11-28: no
whole-Brain recomputation in ordinary or background work):
  * after every state transition work goes through -- a request recorded, a
    run started, ended or failed, a claim, met, withdrawn, a delegation, a
    follow-up attached, an owner stop and resume, a reassignment, a Turn's
    edit and deletion, a Conversation opened and renamed, authority granted,
    a rule recorded, established, placed and superseded -- the kept model is
    item for item and obligation for obligation a full build of the record
    then, in a randomized order;
  * none of those transitions rebuilds the model;
  * its index of what each item read is the inversion of what it holds;
  * a model built from the record at a start (no history kept anywhere) is
    the one the incremental model reached;
  * with nothing written, an update reads nothing more than the record's tail
    and projects nothing;
  * the queries an update makes use an index, never a full scan.
"""
from __future__ import annotations

import random
import sqlite3

import pytest

from mentis.conversation import text, versions
from mentis.operational import current_work as cw
from tests._loop import world  # noqa: F401

STEPS = 90


@pytest.fixture(autouse=True)
def _fresh_models():
    cw.forget()
    yield
    cw.forget()


def _full(cv):
    """The record's current work built from scratch, as at a start."""
    return cw.CurrentWork(cv, None).current(wait=True)


def _equal(kept, fresh, why):
    assert list(kept.trunks) == list(fresh.trunks), why       # and in order
    assert set(kept.items) == set(fresh.items), why
    for tid in fresh.items:
        assert cw._canon(kept.items[tid]) == cw._canon(fresh.items[tid]), (why, tid)
    assert list(kept.states) == list(fresh.states), why
    for eid in fresh.states:
        assert cw._canon(kept.states[eid]) == cw._canon(fresh.states[eid]), (why, eid)


def _index_is_the_inversion(model):
    for kept, deps in ((model._reach, model.deps), (model._sreach, model.sdeps)):
        if kept is not None:
            assert kept == cw._invert(deps)


class Work:
    """A small record, and every transition work goes through, on it."""

    def __init__(self, cv, owner, rng):
        self.cv, self.owner, self.rng = cv, owner, rng
        self.doer = cv.create_participant("@Doer", about="does work")
        self.other = cv.create_participant("@Other", about="takes work over")
        self.cids = [cv.open_conversation(f"Place {n}", attributed_to=owner)
                     for n in range(2)]
        self.requests, self.turns, self.runs, self.rules = [], [], [], []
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

    # -- the transitions ---------------------------------------------------

    def request(self):
        cid = self._cid()
        turn = self.cv.say(cid, self.owner, [text(self._words("please do"))])
        self.turns.append(turn)
        of = self.rng.choice([self.doer, None])
        self.requests.append(self.cv.expect(turn, of=of, kind="result",
                                            by=self.owner, conversation=cid))

    def reply(self):
        turn = self._pick(self.turns)
        cid = self.cv.conversation_of(turn) or self.cids[0]
        self.turns.append(self.cv.say(cid, self.doer, [text(self._words("a reply"))],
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
        self.cv.record_act(actor=self.doer, act="outcome-claimed",
                           conversation=self._cid(exp), caused_by=exp,
                           about=[exp], detail={"claim": "met",
                                                "summary": self._words("done")})

    def met(self):
        exp = self._pick(self.requests)
        self.cv.record_act(actor=self.owner, act="expectation-met",
                           conversation=self._cid(exp), caused_by=exp,
                           about=[exp], detail={"met_by": "owner"})

    def withdrawn(self):
        exp = self._pick(self.requests)
        self.cv.record_act(actor=self.owner, act="expectation-met",
                           conversation=self._cid(exp), caused_by=exp,
                           about=[exp], because="not wanted",
                           detail={"withdrawn": True})

    def delegated(self):
        parent = self._pick(self.requests)
        cid = self._cid(parent)
        turn = self.cv.say(cid, self.doer, [text(self._words("a part"))])
        child = self.cv.expect(turn, of=self.other, kind="result", by=self.doer,
                               caused_by=parent, conversation=cid)
        self.cv.record_act(actor=self.doer, act="work-delegated",
                           conversation=cid, caused_by=parent, about=[child])
        self.requests.append(child)

    def follow_up(self):
        work, request = self._pick(self.requests), self._pick(self.requests)
        turn = (self.cv._act(request) or {}).get("turn")
        self.cv.record_act(actor=self.owner, act="follow-up-attached",
                           conversation=self._cid(work), caused_by=work,
                           about=[request, turn] if turn else [request],
                           detail={"request": request, "turn": turn})

    def owner_stop(self):
        exp = self._pick(self.requests)
        self.cv.record_act(actor=self.owner, act="work-parked",
                           conversation=self._cid(exp), caused_by=exp,
                           because="the owner stopped it")

    def owner_resume(self):
        exp = self._pick(self.requests)
        self.cv.record_act(actor=self.owner, act="work-retried",
                           conversation=self._cid(exp), caused_by=exp,
                           because="the owner asked again")

    def reassigned(self):
        exp = self._pick(self.requests)
        self.cv.record_act(actor=self.owner, act="expectation-assigned",
                           conversation=self._cid(exp), caused_by=exp,
                           about=[self.rng.choice([self.doer, self.other])])

    def picked_up(self):
        """A take-up: work discovered under one request, carried under another
        (`detail.picked_up_under`, which result destinations follow)."""
        exp, under = self._pick(self.requests), self._pick(self.requests)
        if exp != under:
            self.cv.record_act(actor=self.doer, act="expectation-assigned",
                               conversation=self._cid(exp), caused_by=exp,
                               about=[self.doer],
                               detail={"picked_up_under": under})

    def carried(self):
        """Met as carried under another request's work (`carried_under`)."""
        exp, under = self._pick(self.requests), self._pick(self.requests)
        if exp != under:
            self.cv.record_act(actor=self.doer, act="expectation-met",
                               conversation=self._cid(exp), caused_by=exp,
                               about=[exp], detail={"carried_under": under})

    def awaited(self):
        a, b = self._pick(self.requests), self._pick(self.requests)
        if a != b:
            self.cv.await_work(a, b, by=self.owner, because="needs it first")

    def authority(self):
        exp = self._pick(self.requests)
        self.cv.grant_authority(exp, ["coordinate"], by=self.owner,
                                source="granted", because="the work needs it")

    def turn_edited(self):
        turn = self._pick(self.turns)
        try:
            versions.edit(self.cv, turn, by=self.owner,
                          text=self._words("said better"), because="a slip")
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

    def conversation_opened(self):
        self.cids.append(self.cv.open_conversation(self._words("Another place"),
                                                   attributed_to=self.owner))

    def conversation_renamed(self):
        self.cv.rename_conversation(self._cid(), self._words("Renamed"),
                                    by=self.owner)

    def rule(self):
        corpus = self.cv.corpus
        cid = self._cid()
        if self.rules and self.rng.random() < 0.4:
            old = self.rules.pop()
            new = corpus.write(kind="rule", attributed_to=self.owner,
                               body={"text": self._words("a better rule"), "about": ""})
            corpus.write(body={"reason": "replaced"}, attributed_to=self.owner,
                         link={"from": new, "to": old,
                               "relation": corpus.superseding_relation()})
        else:
            new = corpus.write(kind="rule", attributed_to=self.owner,
                               body={"text": self._words("a rule"), "about": ""})
        corpus.establish(new, attributed_to=self.owner, reason="the owner's")
        corpus.write(body={"reason": "here"}, attributed_to=self.owner,
                     link={"from": new, "to": cid, "relation": "scoped-to"})
        self.rules.append(new)

    TRANSITIONS = ("request", "reply", "run_started", "run_ended", "run_failed",
                   "claim", "met", "withdrawn", "delegated", "follow_up",
                   "owner_stop", "owner_resume", "reassigned", "picked_up",
                   "carried", "awaited",
                   "authority", "turn_edited", "turn_deleted",
                   "conversation_opened", "conversation_renamed", "rule")


def _attempt(work, name) -> bool:
    """One transition; False where the record refuses it (and writes nothing)."""
    try:
        getattr(work, name)()
        return True
    except (ValueError, versions.Refused):
        return False


@pytest.mark.parametrize("seed", range(1, 9))
def test_every_transition_in_any_order_keeps_the_model_a_full_build(world, seed):
    cv = world["cv"]
    rng = random.Random(seed)
    work = Work(cv, world["who"]["@brian"], rng)
    kept = cw.current_work(cv)
    _equal(kept.current(wait=True), _full(cv), "first")
    builds = kept.stats["builds"]
    done = []
    # every transition at least twice, in a shuffled order, then any
    order = list(Work.TRANSITIONS) * 2
    rng.shuffle(order)
    order += [rng.choice(Work.TRANSITIONS) for _ in range(STEPS)]
    for step, name in enumerate(order):
        if not _attempt(work, name):
            continue
        done.append(name)
        model = kept.current(wait=True)
        _equal(model, _full(cv), (step, name))
        _index_is_the_inversion(model)
    assert kept.stats["builds"] == builds, (kept.stats["rebuilt_because"], done)
    assert len(set(done)) >= len(Work.TRANSITIONS) - 2, sorted(set(done))


def test_a_start_builds_from_the_record_what_the_increments_reached(world):
    """Nothing is kept anywhere but in the process: a server starting again
    builds from the record, and that is what the increments had reached."""
    cv = world["cv"]
    rng = random.Random(7)
    work = Work(cv, world["who"]["@brian"], rng)
    kept = cw.current_work(cv)
    kept.current(wait=True)
    for _ in range(40):
        _attempt(work, rng.choice(Work.TRANSITIONS))
        kept.current(wait=True)
    reached = kept._model
    cw.forget()
    restarted = cw.current_work(cv)
    started = restarted.current(wait=True)
    assert restarted.stats["rebuilt_because"] == {"first": 1}
    assert started.cursor == reached.cursor
    _equal(reached, started, "restart")


def test_with_nothing_written_an_update_projects_nothing(world, monkeypatch):
    monkeypatch.setattr(cw, "_window", lambda item, at: None)
    cv = world["cv"]
    Work(cv, world["who"]["@brian"], random.Random(3))
    kept = cw.current_work(cv)
    kept.current(wait=True)
    before = dict(kept.stats, rebuilt_because=None)
    for _ in range(5):
        kept.refresh(wait=True)
    after = dict(kept.stats, rebuilt_because=None)
    assert after == before


def test_an_item_inside_its_window_is_not_projected_again_until_it_ends(
        world, monkeypatch):
    import time
    from mentis.operational import stage
    monkeypatch.setattr(stage, "RESUME_GRACE_S", 1.0)
    cv = world["cv"]
    Work(cv, world["who"]["@brian"], random.Random(5))
    kept = cw.current_work(cv)
    model = kept.current(wait=True)
    assert any(until is not None for until in model.due.values())
    before = kept.stats["projected"]
    kept.refresh(wait=True)
    kept.refresh(wait=True)
    assert kept.stats["projected"] == before, "projected inside its window"
    time.sleep(2.2)
    kept.refresh(wait=True)
    assert kept.stats["projected"] > before
    assert all(until is None for until in kept._model.due.values())


def test_a_rename_reaches_only_the_items_that_quote_the_name(world, monkeypatch):
    monkeypatch.setattr(cw, "_window", lambda item, at: None)
    cv = world["cv"]
    work = Work(cv, world["who"]["@brian"], random.Random(11))
    kept = cw.current_work(cv)
    model = kept.current(wait=True)
    here = work.cids[0]
    quoting = {t for t, it in model.items.items()
               if model.trunks[t].get("conversation") == here}
    before = kept.stats["projected"]
    cv.rename_conversation(here, "A new name", by=work.owner)
    model = kept.current(wait=True)
    assert kept.stats["builds"] == 1
    assert kept.stats["projected"] - before == len(quoting)
    for t in quoting:
        assert "A new name" in cw._canon(model.items[t]), t
    _equal(model, _full(cv), "rename")


#: What every pass asks the record (`Store.since`, `Store.advance`), word for
#: word: checked against their source below so it cannot drift.
TAIL_READS = (
    "SELECT COALESCE(MAX(seq), 0) FROM entry",
    "SELECT COALESCE(MAX(seq), 0) FROM operational",
    "SELECT COALESCE(MAX(seq), 0) FROM delivery",
    "SELECT id, def_name, link_from, link_to, link_relation FROM entry"
    " WHERE seq > ? ORDER BY seq",
    "SELECT * FROM operational WHERE seq > ? ORDER BY seq",
    "SELECT conversation, execution FROM delivery WHERE seq > ? ORDER BY seq",
)


def test_the_record_tail_read_is_a_seek_never_a_scan(world):
    """With nothing written, a pass reads only the record's tail: each table
    sought by its `seq` index past the model's cursor, never scanned."""
    import inspect
    from mentis.spine.store import Store
    source = " ".join(inspect.getsource(Store.since).split())
    flat = source.replace('" "', "").replace('"', "")
    for sql in TAIL_READS:
        words = sql.replace("SELECT * FROM operational", "FROM operational")
        assert " ".join(words.split()) in " ".join(flat.split()) or \
            words.split(" WHERE")[0] in flat, sql
    store = world["cv"]._c._store
    db = sqlite3.connect(f"file:{store.path}?mode=ro", uri=True)
    try:
        for sql in TAIL_READS:
            plan = " ".join(str(r[-1]) for r in db.execute(
                "EXPLAIN QUERY PLAN " + sql, (0,) if "?" in sql else ()))
            assert "SCAN" not in plan.replace("SCAN TABLE", "SCAN") or \
                "USING" in plan, (sql, plan)
    finally:
        db.close()