"""Python's side of `tests/compose.rs`: what `Conversations.compose`, `condense` and `render` say.

    python compose_side.py <brain dir>

seeds one Brain holding every shape of governing material the composer reads (the installed
baseline's Workflows, Disciplines and Personas; placed, named, carried, superseded and candidate
material; what material draws on; evidence and challenges) and several Conversations, then prints
one JSON object: for each case the arguments and everything Python composed from them. Nothing is
written after the cases are read, so the Brain the Rust side opens is the one Python answered from.
"""

from __future__ import annotations

import dataclasses
import json
import sys

from mentis.api import brain, create_corpus
from mentis.bootstrap import baseline
from mentis.conversation import text
from mentis.conversation.condense import UNSTATED, condense, recorded, render
from mentis.conversation import ladder_writes, versions


def seed(root):
    corpus = create_corpus(root)
    cv = brain(corpus).conversations
    owner = cv.create_participant("@brian", about="the owner")
    out = baseline.install(corpus, "@brian")
    items = {k: r["entry"] for k, r in out["items"].items()}
    owner = next(p["id"] for p in cv.all_participants()
                 if cv.alias(p["id"]).lstrip("@") == "brian")
    agent = cv.create_participant("@Ada")
    helper = cv.create_participant("@Zoe")
    sup = corpus.superseding_relation()

    def conversation(name, about=""):
        c = cv.open_conversation(name, about=about, attributed_to=owner)
        for p in (owner, agent, helper):
            cv.join(p, c, attributed_to=owner)
        return c

    def rule(words, about="", establish=True):
        make = corpus.create_and_establish if establish else corpus.write
        return make(kind="rule", body={"text": words, "about": about}, attributed_to=owner)

    def discipline(name, about, words="The principles and procedure.", **more):
        return corpus.create_and_establish(
            kind="discipline", body={"name": name, "about": about, "text": words, **more},
            attributed_to=owner)

    def supersede(new, old):
        corpus.write(body={"reason": "replaced"}, attributed_to=owner,
                     link={"from": new, "to": old, "relation": sup})

    def place(entry, where=None, **kw):
        cv.place(entry, where, by=owner, because="applies here", **kw)

    def direct(entry, where, body):
        return corpus.write(body=body, attributed_to=owner,
                            link={"from": entry, "to": where, "relation": "scoped-to"})

    def say(c, by, words, to=(), replies_to=None):
        return cv.say(c, by, [text(words)], addressed_to=list(to), written_by=by,
                      **({"replies_to": replies_to} if replies_to else {}))

    cases = {}

    # ---- 1. the posts of a Conversation: orientation --------------------------------------
    talk = conversation("Façade — the talk", about="Where the façade is discussed.\nSecond line.")
    posts = [say(talk, owner, "First post, long ago.", to=[agent]),
             say(talk, agent, "An answer.\n\nWith a second paragraph."),
             say(talk, owner, "Répondez: " + "x" * 200, to=[agent, helper]),
             say(talk, helper, "   \n  leading blank lines then words"),
             say(talk, owner, "To be edited.", to=[agent]),
             say(talk, owner, "To be deleted.", to=[agent]),
             say(talk, owner, "The newest post.", to=[agent])]
    say(talk, agent, "A reply to the first.", replies_to=posts[0])
    versions.edit(cv, posts[4], by=owner, text="Edited words now.", because="clearer")
    versions.delete(cv, posts[5], by=owner, because="not needed")
    carried = say(talk, owner, "Carry this.", to=[agent], replies_to=posts[1])
    request = cv.expect(carried, of=agent, kind="result", by=owner)
    cases["posts"] = dict(conversation=talk, participant=agent)
    cases["posts-carrying"] = dict(conversation=talk, participant=agent, carrying=carried)
    cases["posts-other-reader"] = dict(conversation=talk, participant=helper)
    empty = conversation("Empty")
    cases["empty"] = dict(conversation=empty, participant=agent)
    short = conversation("Short")
    say(short, owner, "Only one.")
    cases["short"] = dict(conversation=short, participant=agent, question="Only one.")

    # ---- 2. placed material ------------------------------------------------------------------
    gov = conversation("Governed")
    say(gov, owner, "Do the release work on quasarcache.", to=[agent])
    here = rule("Cite the Turn you are answering.", about="Evidence")
    place(here, gov)
    candidate = rule("A candidate nobody established.", establish=False)
    place(candidate, gov)
    old = rule("Old way: reply in prose.")
    new = rule("New way: reply with the evidence first.", about=" evidence ")
    place(old, gov)
    place(new, gov)
    supersede(new, old)
    both = rule("Placed here and everywhere.")
    place(both, gov)
    place(both, whole_brain=True)
    everywhere = rule("Placed on the whole Brain only.")
    place(everywhere, whole_brain=True)
    everywhere_candidate = rule("A whole-Brain candidate.", establish=False)
    from mentis.conversation import whole_brain_ids
    direct(everywhere_candidate, sorted(whole_brain_ids(corpus))[0], {"reason": "by hand"})
    everywhere_old = rule("Whole-Brain, since replaced.")
    place(everywhere_old, whole_brain=True)
    supersede(rule("Its replacement, placed nowhere."), everywhere_old)
    ended = rule("A placement somebody ended.")
    place(ended, gov)
    cv.end_placement(ended, gov, by=owner, because="no longer")
    knowing_that = corpus.create_and_establish(
        kind="lesson", body={"text": "A lesson placed here governs nothing."}, attributed_to=owner)
    direct(knowing_that, gov, {"reason": "placed"})
    cases["placed"] = dict(conversation=gov, participant=agent)

    # ---- 3. condensation -----------------------------------------------------------------------
    cond = conversation("Condensed")
    say(cond, owner, "Prepare the release notes.", to=[agent])
    releases = discipline("Releases", "When preparing a release of the product")
    place(releases, cond, delivery="conditional", when="Work that changes a release or its notes")
    by_about = discipline("Reviews", "When reviewing a change")
    direct(by_about, cond, {"reason": "x", "delivery": "conditional"})
    referenced = discipline("Archive", "When archiving")
    place(referenced, cond, delivery="reference")
    untitled_ref = rule("An untitled rule placed by reference.")
    place(untitled_ref, cond, delivery="reference")
    full = discipline("Always", "Always applies")
    place(full, cond, delivery="full")
    long_condition = discipline("Long", "short")
    direct(long_condition, cond, {"reason": "x", "delivery": "conditional", "when": "w" * 300})
    unknown_level = discipline("Odd", "odd")
    direct(unknown_level, cond, {"reason": "x", "delivery": "sometimes"})
    no_condition = rule("Conditional with nothing to state.")
    direct(no_condition, cond, {"reason": "x", "delivery": "conditional"})
    replaced_placement = discipline("Replaced", "When replaced")
    place(replaced_placement, cond, delivery="reference")
    place(replaced_placement, cond, delivery="full")
    cases["condensed"] = dict(conversation=cond, participant=agent)
    cases["condensed-met"] = dict(conversation=cond, participant=agent,
                                  question="Please prepare the release notes for this change.")
    cases["condensed-known"] = dict(conversation=cond, participant=agent, known=[by_about])
    cases["condensed-named"] = dict(conversation=cond, participant=agent,
                                    behavioural=[referenced, by_about])
    # Declarations nothing reads (delivery-fix F4): by reference, reason stated, and the
    # composition goes on.
    odd = conversation("Condensed, odd")
    say(odd, owner, "Prepare the release notes.", to=[agent])
    for body in ({"delivery": 3}, {"delivery": "conditional", "when": 5},
                 {"delivery": "conditional", "when": ""}):
        direct(rule(f"Odd declaration {body!r}."), odd, {"reason": "x", **body})
    direct(discipline("Odd long", "short"), odd,
           {"reason": "x", "delivery": "conditional", "when": "a release, " * 40})
    place(rule("Placed plainly beside them."), odd)
    cases["condensed-odd"] = dict(conversation=odd, participant=agent,
                                  question="Please prepare the release notes for this change.")

    # ---- 4. a Persona, what it carries, and what is named ---------------------------------------
    worn = conversation("Worn")
    say(worn, owner, "Build it.", to=[agent])
    builder = cv.define_persona("Builder", "build carefully", about="building",
                                attributed_to=owner)
    carried_discipline = discipline("Care", "When building", verification="Run the tests.")
    place(carried_discipline, builder)
    carried_candidate = rule("Carried, never established.", establish=False)
    place(carried_candidate, builder)
    place(carried_discipline, worn)
    cases["persona"] = dict(conversation=worn, participant=agent, persona=builder)
    cases["persona-named"] = dict(conversation=worn, participant=agent, persona=builder,
                                  behavioural=[carried_discipline, here, "ent-000000000000"])
    old_persona = cv.define_persona("Old", "the old way", attributed_to=owner)
    new_persona = cv.define_persona("New", "the new way", attributed_to=owner)
    supersede(new_persona, old_persona)
    place(here, old_persona)
    cases["persona-superseded"] = dict(conversation=worn, participant=agent, persona=old_persona)
    proposed = cv.propose_persona("Proposed", "not yet", attributed_to=agent)
    place(candidate, proposed)
    cases["persona-candidate"] = dict(conversation=worn, participant=agent, persona=proposed)
    cases["named"] = dict(conversation=empty, participant=agent,
                          behavioural=[old, candidate, here, here, both, knowing_that])
    for name in ("builder", "reviewer", "planner", "caretaker"):
        if name in items:
            cases[f"baseline-{name}"] = dict(conversation=worn, participant=agent,
                                             persona=items[name])

    # ---- 5. Workflows: the whole procedure, and one step of it -----------------------------------
    flows = [k for k in items
             if (corpus.read([items[k]])[0].get("definition") or {}).get("name") == "workflow"]
    for k in flows:
        cases[f"workflow-{k}"] = dict(conversation=empty, participant=agent,
                                      behavioural=[items[k]])
    if flows:
        flow = items[flows[0]]
        from mentis.conversation import activities_of
        keys = [r["key"] for r in activities_of(corpus, corpus.read([flow])[0])]
        cases["step"] = dict(conversation=empty, participant=agent, activity=f"{flow}#{keys[0]}")
        cases["step-and-workflow"] = dict(conversation=empty, participant=agent,
                                          behavioural=[flow], activity=f"{flow}#{keys[-1]}",
                                          question="carry out the step")
        cases["step-unknown-key"] = dict(conversation=empty, participant=agent,
                                         activity=f"{flow}#no-such-key")
        cases["step-bad-label"] = dict(conversation=empty, participant=agent, activity="nonsense")
        cases["step-unknown-workflow"] = dict(conversation=empty, participant=agent,
                                              activity="ent-000000000000#build")
    for k, entry in items.items():
        cases.setdefault(f"item-{k}", dict(conversation=empty, participant=agent,
                                           behavioural=[entry]))

    # ---- 6. what material draws on, why it holds, and what is challenged ---------------------------
    held = conversation("Held")
    say(held, owner, "Work under the evidence.", to=[agent])
    grounded = rule("Measure before optimising.", about="Performance")
    place(grounded, held)
    finding = corpus.create_and_establish(
        kind="finding", body={"text": "The cache was not the bottleneck."}, attributed_to=owner)
    corpus.write(body={"role": "example", "label": "the cache finding"}, attributed_to=owner,
                 link={"from": grounded, "to": finding, "relation": "draws-on"})
    corpus.write(body={}, attributed_to=owner,
                 link={"from": grounded, "to": here, "relation": "draws-on"})
    corpus.write(body={"reason": "seen twice"}, attributed_to=owner,
                 link={"from": finding, "to": grounded, "relation": "supports"})
    corpus.write(body={"cite": "p. 3"}, attributed_to=owner,
                 link={"from": grounded, "to": finding, "relation": "derived-from"})
    ladder_writes.challenge(cv, target=grounded, because="It slows small fixes\n down.",
                            evidence=[finding], by=agent)
    conflicting = rule("Optimise first, measure later.", about="performance ")
    place(conflicting, held)
    cases["held"] = dict(conversation=held, participant=agent)

    # ---- 7. projects ---------------------------------------------------------------------------------
    proj = conversation("Projects")
    say(proj, owner, "Fix the parser.", to=[agent])
    for_mentis = corpus.create_and_establish(
        kind="workflow", attributed_to=owner,
        body={"name": "Mentis release", "about": "When releasing Mentis",
              "projects": ["Mentis", "MARS"], "text": "Release it carefully.",
              "activities": [{"key": "build", "what": "Build it.", "done_when": "It is built.\nAnd checked."},
                             {"key": "ship", "what": "Ship it.", "who": {"role": "releaser"}}]})
    place(for_mentis, proj, delivery="conditional", when="Work on the parser")
    cases["projects-other"] = dict(conversation=proj, participant=agent,
                                   repository={"path": "C:\\Work\\oatmeal"})
    cases["projects-covered"] = dict(conversation=proj, participant=agent,
                                     repository="C:/Work/Mentis-workspace/x")
    cases["projects-none"] = dict(conversation=proj, participant=agent, repository=None)
    cases["projects-named"] = dict(conversation=proj, participant=agent, behavioural=[for_mentis],
                                   repository={"path": "/home/x/oatmeal"},
                                   activity=f"{for_mentis}#build")

    # delivery-fix F6: the step named on an OLDER version of a Workflow placed where the work is
    # (as on the whole Brain).
    # The placement is carried to the new version (and the old one's stays live but superseded):
    # the step comes from the current version, which the placement reaches, and is cut to a
    # reference beside it; the old version is withheld, never delivered whole.
    shipping = conversation("Shipping")
    say(shipping, owner, "Ship the release.", to=[agent])
    old_flow = corpus.create_and_establish(
        kind="workflow", attributed_to=owner,
        body={"name": "Ship", "about": "shipping", "text": "The whole procedure.",
              "activities": [{"key": "build", "what": "Build the part.", "done_when": "Built."}]})
    place(old_flow, shipping, delivery="conditional", when="shipping the release")
    new_flow = corpus.create_and_establish(
        kind="workflow", attributed_to=owner,
        body={"name": "Ship", "about": "shipping", "text": "The whole procedure, sharper.",
              "activities": [{"key": "build", "what": "Build the part.", "done_when": "Built."}]})
    supersede(new_flow, old_flow)
    place(new_flow, shipping, delivery="conditional", when="shipping the release")
    cases["step-older-version"] = dict(conversation=shipping, participant=agent,
                                       activity=f"{old_flow}#build",
                                       question="Ship the release.")

    # ---- 8. the knowledge channel -------------------------------------------------------------------
    know = conversation("Knowing")
    say(know, owner, "What about the zebrafish pipeline?", to=[agent])
    for n in range(7):
        corpus.create_and_establish(
            kind="lesson", attributed_to=owner,
            body={"text": f"The zebrafish pipeline needs warmup {n}."})
    recorded_ids = []
    for n in range(7):
        recorded_ids.append(ladder_writes.record(
            cv, kind="finding", by=agent, basis=[posts[0]],
            body={"text": f"The zebrafish pipeline stalled in run {n}."})["entry"])
    cases["knowledge"] = dict(conversation=know, participant=agent,
                              question="zebrafish pipeline")
    for n in range(7):
        corpus.create_and_establish(
            kind="lesson", attributed_to=owner,
            body={"text": f"The quokka census counted {n} burrows."})
        ladder_writes.record(cv, kind="finding", by=agent, basis=[posts[0]],
                             context={"conversation": know, "turn": posts[0]},
                             body={"text": f"A narwhal tusk measured {n} metres."})
    cases["knowledge-adopted"] = dict(conversation=know, participant=agent,
                                      question="quokka census")
    cases["knowledge-recorded"] = dict(conversation=know, participant=agent,
                                       question="How long is a narwhal tusk?")
    cases["knowledge-nothing"] =dict(conversation=know, participant=agent,
                                      question="xylophone quartet")
    corpus.create_and_establish(
        kind="lesson", attributed_to=owner,
        body={"text": "Okapi habitats are humid.\nA second line, never delivered whole.",
              "limits": "Only the Ituri forest was surveyed."})
    ladder_writes.record(cv, kind="finding", by=agent, basis=[posts[1]],
                         body={"text": "An okapi was photographed twice in the survey " + "z" * 300})
    cases["knowledge-mixed"] = dict(conversation=know, participant=agent,
                                    question="okapi survey habitats")

    # ---- 9. owner decisions, with what the owner has since replied past -------------------------------
    dec = conversation("Decided")
    work_post = say(dec, owner, "Design the façade.", to=[agent])
    work = cv.expect(work_post, of=agent, kind="result", by=owner)
    asked_post = say(dec, agent, "Which colour?", to=[owner])
    asked_open = cv.expect(asked_post, of=owner, kind="decision", by=agent, caused_by=work,
                           detail={"question": "Which colour should the façade be?\nmore"})
    asked_answered = cv.expect(asked_post, of=owner, kind="decision", by=agent, caused_by=work,
                               because="Ship on Friday or Monday?")
    cv.record_act(actor=owner, act="decision-answered", conversation=dec, caused_by=asked_answered,
                  detail={"label": "Monday"})
    asked_words = cv.expect(asked_post, of=owner, kind="decision", by=agent)
    reply = say(dec, owner, "Do it the way we discussed.", to=[agent], replies_to=asked_post)
    cv.record_act(actor=owner, act="decision-answered", conversation=dec, caused_by=asked_words,
                  detail={"reply": reply})
    closed = cv.expect(asked_post, of=owner, kind="decision", by=agent, because="Withdrawn?")
    cv.record_act(actor=agent, act="expectation-met", conversation=dec, caused_by=closed, detail={})
    answer = say(dec, agent, "Round one of the design.", to=[owner])
    cv.record_act(actor=agent, act="turn-said", conversation=dec, turn=answer, caused_by=work,
                  detail={"answers_request": work})
    again = say(dec, owner, "Good; now round two.", to=[agent], replies_to=answer)
    cv.expect(again, of=agent, kind="result", by=owner)
    cases["decisions"] = dict(conversation=dec, participant=agent, carrying=again)

    # ---- 10. posts included from other Conversations; renames ----------------------------------------
    inc = conversation("Including")
    say(inc, owner, "Something of our own.", to=[agent])
    cv.include(inc, by=owner, add=[posts[1], posts[5], posts[4]])
    cv.rename_conversation(talk, "The façade, renamed", by=owner)
    cv.rename_participant(helper, "@Zed", by=owner)
    cases["included"] = dict(conversation=inc, participant=agent)
    cases["renamed"] = dict(conversation=talk, participant=agent)

    # ---- 11. evidence of trying it ----------------------------------------------------------------------
    tried = conversation("Tried")
    proven = rule("Deploy from a tagged commit.")
    place(proven, tried)
    for n, result in enumerate(("worked", "failed", "worked", "worked")):
        ladder_writes.record(cv, kind="outcome", by=agent, outcome_of=proven, in_context=tried,
                             body={"text": f"Attempt {n}.", "result": result,
                                   "attempted": n % 2 == 0})
    cases["tried"] = dict(conversation=tried, participant=agent)

    # ---- 12. a Conversation opened from an anchor: its origin --------------------------------------
    from mentis.conversation import anchors
    made = anchors.create_anchor(cv, {"version": posts[1], "type": "version"}, by=owner)
    dive = anchors.deep_dive(cv, made["anchor"], {"why": "to look closer"}, by=owner)
    cases["opened-from"] = dict(conversation=dive["conversation"], participant=agent)
    passage = anchors.create_anchor(
        cv, {"version": posts[2], "type": "text-range", "part": 0, "start": 0, "end": 12,
             "unit": "codepoint", "expected_excerpt": ("Répondez: " + "x" * 200)[:12]}, by=agent)
    dive = anchors.deep_dive(cv, passage["anchor"], {"why": "this passage\nmatters"}, by=owner)
    cases["opened-from-passage"] = dict(conversation=dive["conversation"], participant=agent)
    doomed = say(talk, owner, "Soon to be deleted, after it is anchored.")
    gone = anchors.create_anchor(cv, {"version": doomed, "type": "version"}, by=owner)
    dive = anchors.deep_dive(cv, gone["anchor"], {"why": "before it went"}, by=owner)
    versions.delete(cv, doomed, by=owner, because="gone")
    cases["opened-from-deleted"] = dict(conversation=dive["conversation"], participant=agent)

    result = {}
    for name, args in cases.items():
        unported = args.pop("unported", None)
        known = args.pop("known", ())
        repository = args.pop("repository", UNSTATED)
        composition = cv.compose(**args)
        deliveries = condense(corpus, composition, known=known, question=args.get("question"),
                              **({} if repository is UNSTATED else {"repository": repository}))
        governing = set(composition.governing())
        result[name] = {
            "args": {**args, "known": list(known),
                     **({} if repository is UNSTATED else {"repository": repository}),
                     "repository_stated": repository is not UNSTATED,
                     **({"unported": unported} if unported else {})},
            "components": [{**dataclasses.asdict(c), "also": list(c.also),
                            "governs": c in governing} for c in composition.components],
            "withheld": list(composition.withheld),
            "conflicts": [{"about": k.about,
                           "components": [c.source_id for c in k.components]}
                          for k in composition.conflicts],
            "governing_ids": composition.governing_ids(),
            "sources": composition.sources(),
            "payload": composition.payload(),
            "deliveries": [recorded(d) for d in deliveries],
            "rendered": render(deliveries),
        }
    corpus.close()
    print(json.dumps({"cases": result, "request": request}))


seed(sys.argv[1])
