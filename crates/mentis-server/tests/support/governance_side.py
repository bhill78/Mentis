"""The other side of the governance routes' byte test: what Python answers for each case, on a
changed BRAIN-SEED.

    governance_side.py change <brain>              what `agent_reads_side.py change` writes, and what
                                                   these routes read on top of it
    governance_side.py wire <brain>                print every case as JSON, each with Python's answer
    governance_side.py real <brain>                the same, of a large Brain's own contents
    governance_side.py grow-unrelated <brain> <n>  n unrelated Conversations and Turns

The Rust side answers each case through the route's handler and compares bytes, or shows it
forwarded. `mentis.web`'s own dispatch answers here: `_routes` for `/api/...` and `fluid_route` for
`/fluid/api/...`.
"""

import json
import pathlib
import sqlite3
import sys
import time
import types
import urllib.parse

HERE = pathlib.Path(__file__).resolve()
sys.path.insert(0, str(HERE.parents[3] / "mentis-ops" / "tests" / "support"))
sys.path.insert(0, str(HERE.parent))

import agent_reads_side  # noqa: E402
import object_reads_side  # noqa: E402
import python_side  # noqa: E402
from mentis import artifacts, web, worker  # noqa: E402
from mentis.conversation import erasure, ladder_writes, posting, register, versions  # noqa: E402


_text = agent_reads_side._text


def change(brain):
    agent_reads_side.change(brain)
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")

    # -- Kinds that say how they are authored, and ones whose declaration can't be used ---------
    def kind(name, fields=("text",), **properties):
        corpus.define_kind(name, fields=list(fields), properties=properties, attributed_to=owner)

    kind("gov-declared", ["text", "about"], knowing="how", standing_apt=True, expects_falsifier=False,
         authoring={"section": "playbooks", "section_label": "  ", "placeable": "reference",
                    "persona_placeable": True, "basis": 1},
         form={"inputs": [{"name": "text", "type": "text", "weight": 1.5}]},
         meaning="Fixture — with a dash")
    kind("gov-labelled", knowing="that", authoring={"section": "rules", "door": "entry",
                                                    "placeable": False})
    kind("gov-own-label", authoring={"section": "my-own-section-2", "section_label": "Mine"})
    kind("gov-other-door", authoring={"section": "rules", "door": "persona"})
    kind("gov-start", authoring={"section": "start"})
    kind("gov-bad-section", authoring={"section": "Not A Section"})
    kind("gov-not-a-mapping", authoring=["section"])
    kind("gov-no-about", ["text"], knowing="how", standing_apt=True)

    # -- Subjects, as authored, folded, ended and deleted ---------------------------------------
    def said(words, about, name="rule", **fields):
        return corpus.write(kind=name, attributed_to=owner,
                            body={"text": words, "about": about, **fields})

    said("one", "  Release Gates ")
    said("two", "release gates")
    said("three", "RELEASE GATES", "gov-declared")
    said("four", "Straße")
    said("five", "STRASSE")
    said("six", "   ")
    said("seven", "ΑΣ — ας")
    said("eight", "alpha subject")
    said("nine", "zulu subject")
    said("ten", "deleted subject")
    gone = said("eleven", "deleted subject only")
    removed = versions.delete(cv, gone, by=owner)
    assert not removed.get("error"), removed
    earlier = said("twelve", "edited subject")
    later = said("twelve, again", "edited subject, renamed")
    corpus.write(body={"reason": "edit"}, attributed_to=owner,
                 link={"from": later, "to": earlier, "relation": corpus.superseding_relation()})
    corpus.write(kind="gov-no-about", attributed_to=owner, body={"text": "no subject field"})
    _ladder(corpus, cv, owner)
    _governs(corpus, cv, owner)
    _history(corpus, cv, owner)


def _governs(corpus, cv, owner):
    """Every standing bucket and both placement scopes used by Conversation.governs."""
    agent = cv.resolve_participant("@r1-agent-renamed")
    known = python_side._named(corpus, "conversation", "R1 known conversation")

    current = corpus.create_and_establish(
        kind="conversation-instruction", attributed_to=owner,
        body={"text": "Current local instruction", "about": "governs fixture"})
    cv.place(current, known, by=owner, because="local direction")
    proposal = corpus.write(
        kind="conversation-instruction", attributed_to=agent,
        body={"text": "Proposed replacement", "about": "governs fixture"})
    corpus.propose_supersession(proposal, [current], attributed_to=agent,
                                reason="make the direction clearer")

    candidate = corpus.write(
        kind="conversation-instruction", attributed_to=agent,
        body={"text": "Candidate local instruction"})
    cv.place(candidate, known, by=agent, because="candidate direction")

    ended = corpus.create_and_establish(
        kind="conversation-instruction", attributed_to=owner,
        body={"text": "Ended local instruction"})
    cv.place(ended, known, by=owner, because="formerly directed work")
    ended_successor = corpus.write(
        kind="conversation-instruction", attributed_to=owner,
        body={"text": "Successor to ended instruction"})
    corpus.write(body={"reason": "ended"}, attributed_to=owner,
                 link={"from": ended_successor, "to": ended,
                       "relation": corpus.superseding_relation()})

    replaced = corpus.write(
        kind="conversation-instruction", attributed_to=agent,
        body={"text": "Replaced candidate instruction"})
    cv.place(replaced, known, by=agent, because="candidate direction")
    replaced_successor = corpus.write(
        kind="conversation-instruction", attributed_to=owner,
        body={"text": "Successor to replaced candidate"})
    corpus.write(body={"reason": "replaced"}, attributed_to=owner,
                 link={"from": replaced_successor, "to": replaced,
                       "relation": corpus.superseding_relation()})

def _ladder(corpus, cv, owner):
    """Material at every place on the Ladder, with everything an item's detail reads: basis,
    outcomes, challenges closed both ways, requests declined and open, adoption by act and by link,
    placements, deliveries, kept summaries, asks, successors and a deletion."""
    agent = cv.resolve_participant("@r1-agent-renamed")
    known = python_side._named(corpus, "conversation", "R1 known conversation")
    persona = corpus.write(kind="persona", attributed_to=owner,
                           body={"name": "Ladder keeper", "behaviour": "keeps the ladder"})
    turn = cv.say(known, owner, _text("  The thing that was tried. It held.\nSecond line."))
    at = {"conversation": known, "turn": turn, "execution": "exe-ladderrun01", "runtime": "codex"}
    started = cv.record_act(actor=agent, act="execution-started", conversation=known, turn=turn,
                            execution="exe-ladderrun01", runtime="codex")
    problem = ladder_writes.record(cv, kind="problem", by=agent, basis=[turn], context=at,
                                   body={"text": "A problem: the gate was slow. More words."},
                                   persona=persona)["entry"]
    lesson = ladder_writes.record(cv, kind="lesson", by=agent, basis=[problem], context=at,
                                  body={"text": "Ladderword lesson: measure first.",
                                        "limits": "this build only"})["entry"]
    child = ladder_writes.record(cv, kind="finding", by=agent, basis=[lesson], context=at,
                                 body={"text": "A finding drawn from the lesson."})["entry"]
    for number, result in enumerate(("worked", "failed", "inconclusive", " Worked ", "other")):
        ladder_writes.record(cv, kind="outcome", by=agent, outcome_of=lesson, in_context=turn,
                             context=at, body={"text": f"trial {number}", "result": result,
                                               "attempted": number % 2 == 0})
    ladder_writes.record(cv, kind="outcome", by=agent, outcome_of=lesson, in_context=known,
                         context=at, body={"text": "elsewhere", "result": "worked",
                                           "attempted": True})
    first = ladder_writes.challenge(cv, target=lesson, because="too strong", evidence=[turn],
                                    by=agent)["disputed"]
    ladder_writes.challenge(cv, target=lesson, because="still open", evidence=[problem], by=agent)
    ladder_writes.withdraw(cv, target=lesson, dispute=first, because="answered", by=agent)
    third = ladder_writes.challenge(cv, target=lesson, because="set aside", by=agent)["disputed"]
    corpus.write(body={"reason": "it holds", "sets_aside": third}, attributed_to=owner,
                 link={"from": owner, "to": lesson, "relation": "supports"})
    ladder_writes.edge(corpus, child, lesson, "supports", by=owner, body={"reason": "agrees"})
    # A request declined, then one open, with an ask of the owner naming the material.
    # (No scope: a lesson does not direct how work is done, so a scope on its adoption places
    # nothing and is refused where it is asked, delivery-fix F2.)
    ladder_writes.request(cv, by=agent, because="please adopt", entry=lesson, context=at)
    request = corpus.links(relation="proposes", to=lesson)[-1]["id"]
    ladder_writes.owner_act(cv, lesson, "decline", {"request": request, "because": "not yet"},
                            by=owner)
    asked = ladder_writes.request(cv, by=agent, because="please adopt it now", entry=lesson,
                                  context=at)
    waiting = ladder_writes.record(cv, kind="lesson", by=agent, basis=[turn], context=at,
                                   body={"text": "Ladderword waiting for the owner"})["entry"]
    ladder_writes.request(cv, by=agent, because="waiting", entry=waiting, context=at)
    # Adopted by the owner's act, placed; adopted by a link alone; replaced; deleted.
    rule = ladder_writes.record(cv, kind="rule", by=agent, basis=[turn], context=at,
                                body={"text": "Ladderword rule: run the gate.", "about": "gates"})["entry"]
    ladder_writes.request(cv, by=agent, because="adopt the rule", entry=rule, context=at)
    ladder_writes.owner_act(cv, rule, "adopt",
                            {"because": "it is right", "falsifier": "the gate passes unrun"},
                            by=owner)
    cv.place(rule, known, by=owner, because="here")
    wide = corpus.create_and_establish(kind="rule", attributed_to=owner,
                                       body={"text": "A whole-Brain ladder rule", "about": "wide"})
    cv.place(wide, whole_brain=True, by=owner, because="everywhere")
    carried = corpus.create_and_establish(kind="discipline", attributed_to=owner,
                                          body={"name": "Carried", "about": "ladder", "text": "c " * 300})
    required = corpus.create_and_establish(
        kind="discipline", attributed_to=owner,
        body={"name": "Required", "about": "workflow", "text": "do it",
              "requires": ["call_mentis_tools"]})
    corpus.create_and_establish(
        kind="workflow", attributed_to=owner,
        body={"name": "Release workflow", "about": "shipping", "text": "coordinate it",
              "carrier": agent, "persona": persona,
              "activities": [
                  {"key": "build", "what": "Build the release",
                   "who": {"participant": agent, "persona": persona, "role": "builder"},
                   "disciplines": [required], "done_when": "the build passes",
                   "coordinates": True, "default_tier": "high",
                   "authority_sensitive": True},
                  {"key": "check", "what": "Check it", "who": {},
                   "disciplines": [], "done_when": "checked"}],
              "decisions": ["whether to ship", 7], "done_when": "released",
              "requires": ["write_workspace"]})
    cv.place(carried, persona, by=owner, because="carried")
    cv.place(carried, known, by=owner, because="and here")
    old = corpus.create_and_establish(kind="decision", attributed_to=owner,
                                      body={"text": "An earlier ladder decision"})
    new = corpus.write(kind="decision", attributed_to=agent,
                       body={"text": "A later ladder decision"})
    corpus.propose_supersession(new, [old], attributed_to=agent, reason="better")
    newest = corpus.write(kind="decision", attributed_to=owner,
                          body={"text": "The decision that replaced it"})
    corpus.write(body={"reason": "replaced"}, attributed_to=owner,
                 link={"from": newest, "to": old, "relation": corpus.superseding_relation()})
    deleted = corpus.write(kind="lesson", attributed_to=owner, body={"text": "Ladderword deleted"})
    removed = versions.delete(cv, deleted, by=owner)
    assert not removed.get("error"), removed
    # Deliveries, on the tiers a record says and the ones it leaves to be read.
    delivered = []

    def deliver(execution, sources, conversation=known):
        delivered.append(execution)
        corpus._store.append_delivery({
            "id": f"dlv-{len(delivered):012x}", "execution": execution,
            "conversation": conversation, "participant": agent, "runtime": "codex",
            "mechanism": "test", "at": time.time(), "material": [],
            "behavioural_sources": sources, "operation_ok": True})

    deliver("exe-ladderrun01", [{"source_id": rule, "tier": "governing"},
                                {"source_id": lesson, "scope": "question:ladder"},
                                {"source_id": lesson, "tier": "experience"}])
    deliver("exe-nobodystarted", [{"source_id": rule, "supplied_as": "governance"},
                                  {"source_id": wide, "scope": "whole-brain"}])
    deliver("exe-brainscope", [{"source_id": lesson, "tier": "adopted"}], conversation=None)
    for number in range(30):
        deliver(f"exe-many{number:07d}", [{"source_id": wide, "tier": "governing"}])
    cv.record_act(actor=agent, act="result-returned", conversation=known, turn=turn,
                  execution="exe-ladderrun01", caused_by=started)
    ladder_writes.record(cv, kind="outcome", by=agent, outcome_of=rule, in_context=known,
                         context=at, body={"text": "after delivery", "result": "worked",
                                           "attempted": True})
    # Fields that are not words, which a search joins as `str` spells them.
    corpus.write(kind="discipline", attributed_to=owner, body={
        "name": "Structured", "about": "ladderword structure", "text": "t",
        "tools": ["it's \"quoted\"", "two\nlines\u00a0\u2028\u00e9", 7, 1.5, True, None],
        "limits": {"a'b": [1e21, -0.0, {}]}})
    # Asks of the owner that name material, beside the adoption requests: one answered, one not,
    # a second naming what another already names, and one asked of somebody else.
    subject = corpus.write(kind="lesson", attributed_to=agent,
                           body={"text": "Ladderword the owner is asked about"})
    other = corpus.write(kind="finding", attributed_to=agent,
                         body={"text": "Ladderword also asked about"})
    for of, named in ((owner, [subject, other, "ent-000000000000"]), (owner, [other]),
                      (owner, [rule]), (agent, [problem]), (owner, [])):
        asking = cv.say(known, agent, _text("please look at this"))
        cv.expect(asking, of=of, kind="decision", by=agent, because="look", conversation=known,
                  detail={"material": named})
    answered = cv.say(known, agent, _text("and this"))
    asked_and_met = cv.expect(answered, of=owner, kind="decision", by=agent, because="look",
                              conversation=known, detail={"material": [child]})
    cv.record_act(actor=owner, act="expectation-met", conversation=known, turn=answered,
                  caused_by=asked_and_met, because="seen")
    # Files as grounds: uncited, a short passage, a long one, a range outside the file, words that
    # aren't text, a file whose bytes are gone and one whose bytes are not its own.
    held = object_reads_side._hold(corpus, cv, owner, known,
                                   ("  First passage of the file. " + "more words " * 80
                                    ).encode(), "measured.txt")
    digest = corpus.read([held])[0]["body"]["locator"].split(":", 1)[1]
    binary = object_reads_side._hold(corpus, cv, owner, known, bytes(range(200, 256)) * 3,
                                     "bytes.bin", "application/octet-stream")
    lost = object_reads_side._hold(corpus, cv, owner, known, b"soon gone", "gone.txt")
    spoiled = object_reads_side._hold(corpus, cv, owner, known, b"soon spoiled", "spoiled.txt")

    def cite(admission, start, end):
        got = corpus.read([admission])[0]["body"]["locator"].split(":", 1)[1]
        return f"{admission}@{got[:16]}[{start}:{end}]"

    cited = [ladder_writes.record(
        cv, kind="lesson", by=agent, context=at, basis=basis,
        body={"text": f"Ladderword drawn from a file {number}"})["entry"]
        for number, basis in enumerate((
            [held], [cite(held, 0, 28)], [cite(held, 2, 700)], [binary, cite(binary, 0, 10)],
            [lost, cite(spoiled, 0, 4)]))]
    ladder_writes.request(cv, by=agent, because="from a file", entry=cited[1], context=at)
    ladder_writes.edge(corpus, cited[0], held, "derived-from", by=owner,
                       body={"cite": f"{held}@{digest[:12]}[100000:100005]"})

    def held_file(admission):
        got = corpus.read([admission])[0]["body"]["locator"].split(":", 1)[1]
        return pathlib.Path(corpus.root) / "artifacts" / "sha256" / got[:2] / got

    held_file(lost).chmod(0o600)
    held_file(lost).unlink()
    held_file(spoiled).chmod(0o600)
    held_file(spoiled).write_bytes(b"not those bytes")
    # Summaries: kept for these words, kept for other words, and one written by the owner.
    from mentis import record_summaries
    words = lambda eid: corpus.read([eid])[0]["body"]["text"]
    record_summaries.put(corpus.root, lesson, "Measure before you change.", words=words(lesson),
                         source="generated", by=owner, model="test-model", at=1793500000.5)
    record_summaries.put(corpus.root, lesson, "Measure first \u2014 then change.",
                         words=words(lesson), source="written", by=owner, at=1793500001.0)
    record_summaries.put(corpus.root, rule, "A summary of other words.", words="other",
                         source="written", by=owner, at=1793500002.0)


def _history(corpus, cv, owner):
    """What the governance reads and the suitability read have to read beyond the Ladder's:
    arrivals with governance acts between them, an execution selected as a Persona, one that lists
    nothing, and suitability statements at every stage."""
    agent = cv.resolve_participant("@r1-agent-renamed")
    known = python_side._named(corpus, "conversation", "R1 known conversation")
    cv.record_act(actor=owner, act="governance-arrived", because="opened governance")
    cv.record_act(actor=owner, act="governance-arrived", conversation=known,
                  because="opened governance")
    made = corpus.write(kind="rule", attributed_to=owner, body={"text": "made between looks"})
    cv.record_act(actor=agent, act="material-proposed", conversation=known, about=[made],
                  because="between", detail={"entry": made})
    cv.record_act(actor=owner, act="material-established", about=[made], because="yes")
    cv.record_act(actor=agent, act="something-else", conversation=known, because="not governance")
    cv.record_act(actor=owner, act="governance-arrived", conversation=known,
                  because="opened governance")
    cv.record_act(actor=owner, act="governance-arrived", because="opened governance")
    cv.record_act(actor=agent, act="governance-arrived", because="opened governance")
    persona = corpus.create_and_establish(kind="persona", attributed_to=owner,
                                          body={"name": "Selected", "behaviour": "selected"})
    for number, sources in enumerate((
            [{"source_id": persona, "scope": "invocation:persona", "source_kind": "persona"},
             {"source_id": made, "scope": "invocation:named", "source_kind": "rule",
              "also": ["whole-brain"]},
             {"source_id": made, "scope": "conversation:here", "source_kind": "rule"},
             {"source_id": None, "scope": "invocation", "source_kind": "text"},
             {"source_kind": "conversation-orientation", "scope": "brain"},
             {"source_kind": "request", "scope": "asked"},
             {"source_id": persona, "scope": "persona:elsewhere"},
             {"source_id": made, "scope": "somewhere new"}, {}],
            [],
            [{"source_id": persona, "scope": "invocation:persona"},
             {"source_id": made, "scope": "whole-brain"}])):
        corpus._store.append_delivery({
            "id": f"dlv-feed{number:08d}", "execution": f"exe-sheet{number}",
            "conversation": known if number != 2 else None,
            "participant": agent if number != 1 else None, "runtime": "claude",
            "mechanism": "test", "at": 1893500000.0 + number, "material": [],
            "behavioural_sources": sources, "operation_ok": True})
    from mentis import suitability

    def said(**body):
        return suitability.validate({"pattern": "claude-*", "reasoning_max": "deep",
                                     "basis": "measured", "evidence": [made], **body}, cv)

    def record(act, detail, about=(), because="b"):
        return cv.record_act(actor=owner, act=act, about=list(about), because=because,
                             detail=detail)

    first = record(suitability.PROPOSED, said(proposed_by=agent), [made])
    record(suitability.PROPOSED, said(proposed_by=agent, pattern="gpt-*", runtimes=["codex"]))
    declined = record(suitability.PROPOSED, said(proposed_by=agent, pattern="declined"))
    record(suitability.DECLINED, {"statement": declined, "why": "no"}, [declined])
    stands = record(suitability.ESTABLISHED, {**said(proposed_by=agent), "proposal": first},
                    [first])
    record(suitability.ESTABLISHED,
           {**said(proposed_by=owner, supersedes="legacy-tier:claude-opus-5", open=True)},
           ["legacy-tier:claude-opus-5"])
    record(suitability.SUPERSEDED, {"statement": stands, "why": "old"}, [stands])
    record(suitability.SUPERSEDED, {"statement": "legacy-tier:gpt-6-luna", "why": "old"},
           ["legacy-tier:gpt-6-luna"])


def _state(brain):
    corpus, cv = python_side._open(brain)
    surface = worker.Surface(brain, corpus=corpus)
    return types.SimpleNamespace(corpus=corpus, cv=cv, brain=surface.brain, agents=None,
                                 path=brain)


class _Runtimes:
    """`MentisService.runtime_names()` of a MARS that lists three; asked for the runs it holds,
    it fails in the words a server with no agents does, so nothing else of the answer moves."""

    NAMES = ["antigravity", "claude", "codex"]

    def runtime_names(self):
        return list(self.NAMES)

    def agents_runs(self):
        raise AttributeError("'NoneType' object has no attribute 'agents_runs'")


def _api(st, path, query):
    try:
        value = web._routes(st, path, urllib.parse.parse_qs(query), {}, "GET")
    except web._BadRequest as exc:
        return {"status": 400, "body": json.dumps({"error": str(exc), "kind": type(exc).__name__})}
    except Exception as exc:                              # noqa: BLE001
        return {"raises": f"{type(exc).__name__}: {exc}"}
    if value is None:
        return {"status": 404, "body": json.dumps({"error": "no such semantic surface"})}
    return {"status": 200, "body": json.dumps(value, default=str)}


def wire(brain):
    st = _state(brain)
    cases = []

    def api(route, path, sort, *queries):
        for query in queries:
            cases.append({"route": route, "path": path, "query": query, "sort": sort,
                          **_api(st, path, query)})

    api.cases = cases

    def fluid(route, rest, sort, *queries):
        for query in queries:
            cases.append({"route": route, "path": "/fluid/api/" + rest, "query": query,
                          "sort": sort, **object_reads_side._fluid(st, rest, query)})

    register = ["", "kind=rule", "kind=lesson", "kind=persona", "kind=note", "kind=gov-declared",
                "kind=anchor", "state=standing", "state=history", "state=proposed",
                "state=recorded", "state=unknown", "q=rule", "q=standing+rule", "q=proposal",
                "q=nothing-says-this", "limit=1", "limit=3&kind=rule", "limit=1000",
                "cursor=start", "cursor=g1.2&limit=2", "cursor=0&limit=500",
                "cursor=g1.100000", "kind=+rule+&state=+standing+"]
    refused = ["state=nonsense", "kind=nonsense", "limit=0", "limit=1001", "limit=x", "limit=-1",
               "cursor=x", "cursor=g1.-1", "state=nonsense&limit=0", "kind=nonsense&limit=0",
               "limit=0&cursor=x"]
    api("governed", "/api/governed", "register", *register)
    api("governed", "/api/governed", "refused", *refused)
    api("governed", "/api/governed", "garbled", "q=%ff", "limit=%C2%B9")
    fluid("fluid-governed", "governed", "register", *register)
    fluid("fluid-governed", "governed", "refused", *refused)
    api("kinds", "/api/kinds", "definitions", "")
    api("governance-authoring", "/api/governance/authoring", "listing", "", "kind=rule")
    fluid("fluid-governance-authoring", "governance/authoring", "listing", "")
    api("governance-subjects", "/api/governance/subjects", "subjects", "", "x=1")
    known = python_side._named(st.corpus, "conversation", "R1 known conversation")
    api("conversation-governs", f"/api/conversations/{known}/governs", "governs", "", "x=1")
    api("conversation-governs", "/api/conversations/ent-000000000000/governs",
        "governs", "")
    _ladder_cases(st, api)
    _history_cases(st, api)
    _operational_cases(st, api)
    api("suitability", "/api/suitability", "suitability", "", "x=1")
    print(json.dumps({"cases": cases}))


def _operational_cases(st, api):
    db = sqlite3.connect(f"file:{st.corpus.root}/corpus.db?mode=ro", uri=True)
    conversations = [r[0] for r in db.execute(
        "SELECT conversation FROM operational WHERE conversation IS NOT NULL "
        "GROUP BY conversation ORDER BY count(*) DESC LIMIT 3")]
    actors = [r[0] for r in db.execute(
        "SELECT actor FROM operational WHERE actor IS NOT NULL GROUP BY actor "
        "ORDER BY count(*) DESC LIMIT 3")]
    turns = [r[0] for r in db.execute(
        "SELECT turn FROM operational WHERE turn IS NOT NULL GROUP BY turn "
        "ORDER BY count(*) DESC LIMIT 3")]
    acts = [r[0] for r in db.execute(
        "SELECT act FROM operational WHERE act IS NOT NULL GROUP BY act "
        "ORDER BY count(*) DESC LIMIT 3")]
    db.close()
    queries = ["", "limit=0", "limit=1", "limit=-1", "newest=1", "limit=3&newest=1"]
    queries += [f"conversation={urllib.parse.quote(v)}" for v in conversations]
    queries += [f"actor={urllib.parse.quote(v)}" for v in actors]
    queries += [f"turn={urllib.parse.quote(v)}" for v in turns]
    queries += [f"act={urllib.parse.quote(v)}" for v in acts]
    if conversations and acts:
        queries.append(f"conversation={urllib.parse.quote(conversations[0])}&act={urllib.parse.quote(acts[0])}")
    api("record-operational", "/api/operational", "operational", *queries)


def _ladder_cases(st, api):
    corpus = st.corpus
    db = sqlite3.connect(f"file:{corpus.root}/corpus.db?mode=ro", uri=True)
    kinds = [k for k, d in register.kind_definitions(corpus).items()
             if d.get("knowing") in ("that", "how")]
    material = [r[0] for r in db.execute(
        "SELECT id FROM entry WHERE family = 'entry' AND link_relation IS NULL AND def_name IN "
        "(SELECT value FROM json_each(?)) ORDER BY seq", (json.dumps(kinds),))]
    others = [r[0] for r in db.execute(
        "SELECT MIN(id) FROM entry WHERE def_name IS NOT NULL GROUP BY def_name, family, "
        "link_relation IS NULL ORDER BY 1")]
    turns = [r[0] for r in db.execute(
        "SELECT link_from FROM entry WHERE link_relation = 'in-conversation' ORDER BY seq LIMIT 8")]
    admissions = [r[0] for r in db.execute(
        "SELECT id FROM entry WHERE family = 'admission' AND id GLOB 'adm-[0-9a-f]*' "
        "AND length(id) = 16 ORDER BY seq LIMIT 4")]
    db.close()
    for eid in material:
        api("ladder-item", f"/api/ladder/items/{eid}", "item", "")
    for eid in others + turns:
        api("ladder-item", f"/api/ladder/items/{eid}", "other entry", "")
    some = material[-20:]
    for eid in some:
        api("ladder-item", f"/api/ladder/items/{eid}", "limit", "delivered_limit=0",
            "delivered_limit=2", "delivered_limit=500", "delivered_limit=501",
            "delivered_limit=x")
    # The newest few, where there are fewer records than the limit but more than half of it.
    for eid in material:
        if len([d for d in corpus.deliveries() if any(
                s.get("source_id") == eid for s in d.get("behavioural_sources") or ())]) > 2:
            api("ladder-item", f"/api/ladder/items/{eid}", "limit",
                *[f"delivered_limit={n}" for n in (1, 16, 30, 31, 32, 33, 34, 40, 61, 62, 64)])
    api("ladder-item", "/api/ladder/items/ent-000000000000", "missing", "", "delivered_limit=x")
    browse = ["", "view=all", "view=knowledge", "view=governing", "past=1", "limit=3",
              "limit=3&offset=3", "offset=1000", "kind=lesson", "kind=nothing", "status=adopted",
              "status=recorded", "status=declined", "status=adoption_requested",
              "status=superseded", "status=deleted", "q=ladderword", "q=LADDER+rule",
              "q=measure+first", "q=nothing-says-this", "challenged=1", "challenged=1&past=1",
              "limit=200&past=1", "view=governing&q=gate&status=adopted",
              "q=true+none", "q=structured+1e%2B21", "q=two%5Cnlines"]
    api("ladder-browse", "/api/ladder/browse", "browse", *browse)
    api("ladder-browse", "/api/ladder/browse", "refused", "view=everything", "limit=0",
        "limit=201", "offset=-1", "limit=x", "offset=x")
    api("ladder-browse", "/api/ladder/browse", "needs you", "view=needs-you",
        "view=needs-you&limit=1", "view=needs-you&limit=2&offset=1", "view=needs-you&past=1",
        "view=needs-you&status=recorded", "view=needs-you&status=adopted",
        "view=needs-you&kind=lesson", "view=needs-you&q=ladderword", "view=needs-you&challenged=1")
    api("ladder-summaries-missing", "/api/ladder/summaries/missing", "missing", "", "limit=1",
        "limit=500", "limit=3&offset=4", "offset=100000")
    api("ladder-summaries-missing", "/api/ladder/summaries/missing", "refused", "limit=0",
        "limit=501", "offset=-1", "limit=x", "offset=x")
    listing = ["q=ladderword+structure", "q=%27quoted%27", "q=1e%2B21", "", "limit=1000", "limit=3", "limit=3&offset=4", "kind=lesson", "kind=rule",
               "kind=nothing", "status=recorded", "status=adopted", "status=declined",
               "status=adoption_requested", "status=without_basis", "challenged=1",
               "q=ladderword", "since=0", "since=4000000000", "since=1.5",
               "conversation=R1+known+conversation", "runtime=codex", "agent=%40r1-agent-renamed",
               "agent=codex", "agent=Ladder+keeper", "runtime=nothing"]
    known = python_side._named(corpus, "conversation", "R1 known conversation")
    listing.append(f"conversation={known}")
    for route, path in (("ladder-items", "/api/ladder/items"),
                        ("ladder-adopted", "/api/ladder/adopted")):
        api(route, path, "list", *listing)
        api(route, path, "refused", "limit=0", "limit=1001", "offset=-1", "limit=x", "offset=x")
    api("ladder-adoption", "/api/ladder/adoption", "cards", "")
    for eid in material[-30:] + others + turns:
        api("ladder-resolve", "/api/ladder/resolve", "id", f"ref={eid}")
        api("record-provenance", "/api/provenance", "provenance", f"entry={eid}")
    for eid in dict.fromkeys(material + others + turns + admissions):
        api("record-entry", f"/api/entries/{eid}", "entry", "")
        api("record-entry-activities", f"/api/entries/{eid}/activities", "activities", "")
    api("record-entry", "/api/entries/ent-000000000000", "missing", "")
    api("record-entry-activities", "/api/entries/ent-000000000000/activities", "missing", "")
    for admission in admissions:
        api("ladder-resolve", "/api/ladder/resolve", "artifact", f"ref={admission}",
            f"ref={admission}%40000000000000%5B0%3A1%5D")
    api("ladder-resolve", "/api/ladder/resolve", "post", f"conversation={known}&number=1",
        f"conversation={known}&number=3", f"conversation={known}&number=9999",
        f"conversation={known}&number=0", f"conversation={known}&number=x",
        f"conversation={known}", f"conversation={turns[0]}&number=1",
        "conversation=ent-000000000000&number=1")
    api("ladder-resolve", "/api/ladder/resolve", "refused", "", "ref=nothing", "ref=ent-12",
        "ref=ent-000000000000", "ref=+ent-000000000000+", "ref=ENT-000000000000")
    api("record-provenance", "/api/provenance", "provenance", "", "entry=ent-000000000000")
    for eid in material[-12:] + others[-6:]:
        api("record-neighborhood", "/api/neighborhood", "neighborhood",
            f"entry={eid}", f"entry={eid}&limit=1", f"entry={eid}&closure=1",
            f"entry={eid}&closure=1&cap=2")
    api("record-neighborhood", "/api/neighborhood", "neighborhood",
        "", "entry=ent-000000000000", "entry=ent-000000000000&closure=1")
    owner = st.cv.resolve_participant("@r1-owner")
    agent = st.cv.resolve_participant("@r1-agent-renamed")
    for participant in (owner, agent, "ent-000000000000"):
        api("record-who", f"/api/who/{participant}", "who", "")
    # A server that holds MARS says which runtimes it knows how to run (`runtime_names`).
    knowing = types.SimpleNamespace(**{**vars(st), "agents": _Runtimes()})
    for participant in (owner, agent, "ent-000000000000"):
        answer = _api(knowing, f"/api/who/{participant}", "")
        api.cases.append({"route": "record-who", "path": f"/api/who/{participant}", "query": "",
                      "sort": "who runtimes", "runtimes": _Runtimes.NAMES, **answer})
    assert '"runtimes_known": ["antigravity", "claude", "codex"]' in api.cases[-3]["body"]
    # Whatever follows the prefix is the id asked about, as Python reads it.
    for rest in ("", "a/b", "ent-000000000000/", "ent-000000000000/history", "%20"):
        api("record-entry-rest", f"/api/entries/{rest}", "rest", "")
    for path in ("/api/entries//activities", "/api/entries/a/b/activities",
                 "/api/entries/activities"):
        api("record-entry-rest", path, "rest", "")


def _history_cases(st, api):
    corpus, cv = st.corpus, st.cv
    db = sqlite3.connect(f"file:{corpus.root}/corpus.db?mode=ro", uri=True)
    kinds = [k for k, d in register.kind_definitions(corpus).items()
             if d.get("knowing") in ("that", "how")]
    material = [r[0] for r in db.execute(
        "SELECT id FROM entry WHERE family = 'entry' AND link_relation IS NULL AND def_name IN "
        "(SELECT value FROM json_each(?)) ORDER BY seq", (json.dumps(kinds),))]
    delivered = list(dict.fromkeys(
        s.get("source_id") for d in corpus.deliveries()
        for s in d.get("behavioural_sources") or () if s.get("source_id")))
    delivered = [e for e in delivered if corpus.read([e])]
    executions = list(dict.fromkeys(d["execution"] for d in corpus.deliveries()))
    db.close()
    owner = cv.resolve_participant("@r1-owner")
    agent = cv.resolve_participant("@r1-agent-renamed")
    known = python_side._named(corpus, "conversation", "R1 known conversation")
    for eid in material:
        api("governance-history", "/api/governance/history", "history", f"entry={eid}")
        api("governance-disputes", "/api/governance/disputes", "disputes", f"entry={eid}")
    for eid in material[-25:]:
        api("governance-standing", "/api/governance/standing", "standing",
            f"entry={eid}&as_at=0", f"entry={eid}&as_at=1793500000",
            f"entry={eid}&as_at=4000000000.5")
    for route, path in (("governance-history", "/api/governance/history"),
                        ("governance-standing", "/api/governance/standing"),
                        ("governance-disputes", "/api/governance/disputes")):
        api(route, path, "refused", "", "entry=ent-000000000000", "entry=nothing")
    api("governance-standing", "/api/governance/standing", "refused",
        f"entry={material[0]}")
    two = "&".join(f"entry={e}" for e in delivered[:2])
    many = "&".join(f"entry={e}" for e in material[-12:])
    api("governance-applies", "/api/governance/applies", "applies", "", two, many,
        "entry=ent-000000000000", f"entry={material[-1]}&entry={material[-1]}")
    api("governance-conditions", "/api/governance/conditions", "conditions", two, many,
        "entry=ent-000000000000", *[f"entry={e}" for e in delivered],
        f"entry={delivered[0]}&entry={delivered[0]}")
    api("governance-conditions", "/api/governance/conditions", "refused", "", "x=1")
    api("governance-execution", "/api/governance/execution", "execution",
        *[f"execution={e}" for e in executions[:4] + executions[-6:]], "execution=exe-none")
    api("governance-execution", "/api/governance/execution", "refused", "")
    naming = [f"entry={e}" for e in delivered] + [
        two, many, f"{two}&limit=1", f"{two}&limit=0", f"{two}&conversation={known}",
        f"entry={delivered[0]}&entry={delivered[0]}", f"entry={material[0]}",
        "&".join(f"entry={e}" for e in delivered[-3:]) + "&limit=3"]
    api("governance-deliveries", "/api/governance/deliveries", "deliveries", *naming)
    api("governance-deliveries", "/api/governance/deliveries", "refused", "",
        "entry=ent-000000000000", f"{two}&limit=x", f"entry={delivered[0]}&entry=ent-1")
    api("governance-questions", "/api/governance/questions", "questions",
        "question=changed", f"question=changed&conversation={known}",
        "question=changed&since=1893000000&until=1993000000", "question=changed&since=0",
        "question=received", f"question=received&conversation={known}",
        f"question=received&participant={agent}", "question=received&participant=nobody",
        "question=used", f"question=used&conversation={known}",
        "question=used&conversation=ent-000000000000", "question=ended",
        f"question=ended&conversation={known}",
        "question=ended&conversation=ent-000000000000")
    api("governance-questions", "/api/governance/questions", "refused", "", "question=other")
    api("governance-since", "/api/governance/since", "since", f"participant={owner}",
        f"participant={owner}&conversation={known}", f"participant={agent}",
        f"participant={agent}&conversation={known}", "participant=nobody")
    api("governance-since", "/api/governance/since", "refused", "")


def real(brain):
    """Every read, asked of a large Brain whose own contents name the questions. Only read."""
    st = _state(brain)
    corpus = st.corpus
    cases = []

    def api(route, path, sort, *queries):
        for query in queries:
            cases.append({"route": route, "path": path, "query": query, "sort": sort,
                          **_api(st, path, query)})

    kinds = [k for k, d in register.kind_definitions(corpus).items()
             if d.get("knowing") in ("that", "how")]
    db = sqlite3.connect(f"file:{corpus.root}/corpus.db?mode=ro", uri=True)
    material = [r[0] for r in db.execute(
        "SELECT id FROM entry WHERE family = 'entry' AND link_relation IS NULL AND def_name IN "
        "(SELECT value FROM json_each(?)) ORDER BY seq", (json.dumps(kinds),))]
    conversations = [r[0] for r in db.execute(
        "SELECT link_to FROM entry WHERE link_relation = 'in-conversation' GROUP BY link_to "
        "ORDER BY count(*) DESC LIMIT 3")]
    delivered = [r[0] for r in db.execute(
        "SELECT json_extract(s.value, '$.source_id') AS named FROM delivery d, "
        "json_each(d.behavioural_sources) s WHERE named LIKE 'ent-%' GROUP BY named "
        "ORDER BY count(*) DESC LIMIT 12")]
    executions = [r[0] for r in db.execute(
        "SELECT execution FROM delivery ORDER BY seq DESC LIMIT 10")]
    who = [r[0] for r in db.execute(
        "SELECT participant FROM delivery WHERE participant IS NOT NULL GROUP BY participant "
        "ORDER BY count(*) DESC LIMIT 3")]
    db.close()
    api("governed", "/api/governed", "register", "", "limit=1000", "q=the", "state=standing")
    api("kinds", "/api/kinds", "definitions", "")
    api("governance-authoring", "/api/governance/authoring", "listing", "")
    api("governance-subjects", "/api/governance/subjects", "subjects", "")
    api("ladder-browse", "/api/ladder/browse", "browse", "", "limit=200", "limit=200&offset=200",
        "limit=200&past=1", "view=governing&limit=200", "view=knowledge&limit=200", "q=the",
        "view=needs-you&limit=200", "view=needs-you&limit=1", "challenged=1&past=1", "status=adopted&limit=200", "kind=outcome&limit=200")
    for route, path in (("ladder-items", "/api/ladder/items"),
                        ("ladder-adopted", "/api/ladder/adopted")):
        api(route, path, "list", "", "limit=1000", "limit=200&offset=200", "q=the&limit=100",
            "status=without_basis", "agent=codex", *[f"conversation={c}" for c in conversations])
    api("ladder-adoption", "/api/ladder/adoption", "cards", "")
    api("ladder-summaries-missing", "/api/ladder/summaries/missing", "missing", "", "limit=500")
    for eid in material:
        api("ladder-item", f"/api/ladder/items/{eid}", "item", "")
    for eid in material[::3]:
        api("governance-history", "/api/governance/history", "history", f"entry={eid}")
        api("ladder-resolve", "/api/ladder/resolve", "id", f"ref={eid}")
        api("record-provenance", "/api/provenance", "provenance", f"entry={eid}")
        api("record-neighborhood", "/api/neighborhood", "neighborhood", f"entry={eid}")
        api("record-entry", f"/api/entries/{eid}", "entry", "")
        api("record-entry-activities", f"/api/entries/{eid}/activities", "activities", "")
    api("governance-applies", "/api/governance/applies", "applies", "",
        "&".join(f"entry={e}" for e in delivered))
    api("governance-conditions", "/api/governance/conditions", "conditions",
        "&".join(f"entry={e}" for e in delivered))
    api("governance-deliveries", "/api/governance/deliveries", "deliveries",
        *[f"entry={e}" for e in delivered], "&".join(f"entry={e}" for e in delivered[:2]))
    api("governance-execution", "/api/governance/execution", "execution",
        *[f"execution={e}" for e in executions])
    api("governance-questions", "/api/governance/questions", "questions", "question=changed",
        "question=received", "question=used", "question=ended",
        *[f"question=used&conversation={c}" for c in conversations],
        *[f"question=changed&conversation={c}" for c in conversations])
    api("governance-since", "/api/governance/since", "since",
        *[f"participant={p}" for p in who])
    for participant in who:
        api("record-who", f"/api/who/{participant}", "who", "")
    api("suitability", "/api/suitability", "suitability", "")
    print(json.dumps({"cases": cases}))


def grow_unrelated(brain, count):
    object_reads_side.grow_unrelated(brain, count)


def seed_erasure(brain):
    corpus, cv = python_side._open(brain)
    owner = cv.resolve_participant("@r1-owner")
    conversation = cv.open_conversation("Erased governs fixture", attributed_to=owner)
    instruction = corpus.create_and_establish(
        kind="conversation-instruction", attributed_to=owner,
        body={"text": "ERASED-GOVERNS-SECRET"})
    cv.place(instruction, conversation, by=owner, because="temporary direction")
    corpus.write(body={"reason": "fixture conversation material"}, attributed_to=owner,
                 link={"from": instruction, "to": conversation,
                       "relation": "in-conversation"})
    staged = artifacts.stage(corpus.root, b"ERASED-GOVERNS-SECRET in a file", "text/plain")
    posted, _ = posting.post(cv, corpus, conversation, {"author": owner, "parts": [
        {"type": "text", "text": "ERASED-GOVERNS-SECRET said with a file"},
        {"type": "file", "ref": staged["staged"], "alt": "ERASED-GOVERNS-SECRET.txt",
         "media_type": "text/plain"}]}, written_by=lambda: None)
    post = posted.get("turn") or posted.get("id")
    admission = next(p["ref"] for p in corpus.read([post])[0]["body"]["parts"]
                     if p.get("type") == "file")
    cv.change_conversation_state(conversation, "trash", by=owner)
    impact = erasure.impact(cv, conversation)
    erasure.delete(cv, conversation, by=owner, token=impact["token"])
    print(json.dumps({"conversation": conversation, "instruction": instruction,
                      "owner": owner, "post": post, "admission": admission,
                      "digest": staged["digest"]}))


def wire_erasure(brain, conversation, instruction, owner, post, admission, digest):
    path = f"/api/conversations/{conversation}/governs"
    state = _state(brain)
    answer = _api(state, path, "")
    assert "ERASED-GOVERNS-SECRET" not in answer.get("body", ""), answer
    cases = [
        ("record-entry", f"/api/entries/{instruction}", ""),
        ("record-entry-activities", f"/api/entries/{instruction}/activities", ""),
        ("record-provenance", "/api/provenance", f"entry={instruction}"),
        ("record-neighborhood", "/api/neighborhood", f"entry={instruction}"),
        ("record-operational", "/api/operational",
         f"conversation={urllib.parse.quote(conversation)}"),
        ("record-who", f"/api/who/{owner}", ""),
    ]
    for gone in (admission, post):
        cases += [("record-entry", f"/api/entries/{gone}", ""),
                  ("record-entry-activities", f"/api/entries/{gone}/activities", ""),
                  ("record-provenance", "/api/provenance", f"entry={gone}"),
                  ("record-neighborhood", "/api/neighborhood", f"entry={gone}")]
    cases += [("ladder-resolve", "/api/ladder/resolve", query) for query in (
        f"ref={admission}", f"ref={admission}%40{digest[:12]}%5B0%3A1%5D", f"ref={post}",
        f"ref={instruction}", f"ref={conversation}", f"conversation={conversation}&number=1")]
    erased = []
    for route, case_path, query in cases:
        case = {"route": route, "path": case_path, "query": query,
                **_api(state, case_path, query)}
        assert "ERASED-GOVERNS-SECRET" not in case.get("body", ""), case
        erased.append(case)
    print(json.dumps({"path": path, **answer, "erased": erased}))


if __name__ == "__main__":
    command, brain = sys.argv[1], sys.argv[2]
    if command == "change":
        change(brain)
    elif command == "wire":
        wire(brain)
    elif command == "real":
        real(brain)
    elif command == "grow-unrelated":
        grow_unrelated(brain, int(sys.argv[3]))
    elif command == "seed-erasure":
        seed_erasure(brain)
    elif command == "wire-erasure":
        wire_erasure(brain, *sys.argv[3:9])
    else:
        raise SystemExit(f"no command {command}")
