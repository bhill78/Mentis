"""The other side of R5.1's byte test: what Python answers for each case, on a changed BRAIN-SEED.

    object_reads_side.py change <brain>    what `agent_reads_side.py change` writes, and what these
                                           routes read: attachments, object references, odd letters
    object_reads_side.py wire <brain>      print every case as JSON, each with Python's answer
    object_reads_side.py asks <brain>      requests whose asking Turns reference objects, and what a
                                           run of each is given (`objectref.for_request`)
    object_reads_side.py declare <brain>   declare a source, so a `find` is the source scan's
    object_reads_side.py grow <brain> <n>  a Conversation of n posts, for the search's cost
    object_reads_side.py grow-unrelated <brain> <n>  n unrelated Conversations and Turns
    object_reads_side.py sample <brain>    a sample of what a copy of a real Brain answers, timed
    object_reads_side.py search-cost <brain> <home> <needle>   Python's own time for one search
    object_reads_side.py letters           `re`'s own relation, for every ASCII character

The Rust side answers each case through the route's handler or the door's read, and compares bytes or
shows it forwarded. Python's `handle_get` and `_api` are read here, not imitated: what they do with an
exception is stated once, in `_fluid` and `_references`.
"""

import json
import pathlib
import random
import re
import sqlite3
import sys
import time
import types
import urllib.parse

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[3] / "mentis-ops" / "tests" / "support"))

import agent_reads_side  # noqa: E402
from agent_reads_side import _text  # noqa: E402
from mentis import artifacts, worker  # noqa: E402
from mentis.conversation import ladder_writes, render_check, versions  # noqa: E402
from mentis.fluid import PREFIX, objects as fluid_objects  # noqa: E402
from mentis.fluid import read as fluid_read  # noqa: E402
from mentis.fluid import route as fluid_route  # noqa: E402
from mentis.spine import held  # noqa: E402

import python_side  # noqa: E402

#: The run the door's `with_choices` is told of. It raised no decision.
INSTANCE = "opr-norunbythisname"
#: A run that has asked one.
ASKER = "exe-askedadecision"
#: The most of a document that is drawn.
DOC_MAX = fluid_objects.DOC_MAX

BLOCK = "```chart version=1 form=bar x=item y=value\nitem,value\nA,1\n```"


def _hold(corpus, cv, owner, home, data, name, media="text/plain"):
    return artifacts.hold(corpus, cv, data, act=artifacts.SUBMITTED, actor=owner,
                          source=f"submission:{owner}", door="human-ingress", conversation=home,
                          claimed_name=name, claimed_media_type=media)["admission"]


def change(brain):
    agent_reads_side.change(brain)
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")
    known = python_side._named(corpus, "conversation", "R1 known conversation")
    second = python_side._named(corpus, "conversation", "R1 second conversation")
    owed_home = cv.open_conversation("M5 owed route fixture", about="one bounded obligation")
    cv.join(owner, owed_home)
    owed_turn = cv.say(owed_home, owner, _text("return the exact route fixture"))
    cv.expect(owed_turn, of=owner, kind="result", by=owner,
              because="the owed route must preserve this state", conversation=owed_home)
    cv.instruct_conversation(known, "Keep this fixture's reads bounded.",
                             about="Rust parity", attributed_to=owner)
    guidance = corpus.create_and_establish(
        kind="workflow",
        body={"name": "Quasar guidance", "about": "quasarguidance",
              "text": "Follow the complete workflow when it applies."},
        attributed_to=owner)
    knowledge = corpus.create_and_establish(
        kind="lesson", body={"text": "Quasarknowledge is held plainly."},
        attributed_to=owner)
    knowledge_cluster = [corpus.create_and_establish(
        kind="lesson", body={"text": "Quasarcluster has one equally ranked fact."},
        attributed_to=owner) for _ in range(7)]
    experience_cluster = [corpus.write(
        kind="lesson", body={"text": "Quasarexperience has one equally ranked record."},
        attributed_to=owner) for _ in range(7)]
    recorded_provenance = ladder_writes.record(
        cv, kind="lesson", body={"text": "Quasarprovenance has a recorded origin."}, by=owner,
        basis=[owed_turn],
        context={"conversation": owed_home, "turn": owed_turn,
                 "execution": "opr-recall-provenance", "runtime": "codex"})["entry"]
    provenance_outcomes = [ladder_writes.record(
        cv, kind="outcome",
        body={"text": f"trial {at}", "result": result, "attempted": at != 1}, by=owner,
        outcome_of=recorded_provenance, in_context=owed_home)["entry"]
        for at, result in enumerate(("worked", "failed", "inconclusive", "worked"))]
    open_challenge = ladder_writes.challenge(
        cv, target=recorded_provenance, because="the provenance needs checking",
        evidence=[owed_turn], by=owner)["disputed"]
    withdrawn_challenge = ladder_writes.challenge(
        cv, target=recorded_provenance, because="this concern will be withdrawn",
        evidence=[owed_turn], by=owner)["disputed"]
    ladder_writes.withdraw(
        cv, target=recorded_provenance, dispute=withdrawn_challenge,
        because="the concern was resolved", by=owner)
    neighbourhood_parent = corpus.create_and_establish(
        kind="lesson", body={"text": "Quasarneighbour begins with an adopted fact."},
        attributed_to=owner)
    neighbourhood_child = ladder_writes.record(
        cv, kind="lesson", body={"text": "The investigation reached a useful conclusion."},
        by=owner, basis=[neighbourhood_parent])["entry"]
    neighbourhood_outcome = ladder_writes.record(
        cv, kind="outcome", body={"text": "The conclusion worked in practice.",
                                  "result": "worked", "attempted": True},
        by=owner, outcome_of=neighbourhood_child, in_context=owed_home)["entry"]
    evidenced_governance = cv.instruct_conversation(
        owed_home, "Check the evidence before closing this fixture.",
        about="bounded evidence composition", attributed_to=owner)
    ladder_writes.edge(corpus, evidenced_governance, owed_turn, "extracted-from", by=owner)
    ladder_writes.edge(corpus, recorded_provenance, evidenced_governance, "supports", by=owner,
                       body={"reason": "the provenance supports this instruction"})
    governance_outcome = ladder_writes.record(
        cv, kind="outcome", body={"text": "The evidence check worked.",
                                  "result": "worked", "attempted": True},
        by=owner, outcome_of=evidenced_governance, in_context=owed_home)["entry"]
    governance_challenge = ladder_writes.challenge(
        cv, target=evidenced_governance, because="the instruction may be too broad",
        evidence=[owed_turn], by=owner)["disputed"]
    formed_governance = corpus.create_and_establish(
        kind="discipline", body={
            "name": "Fixture discipline", "about": "nevermatchingformedscope",
            "text": "Apply the fixture discipline carefully.",
            "tools": ["the parity harness"], "verification": "Compare exact bytes.",
            "limits": "Only this bounded fixture."}, attributed_to=owner)
    cv.place(formed_governance, owed_home, by=owner,
             because="exercise formed governance composition")
    adoption_requested = ladder_writes.record(
        cv, kind="lesson", body={"text": "Quasarrequested remains under review."}, by=owner,
        basis=[owed_turn])["entry"]
    ladder_writes.request(cv, by=owner, because="review the requested recall fixture",
                          entry=adoption_requested, context={"conversation": owed_home})
    adoption_declined = ladder_writes.record(
        cv, kind="lesson", body={"text": "Quasardeclined remains useful evidence."}, by=owner,
        basis=[owed_turn])["entry"]
    ladder_writes.request(cv, by=owner, because="review the declined recall fixture",
                          entry=adoption_declined, context={"conversation": owed_home})
    ladder_writes.owner_act(cv, adoption_declined, "decline", {"because": "not the Brain's position"},
                            by=owner)

    # -- what a search and a find read ---------------------------------------------------------------
    for words in ("KELVIN and kelvin in one", "Kelvin with the sign", "ſo long, İstanbul ı",
                  "a b  two  spaces   here and\ttabs\nand lines", "needle " * 80,
                  "words before " * 30 + "needle" + " words after" * 30,
                  "x" * 300 + " needle " + "y" * 300, "café \U0001f600 needle",
                  "Sigma Σ at the end Σ", "aaa " + "longphrase " * 30 + "bbb", "fencedword\n```form version=1 name=q\nx\n```"):
        cv.say(known, owner, _text(words))
    # Fillable blocks `find` offers as `block` hits (forms build, P6): a titled form whose field
    # labels match, a checklist, a pad, an editable table and one nobody edits, a block with no
    # name and two with one name, a block with errors; and a fence word that runs on.
    for words in (
            'budget plan\n\n```form version=1 name=plan title="Budget plan"\n'
            'when: text "Budget deadline" required\nwho: text "Owner name"\n```\n\n'
            '```checklist version=1 name=steps title="Budget steps"\n- [ ] budget review\n- [x] other\n```',
            'budget pad\n\n```pad version=1 name=notes title="Budget notes"\n```\n\n'
            '```table version=1 name=sheet title="Budget sheet" key=item editable=value\n'
            'item,value\nbudget,1\n```\n\n```table version=1 name=view title="Budget view"\nitem,value\nb,2\n```',
            'budget unnamed\n\n```form version=1 title="Budget anon"\nhow: text "Budget how"\n```\n\n'
            '```form version=1 name=dup title="Budget dup"\na: text "Budget a"\n```\n\n'
            '```form version=1 name=dup\nb: text "Budget b"\n```',
            'budget broken\n\n```form version=1 name=bad title="Budget bad"\nkind: choice "Budget?" options=a,b\n```',
            'budget formal\n\n```formal words\n```'):
        cv.say(known, owner, _text(words))
    cv.say(second, owner, _text('budget elsewhere\n\n```form version=1 name=far title="Budget far"\n'
                                'x: text "Budget x"\n```'))
    cv.say(second, owner, [{"type": "text", "text": "a turn "},
                           {"type": "topic", "ref": known, "text": "needle in a reference"},
                           {"type": "media", "ref": known, "text": "needle not in flow"}])
    edited = cv.say(known, owner, _text("needle before its edit"))
    versions.edit(cv, edited, by=owner, text="an edit took it out")
    gone = cv.say(known, owner, _text("needle in a deleted post"))
    versions.delete(cv, gone, by=owner, because="taken back")
    included = cv.say(second, owner, _text("needle included from elsewhere"))
    cv.link_into(included, known, by=owner)

    # -- documents -----------------------------------------------------------------------------------
    plain = _hold(corpus, cv, owner, known, "words é \U0001f600\n".encode(), "plain.md")
    latin = _hold(corpus, cv, owner, known, b"caf\xe9 \xff\xfe \xed\xa0\x80 \xf4\x90\x80\x80 \xc0\xaf end",
                  "latin.txt")
    # Over the limit, with a character the cut splits: each of its bytes, at every distance.
    cuts = [_hold(corpus, cv, owner, known, b"a" * (DOC_MAX - back) + "\U0001f600\U0001f600".encode(),
                  f"cut-{back}.txt") for back in range(0, 5)]
    junk = _hold(corpus, cv, owner, known, b"a" * (DOC_MAX - 2) + b"\xff" * 16, "junk.txt")
    exact = _hold(corpus, cv, owner, known, b"b" * DOC_MAX, "exact.txt")
    missing = _hold(corpus, cv, owner, known, b"bytes that go missing", "missing.txt")
    corrupt = _hold(corpus, cv, owner, known, b"bytes that change", "corrupt.txt")
    purged = _hold(corpus, cv, owner, known, b"bytes that are purged", "purged.txt")
    artifacts.purge(corpus, cv, purged, by=owner, because="R5.1's test")
    for ref, damage in ((missing, None), (corrupt, b"other bytes")):
        digest = held.digest_of(corpus.read([ref])[0]["body"]["locator"])
        path = held.path(corpus.root, digest)
        if damage is None:
            path.unlink()
        else:
            path.write_bytes(damage)

    # -- object references ---------------------------------------------------------------------------
    source = cv.say(known, owner, _text(f"what they point at\n\n{BLOCK}\n"))
    attached = cv.say(known, owner, [artifacts.part(plain, corpus=corpus)])
    got = fluid_objects.post_objects(corpus, source)
    block = next(o for o in got["objects"] if o["kind"] != "post-text")
    media = next(o for o in fluid_objects.post_objects(corpus, attached)["objects"])

    def ref(post, o, **more):
        return {"type": "object", "ref": post, "key": o["key"], "exact": o["address"]["exact"],
                "text": "what the author sees",
                "about": {"kind": o.get("kind"), "title": o.get("title"), "home": known,
                          "home_name": "R1 known conversation", "number": 3, "by": "@r1-owner"},
                **more}

    whole = ref(source, block)
    # Then the object goes in an edit: the exact address still resolves and the live one doesn't.
    later = cv.say(known, owner, _text(f"edited away\n\n{BLOCK}\n"))
    away = fluid_objects.post_objects(corpus, later)
    away = next(o for o in away["objects"] if o["kind"] != "post-text")
    edited_away = ref(later, away)
    versions.edit(cv, later, by=owner, text="no blocks now")
    deleted = cv.say(known, owner, _text(f"deleted away\n\n{BLOCK}\n"))
    of_deleted = next(o for o in fluid_objects.post_objects(corpus, deleted)["objects"]
                      if o["kind"] != "post-text")
    deleted_ref = ref(deleted, of_deleted)
    versions.delete(cv, deleted, by=owner, because="taken back")
    holder = cv.say(known, owner, [
        {"type": "text", "text": "see these "},
        whole,
        ref(attached, media),
        edited_away,
        deleted_ref,
        {**whole, "exact": "not an address"},
        {**whole, "exact": "exact:ent-000000000000:0:nothing"},
        {**whole, "key": "no-such-key"},
        {**whole, "ref": "ent-000000000000"},
        {**whole, "ref": known},
        {**whole, "ref": "", "key": ""},
        {"type": "object", "ref": source, "key": block["key"], "exact": None},
        {"type": "text", "text": " and that"},
    ])
    edited_holder = cv.say(known, owner, [whole])
    versions.edit(cv, edited_holder, by=owner, text="no references now")
    deleted_holder = cv.say(known, owner, [whole])
    versions.delete(cv, deleted_holder, by=owner, because="taken back")
    many = cv.say(known, owner, [whole] * 65)
    plain_post = cv.say(known, owner, _text("no references at all"))
    evidence_turn = cv.say(owed_home, owner, _text("evidence report fixture"))
    evidence_exp = cv.expect(evidence_turn, of=owner, kind="result", by=owner,
                             because="test model evidence report", conversation=owed_home)
    evidence_start = cv.record_act(
        actor=owner, act="execution-started", runtime="codex",
        execution="opr-run-evidence-1", caused_by=evidence_exp,
        detail={"effective_model": "model-alpha",
                "requirements": {"solution": "specified", "reasoning": "light", "relation": "autonomous", "exploratory": False, "requires": []}})
    cv.record_act(actor=owner, act="result-returned", execution="opr-run-evidence-1",
                  caused_by=evidence_start, detail={"terminal": "reported_done"})
    cv.record_act(actor=owner, act="outcome-claimed", execution="opr-run-evidence-1",
                  caused_by=evidence_exp, about=[evidence_exp], detail={"result": "met", "claimed_by": "opr-run-evidence-1"})
    cv.record_act(actor=owner, act="result-verdict", execution="opr-run-evidence-1",
                  caused_by=evidence_exp, about=[evidence_exp], detail={"verdict": "accepted", "why": "looks good"})
    corpus.close()
    (pathlib.Path(brain) / "r5-1-world.json").write_text(json.dumps({
        "plain": plain, "latin": latin, "cuts": cuts, "junk": junk, "exact": exact,
        "missing": missing, "corrupt": corrupt, "purged": purged, "owner": owner,
        "known": known, "second": second,
        "owed_home": owed_home, "guidance": guidance, "knowledge": knowledge,
        "knowledge_cluster": knowledge_cluster,
        "experience_cluster": experience_cluster,
        "recorded_provenance": recorded_provenance,
        "provenance_outcomes": provenance_outcomes,
        "open_challenge": open_challenge, "withdrawn_challenge": withdrawn_challenge,
        "neighbourhood_parent": neighbourhood_parent,
        "neighbourhood_child": neighbourhood_child,
        "neighbourhood_outcome": neighbourhood_outcome,
        "evidenced_governance": evidenced_governance,
        "governance_outcome": governance_outcome,
        "governance_challenge": governance_challenge,
        "formed_governance": formed_governance,
        "adoption_requested": adoption_requested, "adoption_declined": adoption_declined,
        "source": source, "attached": attached, "whole": whole, "holder": holder,
        "edited_holder": edited_holder, "deleted_holder": deleted_holder, "many": many,
        "plain_post": plain_post, "later": later, "deleted": deleted,
        "evidence_exp": evidence_exp}), encoding="utf-8")


def asks(brain):
    """Requests whose asking Turns carry object references, recorded on a changed seed, and what
    a run of each is given: `objectref.for_request`, what `artifacts.available` offers (an object's
    held artifact among it) and `objectref.context_lines` over both, as dispatch tells them."""
    from mentis.conversation import objectref
    world = json.loads((pathlib.Path(brain) / "r5-1-world.json").read_text(encoding="utf-8"))
    corpus, cv = python_side._open(brain)
    owner, known = world["owner"], world["known"]
    parts = corpus.read([world["holder"]])[0]["body"]["parts"]
    media, edited_away = parts[2], parts[3]

    def ask(turn):
        return cv.expect(turn, of=owner, kind="result", by=owner,
                         because="what a run of it is given", conversation=known)

    requests = [
        ask(world["holder"]),
        ask(cv.say(known, owner, [{"type": "text", "text": "read this "}, media])),
        ask(cv.say(known, owner, [world["whole"]])),
        ask(cv.say(known, owner, [edited_away, {"type": "text", "text": " and"}, media])),
        ask(world["plain_post"]),
        ask(world["edited_holder"]),
        ask(world["deleted_holder"]),
    ]
    out = []
    for request in requests:
        refs = objectref.for_request(corpus, cv, request)
        why = artifacts.available(corpus, cv, {"expectation": request, "delivered": []})
        offered = [w["ref"] for w in why]
        out.append({"request": request, "refs": refs, "why": why,
                    "lines": objectref.context_lines(refs, offered)})
    corpus.close()
    print(json.dumps(out))


def declare(brain):
    from mentis.sources import DECLARED
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")
    cv.record_act(actor=owner, act=DECLARED,
                  detail={"collection": "col-1", "connector": "folder", "name": "A declared one"})
    corpus.close()


def declared_references(brain):
    """HTTP and agent `find` on a Brain with a Source declared: Python's bytes."""
    corpus, cv = python_side._open(brain)
    surface = worker.Surface(brain, corpus=corpus)
    out = {}
    for q in ["needle", "1", "ent-000000000000", "r1", "zzz-no-such", "%20", "budget"]:
        agent_q = " " if q == "%20" else q
        out[q] = {
            "http": _references(surface, f"q={q}"),
            "agent": _worker(surface, corpus, "find", {"q": agent_q}),
        }
    print(json.dumps(out))
    corpus.close()


def grow(brain, count):
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")
    home = python_side._named(corpus, "conversation", "R1 second conversation")
    for at in range(int(count)):
        cv.say(home, owner, _text(f"post {at} of a long Conversation, with ordinary words in it"))
    corpus.close()
    print(json.dumps({"home": home}))


def grow_unrelated(brain, count):
    """Add broad-history noise that has no match and no link to the fixture Conversations."""
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")
    count = int(count)
    conversations = max(1, count // 20)
    turns = 0
    for at in range(conversations):
        home = cv.open_conversation(f"Unrelated archive {at}")
        for number in range(20):
            if turns >= count:
                break
            cv.say(home, owner, _text(f"archived background material {at} {number}"))
            turns += 1
    corpus.close()
    print(json.dumps({"conversations": conversations, "turns": turns}))


def brief_work(brain):
    """Bounded ordinary CurrentWork, including a direct delegated owner obligation."""
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")
    agent = cv.create_participant("@Brief-worker")
    home = cv.open_conversation("Brief ordinary work")
    cv.join(owner, home, attributed_to=owner)
    cv.join(agent, home, attributed_to=owner)
    owner_work = cv.expect(
        cv.say(home, owner, _text("Owner decision still pending")),
        of=owner, kind="result", by=owner, conversation=home,
    )
    agent_work = cv.expect(
        cv.say(home, owner, _text("Implement the ordinary projection")),
        of=agent, kind="result", by=owner, conversation=home,
    )
    answer = cv.say(home, agent, _text("The first round is ready"),
                    replies_to=cv._act(agent_work)["turn"])
    cv.record_act(actor=agent, act="turn-said", turn=answer,
                  caused_by=agent_work, conversation=home,
                  detail={"answers_request": agent_work})
    continuation_turn = cv.say(home, owner, _text("Continue with the second round"),
                               replies_to=answer)
    continuation = cv.expect(
        continuation_turn, of=agent, kind="result", by=owner, conversation=home,
    )
    failed = cv.expect(
        cv.say(home, owner, _text("Retry the failed ordinary work")),
        of=agent, kind="result", by=owner, conversation=home,
    )
    cv.record_act(actor=agent, act="delivery-failed", caused_by=failed,
                  conversation=home, because="no runtime",
                  detail={"before_execution_started": True})
    delegated = cv.expect(
        cv.say(home, owner, _text("Coordinate the delegated ordinary work")),
        of=agent, kind="result", by=owner, conversation=home,
    )
    delegated_turn = cv.say(home, agent, _text("Do the direct delegated child"))
    delegated_child = cv.expect(
        delegated_turn, of=owner, kind="result", by=agent,
        caused_by=delegated, conversation=home,
    )
    cv.record_act(actor=agent, act="work-delegated", caused_by=delegated,
                  about=[delegated_child], turn=delegated_turn,
                  conversation=home, detail={"participant": owner})
    completed = cv.expect(
        cv.say(home, owner, _text("Already completed work")),
        of=agent, kind="result", by=owner, conversation=home,
    )
    cv.record_act(actor=agent, act="expectation-met", caused_by=completed,
                  conversation=home, detail={})
    corpus.close()
    print(json.dumps({"conversation": home, "owner": owner, "agent": agent,
                      "owner_work": owner_work, "agent_work": agent_work,
                      "continuation": continuation, "failed": failed,
                      "delegated": delegated, "delegated_child": delegated_child,
                      "completed": completed}))


def brief_open_run(brain):
    """A compact brief whose ordering depends on this server's live-run observation."""
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")
    agent = cv.create_participant("@Brief-live-worker")
    home = cv.open_conversation("Brief live run")
    cv.join(owner, home, attributed_to=owner)
    cv.join(agent, home, attributed_to=owner)
    request = cv.expect(
        cv.say(home, owner, _text("Run the live-dependent work")),
        of=agent, kind="result", by=owner, conversation=home,
    )
    cv.record_act(actor=agent, act="execution-started", caused_by=request,
                  conversation=home, execution="exe-brief-live")
    corpus.close()
    print(json.dumps({"conversation": home, "owner": owner, "request": request}))


def brief_titles(brain):
    """Open work whose posts head it in every way `_title` reads them."""
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")
    agent = cv.create_participant("@Title-worker")
    home = cv.open_conversation("Brief titles")
    cv.join(owner, home, attributed_to=owner)
    cv.join(agent, home, attributed_to=owner)

    def ask(parts, **more):
        post = cv.say(home, owner, parts)
        cv.expect(post, of=agent, kind="result", by=owner, conversation=home, **more)
        return post

    ask(_text("# Heading **bold** [link](http://x) `code`\nsecond line"))
    ask(_text("@Title-worker please look at *this* and ~~not that~~"))
    ask(_text("@Title-worker\n- [ ] the thing to do, which is described at a length that "
              "certainly runs past the ninety characters a title keeps"))
    ask(_text("@Title-worker"), because="only a mention, so why it was asked stands")
    ask(_text("---"), because="a rule, so the reason heads it")
    ask(_text("***"))
    edited = ask(_text("what was first asked"))
    versions.edit(cv, edited, by=owner, text="what it was changed to")
    deleted = ask(_text("asked and then deleted"))
    versions.delete(cv, deleted, by=owner, because="taken back")
    ask([{"type": "text", "text": "read "},
         {"type": "conversation", "ref": home, "text": "this place"},
         {"type": "text", "text": " again"}])
    corpus.close()
    print(json.dumps({"conversation": home, "owner": owner}))


def brief_recent(brain):
    """A Conversation whose recent Turns were edited and deleted."""
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")
    home = cv.open_conversation("Brief recent changes", about="how a recent Turn now reads")
    cv.join(owner, home, attributed_to=owner)
    cv.say(home, owner, _text("an untouched post"))
    edited = cv.say(home, owner, _text("first wording of the edited post"))
    versions.edit(cv, edited, by=owner, text="first wording, revised")
    versions.edit(cv, edited, by=owner,
                  text="the second wording of the edited post\nand a second line")
    deleted = cv.say(home, owner, _text("words that were deleted"))
    versions.delete(cv, deleted, by=owner, because="no longer wanted")
    corpus.close()
    print(json.dumps({"conversation": home, "edited": edited, "deleted": deleted}))


def foundation(brain, conversation):
    """The durable part of a brief, before CurrentWork is attached."""
    from mentis.core.orientation import foundation as compose
    corpus, _ = python_side._open(brain)
    surface = worker.Surface(brain, corpus=corpus)
    print(json.dumps(compose(surface.brain, conversation, scope="brain"), default=str))
    corpus.close()


def prepared(brain, conversation, participant):
    """Durable foundation and caller composition rendered as prepared blocks."""
    from mentis.core.orientation import blocks, for_agent, foundation as compose, identifiers
    corpus, _ = python_side._open(brain)
    surface = worker.Surface(brain, corpus=corpus)
    shared = compose(surface.brain, conversation, scope="brain")
    mine = for_agent(surface.brain, shared, participant=participant)
    print(json.dumps({"shared": shared, "mine": mine, "blocks": blocks(shared, mine),
                      "ids": identifiers(shared, mine)},
                     default=str))
    corpus.close()


def orient(brain, conversation, grant_conversation):
    """`/api/worker`'s `orient` for a grant naming `grant_conversation`, from a fresh cache."""
    corpus, _ = python_side._open(brain)
    surface = worker.Surface(brain, corpus=corpus)
    grant = {"conversation": grant_conversation} if grant_conversation else {}
    got = worker._result(surface, "orient", {"conversation": conversation}, participant=None,
                         grant=grant, scope=None)
    print(json.dumps(got, default=str))
    corpus.close()


def compact_brief(brain, conversation, participant):
    """The ordinary public compact brief, from a fresh cache."""
    corpus, _ = python_side._open(brain)
    surface = worker.Surface(brain, corpus=corpus)
    print(json.dumps(surface.brief(conversation, participant), default=str))
    corpus.close()


def search_cost(brain, home, needle):
    """How long Python's own search takes, its best of three."""
    corpus, cv = python_side._open(brain)
    st = types.SimpleNamespace(corpus=corpus, cv=cv, agents=None)
    best = None
    for _ in range(3):
        started = time.perf_counter()
        got = _fluid(st, "search", f"conversation={home}&q={needle}")
        took = (time.perf_counter() - started) * 1e3
        best = took if best is None else min(best, took)
    assert got["status"] == 200, got
    corpus.close()
    print(json.dumps({"ms": best}))


def _fluid(st, rest, query):
    """`handle_get`'s answers, as far as its routes raise them."""
    try:
        value = fluid_route(st, PREFIX + rest, urllib.parse.parse_qs(query))
    except fluid_read.BadRequest as exc:
        return {"status": 400, "body": json.dumps({"error": str(exc), "kind": "BadRequest"})}
    except fluid_objects.Unresolved as exc:
        return {"status": 404, "body": json.dumps(exc.payload)}
    except Exception as exc:                              # noqa: BLE001
        return {"raises": f"{type(exc).__name__}: {exc}"}
    return {"status": 200, "body": json.dumps(value, default=str)}


def _references(surface, query):
    """`_routes`' `/api/references`."""
    parsed = urllib.parse.parse_qs(query)

    def one(name, default=None):
        got = parsed.get(name)
        return got[0] if got else default

    try:
        ref = one("ref")
        value = (surface.resolve(ref) if ref else
                 surface.find(one("q", "") or "", int(one("limit", 12)), here=one("conversation")))
    except Exception as exc:                              # noqa: BLE001
        return {"raises": f"{type(exc).__name__}: {exc}"}
    return {"status": 200, "body": json.dumps(value, default=str)}


def _evidence(cv, query):
    """`GET /api/evidence/models`."""
    from mentis import evidence as _evidence
    parsed = urllib.parse.parse_qs(query)

    def one(name):
        got = parsed.get(name)
        return got[0] if got else None

    try:
        try:
            paging = _evidence.asked(limit=one("limit"), cursor=one("cursor"),
                                     since=one("since"), until=one("until"),
                                     requires=one("requires"))
        except _evidence.EvidenceAsk as exc:
            return {"status": 400, "body": json.dumps({"error": str(exc), "kind": "_BadRequest"})}
        value = _evidence.report(cv, runtime=one("runtime"), model=one("model"),
                                expectation=one("expectation"), persona=one("persona"),
                                workflow=one("workflow"), discipline=one("discipline"),
                                **paging)
    except Exception as exc:                              # noqa: BLE001
        return {"raises": f"{type(exc).__name__}: {exc}"}
    return {"status": 200, "body": json.dumps(value, default=str)}


def _worker(surface, corpus, op, args, execution=INSTANCE):
    """`_routes`' `/api/worker`, for a grant of the run `execution`."""
    try:
        value = worker._result(surface, op, dict(args), participant=None, grant={}, scope="brain")
        if op == "check_rendering" and isinstance(value, dict):
            text = args.get("text")
            value = render_check.with_choices(value, [(None, text if isinstance(text, str) else "")],
                                              corpus, execution, posted=False)
    except Exception as exc:                              # noqa: BLE001
        return {"raises": f"{type(exc).__name__}: {exc}"}
    return {"status": 200, "body": json.dumps(value, default=str)}


def _quote(text):
    return urllib.parse.quote(text, safe="")


def wire(brain):
    corpus, cv = python_side._open(brain)
    # Written before any case is answered, so every answer is of the record the other side reads.
    cv.record_act(actor=cv.resolve_participant("@r1-owner"), act="decision-requested",
                  execution=ASKER)
    surface = worker.Surface(brain, corpus=corpus)
    st = types.SimpleNamespace(corpus=corpus, cv=cv, brain=surface.brain, agents=None)
    w = json.loads((pathlib.Path(brain) / "r5-1-world.json").read_text(encoding="utf-8"))
    db = sqlite3.connect(f"file:{brain}/corpus.db?mode=ro", uri=True)
    posts = [r[0] for r in db.execute(
        "SELECT DISTINCT e.id FROM entry e JOIN entry l ON l.link_from = e.id "
        "AND l.link_relation = 'in-conversation' WHERE e.family = 'entry' "
        "AND e.def_name = 'contribution' AND e.link_relation IS NULL ORDER BY e.seq")]
    versions_of = [r[0] for r in db.execute(
        "SELECT e.id FROM entry e WHERE e.family = 'entry' AND e.def_name = 'contribution' AND "
        "e.id NOT IN (SELECT l.link_from FROM entry l WHERE l.link_relation = 'in-conversation') LIMIT 6")]
    conversations = [r[0] for r in db.execute(
        "SELECT id FROM entry WHERE def_name = 'conversation' AND family = 'entry' "
        "AND link_relation IS NULL ORDER BY seq")]
    topics = [r[0] for r in db.execute("SELECT id FROM entry WHERE def_name = 'topic' LIMIT 4")]
    others = [r[0] for r in db.execute(
        "SELECT id FROM entry WHERE family != 'entry' OR def_name NOT IN ('contribution') "
        "ORDER BY seq DESC LIMIT 40")]
    relations = [r[0] for r in db.execute(
        "SELECT DISTINCT link_relation FROM entry WHERE link_relation IS NOT NULL")]
    db.close()
    known, second, whole = w["known"], w["second"], w["whole"]
    cases = []

    def route(name, rest, sort, *queries):
        for query in queries:
            answer = (_references(surface, query) if name == "references"
                      else _fluid(st, rest, query))
            cases.append({"route": name, "path": PREFIX + rest if rest else "/api/references",
                          "query": query, "sort": sort, **answer})

    def turns_route(sort, *queries):
        from mentis.web import _BadRequest, _routes
        for query in queries:
            try:
                value = _routes(st, "/api/turns", urllib.parse.parse_qs(query,
                                keep_blank_values=True), {}, "GET")
                answer = {"status": 200, "body": json.dumps(value, default=str)}
            except _BadRequest as exc:
                answer = {"status": 400, "body": json.dumps(
                    {"error": str(exc), "kind": "_BadRequest"})}
            cases.append({"route": "turns", "path": "/api/turns", "query": query,
                          "sort": sort, **answer})

    # -- /fluid/api/document -------------------------------------------------------------------------
    route("document", "document", "held", f"ref={w['plain']}", f"ref={w['latin']}",
          f"ref={w['exact']}", f"ref={w['junk']}", *[f"ref={r}" for r in w["cuts"]])
    route("document", "document", "no bytes", f"ref={w['missing']}", f"ref={w['corrupt']}",
          f"ref={w['purged']}", "ref=adm-000000000000", f"ref={known}", f"ref={posts[0]}",
          "ref=it%27s", "ref=caf%C3%A9")
    route("document", "document", "refused", "", "ref=", "other=1")

    # -- /fluid/api/object-refs ----------------------------------------------------------------------
    route("object-refs", "object-refs", "post", *[f"post={p}" for p in posts])
    route("object-refs", "object-refs", "post", *[f"post={p}" for p in versions_of])
    route("object-refs", "object-refs", "not a post", f"post={known}", "post=ent-000000000000",
          "post=it%27s", "post=caf%C3%A9", *[f"post={o}" for o in others[:8]])
    key = _quote(whole["key"])
    exact = _quote(whole["exact"])
    route("object-refs", "object-refs", "one part",
          f"ref={whole['ref']}&key={key}", f"ref={whole['ref']}&key={key}&exact={exact}",
          f"ref={whole['ref']}&key=nothing", f"ref={whole['ref']}&key={key}&exact=nonsense",
          f"ref={w['later']}&key={key}", f"ref={w['deleted']}&key={key}",
          f"ref=ent-000000000000&key={key}", f"ref={known}&key={key}",
          f"ref=a:b&key=c:d", "ref=caf%C3%A9&key=x", "ref=x&key=caf%C3%A9",
          f"post={w['plain_post']}&ref={whole['ref']}&key={key}")
    route("object-refs", "object-refs", "refused", "", "post=", "ref=x", "key=x", "ref=&key=x")

    # -- /api/turns?ids=&fields= ---------------------------------------------------------------
    turn = w["plain_post"]
    turns_route("fields", f"ids={turn}&fields=addressees",
                f"ids={turn}&fields=returned_with,addressees",
                f"ids={turn},{turn}&fields=expectations,expectations")
    turns_route("fields refused", f"ids={turn}&fields=", f"ids={turn}&fields=unknown")

    # -- /api/evidence/models ------------------------------------------------------------------
    evidence_exp = w.get("evidence_exp", "")

    def evidence_route(sort, *queries):
        for query in queries:
            answer = _evidence(st.cv, query)
            cases.append({"route": "model-evidence", "path": "/api/evidence/models",
                          "query": query, "sort": sort, **answer})

    evidence_route("models", "", "runtime=codex", "runtime=no-such", "model=model-alpha", "model=no-such",
                   f"expectation={evidence_exp}", "expectation=opr-000000000000",
                   f"expectation={evidence_exp}&runtime=codex",
                   f"expectation={evidence_exp}&model=model-alpha",
                   f"expectation={evidence_exp}&runtime=no-such",
                   f"expectation={evidence_exp}&model=no-such",
                   # BOUNDED PAGES AND SCOPES (evidsel): the unscoped read is a page
                   "limit=1", "limit=2", "limit=1&cursor=999999", "cursor=0",
                   "since=0", "since=99999999999", "until=0", "until=99999999999.5",
                   "requires=build_ui", "requires=build_ui,,no-such",
                   "persona=ent-000000000000", "workflow=ent-000000000000",
                   "discipline=ent-000000000000",
                   f"expectation={evidence_exp}&persona=ent-000000000000",
                   "limit=0", "limit=101", "limit=x", "cursor=-1", "since=1e9", "until=1.")

    # -- /api/conversations/<id>/instructions ------------------------------------------------------
    # The dedicated M5 route is new; its value is Python's exact full-form piece.
    from mentis.web import _routes
    full = _routes(st, f"/api/conversations/{known}", {"batch": ["1"]}, {}, "GET")
    cases.append({
        "route": "conversation-fields",
        "path": f"/api/conversations/{known}/instructions",
        "query": "",
        "sort": "instructions",
        "status": 200,
        "body": json.dumps({"conversation": known, "instructions": full["instructions"]}),
    })
    cases.append({
        "route": "conversation-fields",
        "path": f"/api/conversations/{known}/linked",
        "query": "",
        "sort": "linked",
        "status": 200,
        "body": json.dumps({"conversation": known, "linked": full["linked"],
                            "linked_total": full["linked_total"]}),
    })
    for field in ("awaiting", "failures"):
        cases.append({
            "route": "conversation-fields",
            "path": f"/api/conversations/{known}/{field}",
            "query": "",
            "sort": field,
            "status": 200,
            "body": json.dumps({"conversation": known, field: full[field]}),
        })
    owed_home = w["owed_home"]
    owed_full = _routes(st, f"/api/conversations/{owed_home}", {"batch": ["1"]}, {}, "GET")
    cases.append({
        "route": "conversation-fields",
        "path": f"/api/conversations/{owed_home}/owed",
        "query": "",
        "sort": "owed",
        "status": 200,
        "body": json.dumps({"conversation": owed_home, "owed": owed_full["owed"]}),
    })

    # -- /fluid/api/search ---------------------------------------------------------------------------
    needles = ["longphrase " * 25 + "longphrase", "longphrase " * 22 + "long", "needle", "NEEDLE", "kelvin", "KELVIN", "so", "SO", "i", "istanbul", "caf", "two  spaces",
               "a b", "spaces here", "tabs\nand", "words", "x", "turn", "reference", "needle in a",
               "not in flow", "deleted", "an edit", "before its edit", "zzz-no-such", "a", " e ", "  ",
               "%", "_", ".", "(", "[a-z]", "\\", "*"]
    for conversation in (known, second):
        for needle in needles:
            route("post-search", "search", "needle",
                  f"conversation={conversation}&q={_quote(needle)}",
                  f"conversation={conversation}&q={_quote(needle)}&limit=2")
    route("post-search", "search", "paged",
          f"conversation={known}&q=needle&limit=1", f"conversation={known}&q=needle&limit=500",
          f"conversation={known}&q=needle&limit=9999", f"conversation={known}&q=needle&before={posts[-1]}",
          f"conversation={known}&q=needle&before={posts[3]}&limit=1",
          f"conversation={known}&q=needle&before=1_1", f"conversation={known}&q=needle&before=99999999999_0")
    route("post-search", "search", "refused", "", "q=x", "conversation=", f"conversation={known}",
          f"conversation={known}&q=", f"conversation={known}&q=%20", "conversation=ent-000000000000&q=x",
          f"conversation={posts[0]}&q=x", "conversation=it%27s&q=x", "conversation=caf%C3%A9&q=x",
          f"conversation={known}&q=x&limit=0", f"conversation={known}&q=x&limit=x",
          f"conversation={known}&q=x&before=abc_1", f"conversation={known}&q=x&before=x",
          f"conversation={known}&q=x&before=ent-000000000000",
          f"conversation={known}&q={'y' * 501}", f"conversation={known}&q={'y' * 500}")
    route("post-search", "search", "other letters",
          f"conversation={known}&q={_quote('caf' + chr(0xe9))}",
          f"conversation={known}&q={_quote(chr(0x212a))}elvin",
          f"conversation={known}&q={_quote(chr(0x3a3))}")
    route("post-search", "search", "garbled", f"conversation={known}&q=%ff", f"conversation={known}&q=a#b")

    # -- /api/references: resolve --------------------------------------------------------------------
    route("references", "", "resolve", *[f"ref={p}" for p in posts[:12]], *[f"ref={c}" for c in conversations],
          *[f"ref={t}" for t in topics], "ref=ent-000000000000", "ref=it%27s",
          *[f"ref={w[name]}" for name in ("plain", "latin", "missing", "corrupt", "purged")])

    # -- find, at both doors -------------------------------------------------------------------------
    questions = ["", " ", "#", "@", "##@", "needle", "NEEDLE", "#needle", "@r1", "@r1-owner", "r1", "known",
                 "second", "R1 KNOWN", "topic", "needle topic", "plain", "café", "café", "σ",
                 "Σ", "a b", "two  spaces", "kelvin", "KK", "İ", "stanbul", "1", "2", "3", "#2",
                 "9", "0", "007", "99999", "٣", "²", "fencedword", "budget", "BUDGET DEADLINE",
                 "owner name", "budget plan", "notes", "budget sheet", "budget view", "anon", "budget b",
                 "budget bad", "formal", "budget x", "no-such-relation",
                 # a post whose edit was withdrawn reads as text no index row holds
                 "kept after all", "KEPT", "after all", "never current",
                 "zzz-no-such", "said", "words", " words ", "turn", "x" * 501, "x" * 500, "#" + "x" * 500,
                 *relations[:8], *[p for p in posts[:6]], *conversations[:3], *topics[:2], *others[:10],
                 "ent-000000000000", "opr-000000000000", "adm-000000000000", posts[0].upper(),
                 "ent-", "ent-zz",
                 # one and two characters: the gram index (migration 0008), cases and letters
                 "e", "E", "wo", "WO", "n ", " w", "ca", "é", "É", "fé", "ς", "σα", "ß", "ſ", "ı", "i", "I", "-", "_", "ab", "zz", "q", "x"]
    for question in questions:
        quoted = _quote(question)
        route("references", "", "find", f"q={quoted}", f"q={quoted}&limit=2", f"q={quoted}&limit=1",
              f"q={quoted}&conversation={known}", f"q={quoted}&conversation={second}&limit=3",
              f"q={quoted}&conversation=ent-000000000000")
    route("references", "", "find", "", "limit=3", "conversation=" + known, "q=word&limit=500",
          "q=word&limit=%207", "q=2&limit=100000")
    route("references", "", "odd limit", "q=word&limit=0", "q=word&limit=-1", "q=word&limit=x",
          "q=word&limit=1.5", "q=word&limit=%D9%A3")

    def asked(op, sort, *many, execution=INSTANCE):
        for args in many:
            cases.append({"op": op, "args": args, "sort": sort, "execution": execution,
                          **_worker(surface, corpus, op, args, execution)})

    asked("find", "find", *[{"q": q} for q in questions], *[{"q": q, "limit": n} for q in questions
                                                            for n in (1, 2, 3)],
          {}, {"q": None}, {"limit": 0}, {"q": "word", "limit": None}, {"q": "word", "limit": 0},
          {"q": "word", "limit": 1000})
    asked("find", "odd arguments", {"q": 5}, {"q": ["x"]}, {"q": True}, {"q": "w", "limit": "3"},
          {"q": "w", "limit": 1.5}, {"q": "w", "limit": -1}, {"q": "w", "limit": True},
          {"q": "w", "limit": 2.0})

    # -- recall: argument-only refusals move before the composition itself -------------------------
    asked("recall", "refused before composition", {}, {"work": None}, {"work": "  "},
          {"work": "a durable record", "limit": 0},
          {"work": "a durable record", "limit": -1})
    asked("recall", "empty composition",
          {"work": "quasarnomatchtoken", "conversation": w["owed_home"]},
          {"work": "quasarnomatchtoken", "conversation": w["owed_home"], "limit": 2},
          {"work": "quasarnomatchtoken", "conversation": w["owed_home"], "full": True},
          {"work": "quasarnomatchtoken", "conversation": w["known"]},
          {"work": "quasarguidance", "conversation": w["owed_home"]},
          {"work": "quasarknowledge", "conversation": w["owed_home"]},
          {"work": "quasarknowledge", "conversation": w["owed_home"], "full": True},
          {"work": "quasarcluster", "conversation": w["owed_home"]},
          {"work": "quasarcluster and one", "conversation": w["owed_home"]},
          {"work": "quasarcluster", "conversation": w["owed_home"], "limit": 2},
          {"work": "quasarcluster", "conversation": w["owed_home"], "full": True},
          {"work": "quasarexperience", "conversation": w["owed_home"]},
          {"work": "quasarexperience and one", "conversation": w["owed_home"]},
          {"work": "quasarexperience", "conversation": w["owed_home"], "limit": 2},
          {"work": "quasarexperience", "conversation": w["owed_home"], "full": True},
          {"work": "quasarprovenance", "conversation": w["owed_home"]},
          {"work": "quasarneighbour", "conversation": w["owed_home"]},
          {"work": "quasarrequested", "conversation": w["owed_home"]},
          {"work": "quasardeclined", "conversation": w["owed_home"]})
    asked("recall", "whole brain", {"work": "a durable record"},
          {"work": "a durable record", "limit": 2}, {"work": "a durable record", "limit": "4"},
          {"work": "quasarcluster quasarexperience", "limit": "3"})
    asked("recall", "composition forwarded", {"work": 3})

    # -- brief: who is asking comes from the grant, never from the arguments -----------------------
    asked("brief", "refused before composition", {}, {"conversation": None},
          {"conversation": "  "}, {"conversation": w["plain_post"]},
          {"conversation": "ent-000000000000"}, {"conversation": w["owed_home"]},
          {"conversation": w["owed_home"], "participant": w["owner"]})

    # -- check_rendering -----------------------------------------------------------------------------
    good = BLOCK
    bad = "```chart version=1 form=nothing\nnot,a\nchart\n```"
    two_problems = bad + "\n\nwords\n\n```table version=1 key=missing\na,b\n1,2\n```"
    bare = "```\nno info string\n```"
    timer = (f'```timer version=1 name=t title="x" about={known},ent-000000000000,{posts[0]},{others[0]}\n'
             "```")
    malformed_timer = '```timer version=1 name=t about=not-an-id\n```'
    asked("check_rendering", "checked",
          *[{"text": t} for t in ("plain words", "café \U0001f600", good, bad, two_problems, bare, timer,
                                  malformed_timer, "- one item only", "words\n\n1. one item",
                                  good + "\n\n" + bad, 'quote " and \\ in text', "\ttab\r\nline")],
          {"text": bad, "syntax": "chart"}, {"text": "plain", "syntax": None})
    asked("check_rendering", "too long", {"text": "x" * 400_001}, {"text": "\U0001f600" * 400_001},
          {"text": "x" * 400_000})
    asked("check_rendering", "forward: a NUL", {"text": "a\0b"})
    asked("check_rendering", "nothing given", {}, {"text": ""}, {"text": None}, {"syntax": ""},
          {"text": "", "syntax": ""}, {"text": None, "syntax": None})
    # A written choice the run has not asked is warned of (`choices.find`): one its lead-in asks
    # for, one followed by the question, one whose items are lettered, a checklist block, and one
    # in a draft too long to be checked.
    asked("check_rendering", "a list that asks", {"text": "pick one:\n1. a\n2. b"},
          {"text": BLOCK.replace("y=value", "y=nothing") + "\n\nPick one:\n- a\n- b"},
          {"text": "Which should I do?\n- this\n- that"},
          {"text": "- this\n- that\n\nWhich should I do?"},
          {"text": "Here they are.\n- A) this\n- B) that"},
          {"text": "```checklist version=1 name=c title=\"Choose one\"\n- [ ] a\n- [ ] b\n```"},
          {"text": "x" * 400_001 + "\nChoose:\n- a\n- b"})
    # A list nothing asks about holds no choice, and is checked here: these were forwarded while
    # any two list items were (`forward: a list`), and are compared with Python's answer now.
    asked("check_rendering", "a list that asks nothing", {"text": "- a\n- b"},
          {"text": "- a\n- b\n\nx" * 3}, {"text": "x" * 400_001 + "\n- a\n- b"},
          {"text": "Done:\n\n1. built it\n2. tested it\n\nI picked the fast path and decided to keep it."},
          {"text": "Which one?\nIt was this:\n* a\n* b"})
    # A run that has asked a decision is not warned.
    asked("check_rendering", "a run that asked", {"text": "pick one:\n1. a\n2. b"},
          execution=ASKER)
    asked("check_rendering", "a list that asks", {"text": "pick one:\n1. a\n2. b"}, execution="")
    asked("check_rendering", "syntax",
          *[{"syntax": b} for b in ("checklist", "chart", "table", "timeline", "diagram", "pad", "ref",
                                    "panel", "timer", "all", " ALL ", "Chart ", "   ", "nothing",
                                    "caf\u00e9", "check list")],
          {"syntax": "chart", "text": ""}, {"syntax": "all", "text": None})
    asked("check_rendering", "forward: odd", {"text": 5}, {"text": 0}, {"text": ["x"]}, {"text": True},
          {"syntax": 5}, {"syntax": 0}, {"text": "", "syntax": 1})

    corpus.close()
    print(json.dumps({"cases": cases, "world": w}))


def sample(brain, seed="5"):
    """What a copy of a real Brain answers, with how long Python took: a sample of what each route
    reads there, for the same comparison, a forward rate and a cost. `find` is asked with its acquired
    hits taken off, as the record half it is here: on such a Brain the route itself forwards."""
    corpus, cv = python_side._open(brain)
    surface = worker.Surface(brain, corpus=corpus)
    st = types.SimpleNamespace(corpus=corpus, cv=cv, agents=None)
    pick = random.Random(int(seed))
    db = sqlite3.connect(f"file:{brain}/corpus.db?mode=ro", uri=True)

    def column(sql):
        return [r[0] for r in db.execute(sql)]

    posts = column("SELECT DISTINCT e.id FROM entry e JOIN entry l ON l.link_from = e.id "
                   "AND l.link_relation = 'in-conversation' WHERE e.family = 'entry' "
                   "AND e.def_name = 'contribution' AND e.link_relation IS NULL")
    holding = column("SELECT e.id FROM entry e WHERE e.def_name = 'contribution' AND e.family = 'entry' "
                     "AND e.link_relation IS NULL AND e.body LIKE '%\"object\"%'")
    held_refs = column(
        "SELECT id FROM entry WHERE family = 'admission' AND json_extract(body, '$.content') = 'held' "
        "AND json_extract(body, '$.envelope.bulk_source') IS NULL")
    by_size = [(r[0], r[1]) for r in db.execute(
        "SELECT l.link_to, COUNT(*) FROM entry l WHERE l.link_relation = 'in-conversation' "
        "GROUP BY l.link_to ORDER BY COUNT(*) DESC")]
    aliases = [r[0] for r in db.execute(
        "SELECT json_extract(body, '$.alias') FROM entry WHERE def_name = 'participant' "
        "AND json_extract(body, '$.alias') IS NOT NULL LIMIT 5")]
    declared = column("SELECT COUNT(*) FROM operational WHERE act = 'source-collection-declared'")[0]
    db.close()

    def sampled(rows, count):
        return pick.sample(rows, min(count, len(rows)))

    cases = []

    def timed(call):
        started = time.perf_counter()
        answer = call()
        return {**answer, "py_ms": (time.perf_counter() - started) * 1e3}

    for post in sampled(holding, 80) + sampled(posts, 80):
        cases.append({"route": "object-refs", "path": PREFIX + "object-refs", "query": f"post={post}",
                      "sort": "post", **timed(lambda: _fluid(st, "object-refs", f"post={post}"))})
    for ref in sampled(held_refs, 120):
        cases.append({"route": "document", "path": PREFIX + "document", "query": f"ref={ref}",
                      "sort": "document", **timed(lambda: _fluid(st, "document", f"ref={ref}"))})
    conversations = by_size[:3] + sampled(by_size[3:], 6)
    for home, count in conversations:
        for needle in ("the", "mentis", "rust", "zzz-no-such-words", "Which"):
            query = f"conversation={home}&q={needle}"
            cases.append({"route": "post-search", "path": PREFIX + "search", "query": query,
                          "sort": f"{count} posts",
                          **timed(lambda: _fluid(st, "search", query))})
    for post in sampled(posts, 120):
        said = worker.Surface._turn_line(surface, surface._entry(post))
        args = {"text": said}
        cases.append({"op": "check_rendering", "args": args, "sort": "a post's words",
                      "execution": INSTANCE,
                      **timed(lambda: _worker(surface, corpus, "check_rendering", args))})

    # The record half of `find`: the same `Surface.find`, with what R5.2 answers taken off.
    surface._acquired_hits = lambda needle: []
    surface._content_hits = lambda q: ([], {
        "non_text": 0, "by_type": {}, "extraction": {}, "extraction_files": [], "unreadable": 0,
        "unreadable_files": [], "over_budget": 0})
    questions = ["mentis", "rust", "zzz-no-such-words", "120", "1", "in-conversation", "carries-intake",
                 *aliases, *sampled(posts, 6), *(c for c, _ in by_size[:2])]
    for question in questions:
        args = {"q": question}
        cases.append({"record_hits": question, "args": args, "sort": "record hits",
                      **timed(lambda: _worker(surface, corpus, "find", args))})
    corpus.close()
    print(json.dumps({"cases": cases, "declared": declared, "posts": len(posts), "holding": len(holding),
                      "held": len(held_refs), "sizes": [c for _, c in by_size[:5]]}))


def letters():
    """`re.IGNORECASE`'s relation for every printable ASCII needle: which code points it matches, past
    itself and its case pair."""
    out = {}
    for code in range(0x20, 0x7f):
        pattern = re.compile(re.escape(chr(code)), re.IGNORECASE)
        out[chr(code)] = [c for c in range(0x110000)
                          if not 0xd800 <= c < 0xe000 and pattern.fullmatch(chr(c))]
    print(json.dumps(out))


if __name__ == "__main__":
    what, *rest = sys.argv[1:]
    if what == "letters":
        letters()
    else:
        {"change": change, "wire": wire, "declare": declare, "declared-references": declared_references, "grow": grow, "asks": asks,
         "grow-unrelated": grow_unrelated,
         "foundation": foundation,
         "prepared": prepared,
         "compact-brief": compact_brief,
         "orient": orient,
         "brief-work": brief_work,
         "brief-open-run": brief_open_run,
         "brief-recent": brief_recent,
         "brief-titles": brief_titles,
         "sample": sample, "search-cost": search_cost}[what](*rest)
