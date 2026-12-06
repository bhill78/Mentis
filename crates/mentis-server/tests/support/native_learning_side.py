"""Python's side of `tests/native_learning.rs`: requests whose run ends `learning.consider` reads.

    python native_learning_side.py seed <brain dir>               prints the requests to end, in order
    python native_learning_side.py consider <brain dir> <ids...>  `consider` for each, as a run end
    python native_learning_side.py rows <brain dir> <seq json>     what was written after the seed
"""

from __future__ import annotations

import json
import pathlib
import sqlite3
import sys

from mentis.api import brain, create_corpus, open_corpus
from mentis.conversation import text
from mentis.operational import learning

EXECUTION = "exe-learning-oracle"


def seed(root):
    corpus = create_corpus(root)
    b = brain(corpus)
    cv = b.conversations
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    helper = cv.create_participant("@Helper")
    c = cv.open_conversation("Learning", attributed_to=owner)
    for p in (owner, agent, helper):
        cv.join(p, c, attributed_to=owner)
    # Reproduce the legacy/demo shape: a Conversation may have an establishing link, but that
    # never makes the container itself adopted guidance for learning evaluation.
    cv.corpus.establish(c, attributed_to=owner, reason="legacy conversation establishment")

    def request(words, by=owner, of=agent, caused_by=None, detail=None, kind="result"):
        turn = cv.say(c, by, [text(words)], addressed_to=[of] if of else None, written_by=by)
        extra = {} if caused_by is None else {"caused_by": caused_by}
        return cv.expect(turn, of=of, kind=kind, by=by, detail=detail, **extra)

    def act(exp, what, by=agent, detail=None, because=None, about=None, under=None):
        a = cv._act(exp)
        return cv.record_act(actor=by, act=what, conversation=c, turn=a["turn"],
                             caused_by=under or exp, because=because, about=about or [],
                             detail=detail or {})

    def claim(exp, result, summary, by=agent):
        return act(exp, "outcome-claimed", by=by,
                   detail={"result": result, "summary": summary})

    def started(exp, by=agent):
        return act(exp, "execution-started", by=by, detail={"execution": EXECUTION})

    def failed(exp, because, under=None, **detail):
        return act(exp, "delivery-failed", because=because, under=under,
                   detail={"terminal": "failed", **detail})

    def finding(parent, work):
        turn = cv.say(c, agent, [text(work)])
        exp = cv.expect(turn, of=None, kind="result", by=agent, caused_by=parent,
                        because=work)
        cv.record_act(actor=agent, act="work-discovered", conversation=c, turn=turn,
                      caused_by=parent, about=[exp], because=work)
        return exp

    # Adopted material, so the claims' words are read against it (`_adopted`'s `considered`).
    lesson = cv.corpus.write(kind="lesson", attributed_to=owner,
                             body={"text": "Flaky network mounts need a retry budget."})
    cv.corpus.establish(lesson, attributed_to=owner, reason="adopted")
    assert cv.corpus.stands(lesson)["stands"]
    out = []
    # Nothing differs: one run, one met claim.
    plain = request("Do the plain thing.")
    started(plain)
    claim(plain, "met", "Done.")
    out.append(plain)
    # Corrected twice, still short: a deviation. Asked again unchanged: deduped.
    twice = request("Fix the flaky import.")
    claim(twice, "not-met", "The import still fails on Windows.")
    claim(twice, "not-met", "Still failing: the path separator.")
    out += [twice, twice]
    # Corrected twice and then met: an adaptation, with the chronology in the brief.
    adapted = request("Make the report render élégamment.")
    claim(adapted, "not-met", "Wrong column order.")
    claim(adapted, "partly", "Columns fixed; totals next.")
    claim(adapted, "not-met", "Totals wrong.")
    claim(adapted, "met", "Report renders; totals checked.")
    act(adapted, "expectation-met", detail={"reconciled_from": "opr-earlier"})
    out.append(adapted)
    # One correction only: ruled out.
    once = request("Rename the setting.")
    claim(once, "not-met", "Missed one caller.")
    out.append(once)
    # Failed twice (one before a run, one under its run), a stop not a failure.
    failing = request("Run the migration.")
    failed(failing, "the runtime crashed: exit 3")
    began = started(failing)
    failed(failing, "x" * 30 + " the adapter's \"socket\" disconnected \u2014 \u00e9 " + "word " * 120, under=began)
    failed(failing, "stopped by the owner", terminal="cancelled")
    out.append(failing)
    # One failure and an interruption: first of its kind.
    single = request("Run the import once.")
    failed(single, "server restarted", terminal="interrupted")
    failed(single, "the model refused the tool")
    out.append(single)
    # Failures already shown to an open evaluation, and one more: being evaluated.
    shown = request("Sync the mirrors.")
    f1 = failed(shown, "mirror one timed out")
    f2 = failed(shown, "mirror two timed out")
    request("evaluate the failures", by=agent, of=agent, caused_by=shown, detail={
        "learning_evaluation": True, "signal": "repeated-failure",
        "signals": [{"signal": "repeated-failure", "counted": [f1, f2]}],
        "evidence": [f1, f2]})
    failed(shown, "mirror three timed out")
    out.append(shown)
    # Two fresh failures after an answered evaluation: fires again, "since" it.
    again = request("Publish the docs.")
    g1 = failed(again, "docs build failed")
    g2 = failed(again, "docs build failed again")
    ev = request("evaluate the docs failures", by=agent, of=agent, caused_by=again, detail={
        "learning_evaluation": True, "signal": "repeated-failure",
        "signals": [{"signal": "repeated-failure", "counted": [g1, g2]}],
        "evidence": [g1]})
    act(ev, "expectation-met", detail={"result": "met"})
    failed(again, "docs link check failed")
    failed(again, "docs upload refused")
    out.append(again)
    # After a met claim: work handed out by its carrier (fires), work the owner recorded and a
    # question (ruled out), and a governing-material proposal (context).
    after = request("Ship the release notes.")
    claim(after, "met", "Notes shipped.")
    extra = request("Also translate the owner's notes \u2014 na\u00efvely.", by=agent, of=helper, caused_by=after)
    started(extra, by=helper)
    mine = request("And add a changelog link.", by=owner, of=agent, caused_by=after)
    started(mine)
    request("Which locale first?", by=agent, of=owner, caused_by=after, kind="decision")
    out.append(after)
    # Discovered work pursued past an "ask" permission, one of them dismissed by the owner.
    found = request("Tidy the build scripts.")
    loose = finding(found, "The CI cache is never pruned.")
    started(loose)
    gone = finding(found, "Old artifacts linger.")
    act(gone, "expectation-assigned", by=owner, about=[agent])
    act(gone, "work-dismissed", by=owner)
    left = finding(found, "Left for later.")
    out.append(found)
    # A hand-started session's request with a Persona: the evaluation inherits both.
    reviewer = cv.define_persona("Reviewer", "Read closely; say what the evidence shows.",
                                 attributed_to=owner)
    manual = request("Review the parser.", by=agent, of=agent,
                     detail={"manual_session": True, "persona": reviewer})
    claim(manual, "not-met", "Parser drops comments.")
    claim(manual, "not-met", "Parser drops trailing comments.")
    out.append(manual)
    # A learning evaluation is never evaluated.
    evaluation = request("an evaluation", by=agent, of=agent, caused_by=plain,
                         detail={"learning_evaluation": True})
    claim(evaluation, "not-met", "a")
    claim(evaluation, "not-met", "b")
    out.append(evaluation)
    # Governance delivered to this work, one item of it challenged twice: `contested-basis` fires
    # on it alone (orientation, reference and other requests' rows are not this work's
    # governance). The challenged item is a lesson, so no request delivered nothing reads it as
    # governance it could be given.
    import time
    from mentis.conversation import ladder_writes
    disputed = cv.corpus.write(kind="lesson", attributed_to=agent,
                               body={"text": "Retry the upload three times."})
    calm = cv.corpus.write(kind="lesson", attributed_to=agent,
                           body={"text": "Uploads are idempotent."})
    ladder_writes.challenge(cv, target=disputed, because="Retries hid a real outage.", by=owner)
    ladder_writes.challenge(cv, target=disputed, because="And a second objection.", by=helper)
    governed = request("Upload the bundle.")
    began = started(governed)
    row = {"for_expectation": governed, "supplied_as": "governance", "source_kind": "lesson",
           "scope": "invocation:named"}
    cv.corpus._store.append_delivery({
        "id": "dlv-learning-oracle", "execution": EXECUTION, "conversation": c,
        "participant": agent, "runtime": None, "mechanism": "native", "at": time.time(),
        "material": [], "operation_ok": True,
        "behavioural_sources": [
            {**row, "source_id": disputed}, {**row, "source_id": calm},
            {**row, "source_id": disputed, "source_kind": "orientation"},
            {**row, "source_id": calm, "supplied_as": "reference"},
            {**row, "source_id": disputed, "for_expectation": "opr-0000000000ff"}]})
    failed(governed, "upload refused", under=began)
    out.append(governed)
    # Adopted material delivered to this work and named by its met claim: `applied`. A second
    # adopted item it names was never delivered here, and a third it names is not adopted.
    pinned = cv.corpus.write(kind="lesson", attributed_to=owner,
                             body={"text": "Pin the toolchain version."})
    cv.corpus.establish(pinned, attributed_to=owner, reason="adopted")
    elsewhere = cv.corpus.write(kind="lesson", attributed_to=owner,
                                body={"text": "Cache the registry index."})
    cv.corpus.establish(elsewhere, attributed_to=owner, reason="adopted")
    loose_note = cv.corpus.write(kind="lesson", attributed_to=owner,
                                 body={"text": "Prefer small commits."})
    applied = request("Build the release toolchain.")
    began = started(applied)
    cv.corpus._store.append_delivery({
        "id": "dlv-learning-applied", "execution": EXECUTION, "conversation": c,
        "participant": agent, "runtime": None, "mechanism": "native", "at": time.time(),
        "material": [], "operation_ok": True,
        "behavioural_sources": [
            {"for_expectation": applied, "supplied_as": "governance", "source_kind": "lesson",
             "scope": "whole-brain", "source_id": pinned}]})
    act(applied, "outcome-claimed", detail={
        "result": "met", "summary": f"Built; followed {pinned} and {loose_note}.",
        "evidence": [elsewhere]})
    out.append(applied)
    # Nothing delivered for this request (a hand-started session's): its brief's governance is
    # read, and the adopted rule named for it stands challenged.
    rule = cv.corpus.write(kind="rule", attributed_to=owner,
                           body={"text": "Never force-push the release branch."})
    cv.corpus.establish(rule, attributed_to=owner, reason="adopted")
    ladder_writes.challenge(cv, target=rule, because="Force-push is needed to fix tags.",
                            by=agent)
    ruled = request("Tag the release.", detail={"governed": [rule]})
    claim(ruled, "met", "Tagged.")
    out.append(ruled)
    # Words adopted material shares (`considered`): `ineffective`, delivered or not, named or not.
    shared = request("Mount the share.")
    claim(shared, "not-met", "The network mounts were flaky again.")
    out.append(shared)
    # Several adopted items speak to one short ending, in `considered`'s order; one was delivered
    # here and is named by the claim, and the words need `repr`'s quoting. One adopted only after
    # the claim is not read against it.
    budget = cv.corpus.write(kind="lesson", attributed_to=owner,
                             body={"text": "A retry budget bounds every flaky mount.",
                                   "limits": "network shares"})
    cv.corpus.establish(budget, attributed_to=owner, reason="adopted")
    late = cv.corpus.write(kind="lesson", attributed_to=owner,
                           body={"text": "Flaky mount retries need a budget on network shares."})
    several = request("Mount the second share.")
    began = started(several)
    cv.corpus._store.append_delivery({
        "id": "dlv-learning-ineffective", "execution": EXECUTION, "conversation": c,
        "participant": agent, "runtime": None, "mechanism": "native", "at": time.time(),
        "material": [], "operation_ok": True,
        "behavioural_sources": [
            {"for_expectation": several, "supplied_as": "governance", "source_kind": "lesson",
             "scope": "whole-brain", "source_id": budget}]})
    claim(several, "partly", f"The mount's \"retry budget\" for flaky network shares ran out "
                             f"\u2014 \u00e9puis\u00e9, despite {budget}; work happened in {c}.")
    cv.corpus.establish(late, attributed_to=owner, reason="adopted after")
    out.append(several)
    # A question that can't be read is `unread`, and the others are still read.
    odd = request("Rebuild the index.")
    claim(odd, "not-met", "Half built.")
    claim(odd, "not-met", "Still half built.")
    act(odd, "delivery-failed", because="odd evidence", detail={"runtime_evidence": "odd"})
    out.append(odd)
    del left
    db = sqlite3.connect(pathlib.Path(root) / "corpus.db")
    seq = {"entry": db.execute("SELECT COALESCE(MAX(seq), 0) FROM entry").fetchone()[0],
           "operational": db.execute("SELECT COALESCE(MAX(seq), 0) FROM operational").fetchone()[0]}
    db.close()
    corpus.close()
    print(json.dumps({"requests": out, "seq": seq, "execution": EXECUTION,
                      "conversation": c}))


def consider(root, requests):
    corpus = open_corpus(root)
    cv = brain(corpus).conversations
    answers = []
    for request in requests:
        got = learning.consider(cv, request, trigger="run-ended", execution=EXECUTION)
        assert "failed" not in got, got
        answers.append({"why": got.get("why"), "fired": got["fired"],
                        "ruled_out": got["ruled_out"],
                        "deduped": [d["signal"] for d in got["deduped"]],
                        "unread": [u["signal"] for u in got["unread"]],
                        "opened": bool(got["opened"]),
                        # The words the evaluation's run is dispatched with.
                        "work": next((k["work"] for k in got["dispatches"]), None)})
    corpus.close()
    print(json.dumps(answers, ensure_ascii=False))


def rows(root, seq):
    """Every record written after the seed, in write order, ids named by order of appearance."""
    db = sqlite3.connect(f"file:{pathlib.Path(root) / 'corpus.db'}?mode=ro", uri=True)
    db.row_factory = sqlite3.Row
    written = []
    for row in db.execute("SELECT family, def_name, def_version, body, attributed_to, written_by, "
                          "origin, link_from, link_to, link_relation, id FROM entry "
                          "WHERE seq > ? ORDER BY seq", (seq["entry"],)):
        written.append({"table": "entry", **dict(row)})
    for row in db.execute("SELECT id, actor, act, conversation, turn, execution, runtime, because, "
                          "caused_by, about, detail FROM operational WHERE seq > ? ORDER BY seq",
                          (seq["operational"],)):
        written.append({"table": "operational", **dict(row)})
    db.close()
    new = {r["id"]: f"<new#{n}>" for n, r in enumerate(written)}

    def named(value):
        if isinstance(value, str):
            for held, name in new.items():
                value = value.replace(held, name)
            return value
        if isinstance(value, list):
            return [named(v) for v in value]
        if isinstance(value, dict):
            return {k: named(v) for k, v in value.items()}
        return value

    for r in written:
        for key in ("body", "about", "detail"):
            if isinstance(r.get(key), str):
                r[key] = json.loads(r[key])
    print(json.dumps([named(r) for r in written], ensure_ascii=False))


{"seed": lambda: seed(sys.argv[2]),
 "consider": lambda: consider(sys.argv[2], sys.argv[3:]),
 "rows": lambda: rows(sys.argv[2], json.loads(sys.argv[3]))}[sys.argv[1]]()
