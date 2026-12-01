"""Python's side of `tests/recall_ranking.rs`: what worker `recall` answers.

    recall_side.py seed <brain>        seed one Brain and print every case with Python's answer
    recall_side.py grow <brain> <n>    n unrelated Conversations of Turns that say the same words

The Brain holds every shape the knowledge channel and its trailers read: more matches than either
bound, lengths on both sides of the median and the length floor, words that are substrings of one
another, standing, recorded, superseded and deleted material, the words of acts, neighbourhoods,
challenges (open, withdrawn, set aside, and written the old way), outcomes, artifact bases, odd
text the index can't judge, and a few hundred drawn statements whose ranks tie and differ.
Nothing is written after the cases are read.
"""

from __future__ import annotations

import json
import random
import sqlite3
import sys
import time

from mentis import artifacts, worker
from mentis.api import brain as api_brain, create_corpus, open_corpus
from mentis.bootstrap import baseline
from mentis.conversation import erasure, knowledge, ladder_writes, text, versions
from mentis.core.context_cache import cache_for
from mentis.spine import held

#: Words that are substrings of one another, so a posting list is not a word list.
WORDS = ("check", "checkpoint", "point", "wal", "walrus", "log", "logger", "logging", "sync",
         "async", "lease", "release", "front", "frontier", "drain", "retry", "grant", "grants",
         "queue", "budget", "cache", "index", "indexes", "reader", "writer", "thread", "agent",
         "token", "tokens", "replay")
FILLER = ("the and with from into when that this which would after before because while "
          "observed measured held kept ran said found made took gave moved needs").split()
ASKS = 140


def _ask(surface, cases, name, args):
    # EVERY QUESTION COMPOSED AFRESH. Python's cache keys a Persona by the entry it resolves to,
    # so a question by a superseded id would be answered to the next one by its successor, still
    # saying it was named by the old one: a defect of that cache, which Rust does not copy.
    cache_for(surface.corpus).clear()
    got = worker._result(surface, "recall", dict(args), participant=None, grant={},
                         scope="brain")
    # The cache is Python's own: an answer asked twice says it was held.
    if "cache" in got:
        got = {**got, "cache": {"hit": False, "coalesced": False}}
    cases.append({"name": name, "args": args, "body": json.dumps(got, default=str)})


def seed(root):
    rng = random.Random(20261201)
    corpus = create_corpus(root)
    cv = api_brain(corpus).conversations
    cv.create_participant("@brian", about="the owner")
    baseline.install(corpus, "@brian")
    owner = next(p["id"] for p in cv.all_participants()
                 if cv.alias(p["id"]).lstrip("@") == "brian")
    agent = cv.create_participant("@Ada")
    sup = corpus.superseding_relation()

    def conversation(name):
        c = cv.open_conversation(name, about="", attributed_to=owner)
        for p in (owner, agent):
            cv.join(p, c, attributed_to=owner)
        return c

    def say(c, by, words):
        return cv.say(c, by, [text(words)], written_by=by)

    def adopt(kind, body, **kw):
        return corpus.create_and_establish(kind=kind, body=body, attributed_to=owner, **kw)

    def keep(kind, body, **kw):
        return corpus.write(kind=kind, body=body, attributed_to=agent, **kw)

    def record(kind, words, *, by=agent, **kw):
        body = words if isinstance(words, dict) else {"text": words}
        return ladder_writes.record(cv, kind=kind, body=body, by=by, **kw)["entry"]

    def link(source, target, relation, body=None, by=owner):
        return corpus.write(body=body or {}, attributed_to=by,
                            link={"from": source, "to": target, "relation": relation})

    def supersede(new, old):
        link(new, old, sup, {"reason": "replaced"})

    home = conversation("Recall home")
    quiet = conversation("Quiet one")
    renamed = conversation("Before the rename")
    cv.rename_conversation(renamed, "After the rename", by=owner)
    # as many Conversations as a whole-Brain answer names, so history added later changes none
    for n in range(10):
        conversation(f"Another {n}")
    posts = [say(home, owner, f"Post number {n} of the home Conversation.") for n in range(7)]
    say(quiet, owner, "Only post here.")

    # -- more adopted matches than the bound, short and long -------------------------------------
    for n, size in enumerate((0, 1, 2, 5, 30, 120, 400, 0)):
        filler = " ".join(rng.choice(FILLER) for _ in range(size))
        adopt("lesson", {"text": f"A zebrafish pipeline stalls on its {n}th stage. {filler}"})
    adopt("lesson", {"text": "The zebrafish tank is cold.", "limits": "Only the pipeline tank."})
    adopt("lesson", {"text": "Pipeline.", "limits": "   "})
    # three incidental words in a very long log: below the length floor
    long_log = " ".join(rng.choice(FILLER) for _ in range(1500))
    adopt("note", {"text": f"zebrafish budget {long_log} items"})
    adopt("note", {"text": f"zebrafish {long_log}"})
    # -- more recorded matches than the bound ----------------------------------------------------
    recorded = [record("lesson" if n in (1, 2) else "finding",
                       f"A quokka census counted {n} on the island.",
                       basis=[posts[n % 7]],
                       context={"conversation": home, "turn": posts[n % 7],
                                "execution": f"opr-census-{n}", "runtime": "codex"})
                for n in range(9)]
    for n, result in enumerate(("worked", "failed", "inconclusive", "partial", "3", "worked")):
        record("outcome", {"text": f"census trial {n}", "result": result, "attempted": n % 2 == 0},
               outcome_of=recorded[8], in_context=home)
    # outcomes no door checked: no result, and one that isn't words
    for n, body in enumerate(({"text": "census bare"}, {"text": "census odd", "result": 3})):
        entry = keep("outcome", body)
        link(entry, recorded[1], "outcome-of")
    ladder_writes.request(cv, by=owner, because="review it", entry=recorded[1],
                          context={"conversation": home})
    ladder_writes.request(cv, by=owner, because="review it too", entry=recorded[2],
                          context={"conversation": home})
    ladder_writes.owner_act(cv, recorded[2], "decline", {"because": "not our position"},
                            by=owner)
    # a decline that names no request, and an empty one
    wished = record("lesson", "A quokka census wish.", basis=[posts[0]])
    asking = keep("note", {"text": "please adopt"})
    link(asking, wished, "proposes", by=agent)
    link(keep("note", {"text": "no"}), wished, "declines", {"request": ""})

    # -- challenges ------------------------------------------------------------------------------
    disputed = adopt("lesson", {"text": "A narwhal tusk is a tooth."})
    ladder_writes.challenge(cv, target=disputed, because="it may be a horn",
                            evidence=[posts[1], posts[1], posts[2]], by=agent)
    back = ladder_writes.challenge(cv, target=disputed, because="withdrawn soon",
                                   evidence=[posts[1]], by=agent)["disputed"]
    ladder_writes.withdraw(cv, target=disputed, dispute=back, because="resolved", by=agent)
    aside = ladder_writes.challenge(cv, target=disputed, because="set aside soon",
                                    evidence=[posts[3]], by=agent)["disputed"]
    link(keep("note", {"text": "answered"}), disputed, "supports",
         {"sets_aside": aside, "reason": "answered"})
    # the old way: the objection supports what it cites
    objection = keep("note", {"text": "narwhal objection the old way"})
    link(objection, disputed, "disputes", {"reason": "old reason"}, by=agent)
    link(objection, posts[4], "supports", {}, by=agent)
    link(objection, posts[5], "supports", {"reason": "old reason"}, by=agent)
    link(objection, posts[6], "supports", {"reason": "another reason"}, by=agent)
    link(objection, posts[0], "supports", {}, by=owner)
    wordless = keep("note", {})
    link(wordless, disputed, "disputes", {"reason": "only the reason says it"}, by=owner)
    silent = keep("note", {})
    link(silent, disputed, "disputes", {}, by=owner)

    # -- supports, basis, why it holds ------------------------------------------------------------
    narwhal_rule = cv.instruct_conversation(home, "Measure the tusk twice.",
                                            about="narwhal work", attributed_to=owner)
    ladder_writes.edge(corpus, narwhal_rule, posts[1], "extracted-from", by=owner)
    ladder_writes.edge(corpus, narwhal_rule, disputed, "derived-from", by=owner)
    link(disputed, narwhal_rule, "supports", {"reason": "supports it"})
    link(objection, narwhal_rule, "supports", {}, by=agent)
    link(objection, narwhal_rule, "disputes", {}, by=agent)
    record("outcome", {"text": "it worked", "result": "worked", "attempted": True}, outcome_of=narwhal_rule,
           in_context=home)
    adopt_outcome = record("outcome", {"text": "narwhal outcome kept", "result": "worked", "attempted": True},
                           outcome_of=disputed, in_context=home)
    dead_outcome = record("outcome", {"text": "narwhal outcome replaced", "result": "failed", "attempted": True},
                          outcome_of=disputed, in_context=home)
    supersede(keep("outcome", {"text": "narwhal outcome newer"}), dead_outcome)

    # -- neighbourhoods ---------------------------------------------------------------------------
    parent = adopt("problem", {"text": "The okapi enclosure floods."})
    child = record("lesson", "Raise the floor.", basis=[parent])
    record("outcome", {"text": "It stayed dry.", "result": "worked", "attempted": True},
           outcome_of=child, in_context=home)
    record("outcome", {"text": "okapi directly related", "result": "worked", "attempted": True},
           outcome_of=child, in_context=home)
    gone = record("lesson", "A dropped idea.", basis=[parent])
    supersede(keep("lesson", {"text": "A newer idea."}), gone)
    deleted = record("lesson", "A deleted idea.", basis=[parent])
    versions.delete(cv, deleted, by=owner, because="mistaken")
    standing_child = adopt("lesson", {"text": "An adopted idea."})
    link(standing_child, parent, "derived-from")
    wording = record("lesson", "A conclusion that is also an act's words.", basis=[parent])
    link(wording, disputed, "disputes", {}, by=agent)
    link(keep("rule", {"text": "Not knowledge.", "about": ""}), parent, "derived-from")
    link(keep("lesson", {"text": "   "}), parent, "derived-from")
    recorded_parent = record("problem", "The okapi gate sticks.", basis=[posts[0]])
    record("lesson", "Oil the hinge.", basis=[recorded_parent])
    for n in range(8):
        record("lesson", f"Hinge attempt {n}.", basis=[recorded_parent])
    # matched words of acts, and matched material that is superseded or deleted
    act = keep("note", {"text": "The okapi gate objection."})
    link(act, parent, "disputes", {}, by=agent)
    established_act = adopt("note", {"text": "The okapi gate request."})
    link(established_act, recorded_parent, "proposes")
    old = record("finding", "The okapi gate was green.", basis=[posts[0]])
    supersede(keep("finding", {"text": "The gate was repainted."}), old)
    dropped = record("finding", "The okapi gate was blue.", basis=[posts[0]])
    versions.delete(cv, dropped, by=owner, because="wrong")

    # -- artifact bases ----------------------------------------------------------------------------
    def hold(data, name, media="text/plain"):
        return artifacts.hold(corpus, cv, data, act=artifacts.SUBMITTED, actor=owner,
                              source=f"submission:{owner}", door="human-ingress",
                              conversation=home, claimed_name=name,
                              claimed_media_type=media)["admission"]

    words = "  Gharial notes: the bank is sandy and warm. ".encode() + b"x" * 600
    plain = hold(words, "gharial.md")
    raw = hold(b"\xff\xfe\x00 gharial bytes", "gharial.bin", "application/octet-stream")
    missing = hold(b"gharial missing bytes", "missing.txt")
    purged = hold(b"gharial purged bytes", "purged.txt")
    split = hold("é gharial".encode(), "split.txt")
    gharial = record("finding", "The gharial bank is warm.", basis=[posts[0]])
    for ref, cite in ((plain, f"{plain}[0:30]"), (plain, f"{plain}[2:900]"), (plain, "no range"),
                      (raw, f"{raw}[0:5]"), (missing, f"{missing}[0:7]"),
                      (purged, f"{purged}[0:7]"), (split, f"{split}[1:6]"),
                      (plain, f"{plain}[900:950]"), (plain, f"{plain}[30:10]"), (raw, None)):
        link(gharial, ref, "derived-from", {} if cite is None else {"cite": cite})
    link(gharial, "adm-000000000000", "extracted-from", {})
    link(gharial, posts[2], "extracted-from", {"cite": "second paragraph"})
    link(gharial, narwhal_rule, "derived-from", {})
    artifacts.purge(corpus, cv, purged, by=owner, because="test")
    path = held.path(corpus.root, held.digest_of(corpus.read([missing])[0]["body"]["locator"]))
    path.unlink()

    # -- what was learned in a Conversation since permanently deleted --------------------------------
    doomed = conversation("Dugong talk, later deleted")
    said = [say(doomed, owner, f"The dugong meadow is thinning, note {n}.") for n in range(3)]
    context = {"conversation": doomed, "turn": said[0], "execution": "opr-dugong",
               "runtime": "claude"}
    learned = record("finding", "The dugong meadow thins in warm water.", basis=[said[0], said[1]],
                     context=context)
    kept_rule = cv.instruct_conversation(home, "Survey the dugong meadow monthly.",
                                         about="dugong", attributed_to=owner)
    ladder_writes.edge(corpus, kept_rule, said[2], "extracted-from", by=owner,
                       body={"cite": "the third note"})
    ladder_writes.challenge(cv, target=learned, because="only one season was seen",
                            evidence=[said[2]], by=agent)
    cv.change_conversation_state(doomed, "trash", by=owner)
    erasure.delete(cv, doomed, by=owner, token=erasure.impact(cv, doomed)["token"])

    # -- text SQL and Python read differently -------------------------------------------------------
    adopt("note", {"text": "AXOLOTL KELVIN reading, İSTANBUL axolotl"})
    adopt("note", {"text": "  "})
    adopt("note", {"text": "axolotl with a nul \u0000 inside"})
    adopt("lesson", {"text": "axolotl \U0001f600 café ÉTÉ", "limits": "İ"})
    adopt("lesson", {"text": "axolotl odd limits", "limits": 5})
    adopt("note", {"text": 5})

    # -- drawn statements -----------------------------------------------------------------------------
    drawn = []
    for n in range(260):
        said = [rng.choice(WORDS) for _ in range(rng.choice((1, 2, 2, 3, 4, 6, 9)))]
        said += [rng.choice(FILLER) for _ in range(rng.choice((0, 3, 8, 8, 20, 90, 250, 900)))]
        rng.shuffle(said)
        body = {"text": " ".join(said)}
        kind = rng.choice(("lesson", "finding", "finding", "note", "problem", "outcome",
                           "hypothesis", "rule"))
        if kind == "lesson" and rng.random() < 0.3:
            body["limits"] = " ".join(rng.choice(WORDS + tuple(FILLER)) for _ in range(5))
        if kind == "rule":
            body["about"] = "drawn"
        draw = rng.random()
        entry = adopt(kind, body) if draw < 0.3 else keep(kind, body)
        drawn.append(entry)
        if n > 20 and rng.random() < 0.15:
            link(entry, rng.choice(drawn[:-1]), rng.choice(("derived-from", "outcome-of")))
        if rng.random() < 0.06:
            supersede(entry, rng.choice(drawn[:-1] or [entry]))
        if rng.random() < 0.04:
            link(entry, rng.choice(drawn), rng.choice(("proposes", "declines", "disputes")))

    # -- guidance and Personas --------------------------------------------------------------------------
    adopt("workflow", {"name": "Zebrafish flow", "about": "when a zebrafish pipeline stalls",
                       "text": "Follow it."})
    adopt("discipline", {"name": "Census care", "about": "any quokka census", "text": "Count."})
    keep("discipline", {"name": "Unadopted", "about": "zebrafish pipeline", "text": "No."})
    worn = adopt("persona", {"name": "Keeper", "about": "keeps", "behaviour": "Keep things."})
    older = adopt("persona", {"name": "Old keeper", "about": "kept", "behaviour": "Kept."})
    newer = adopt("persona", {"name": "New keeper", "about": "keeps", "behaviour": "Keep anew."})
    supersede(newer, older)
    candidate = keep("persona", {"name": "Candidate", "about": "", "behaviour": "Not yet."})
    twin = [adopt("persona", {"name": "Twin", "about": "", "behaviour": str(n)}) for n in range(2)]
    carried = adopt("rule", {"text": "The keeper counts the quokka.", "about": "keeping"})
    cv.place(carried, worn, by=owner, because="carried")

    # -- what is asked ----------------------------------------------------------------------------------
    surface = worker.Surface(root, corpus=corpus)
    cases = []
    questions = (
        "zebrafish pipeline", "Why does the zebrafish pipeline stall?", "zebrafish budget items",
        "quokka census", "census trial", "narwhal tusk", "How long is a narwhal tusk?",
        "okapi gate", "okapi enclosure floods", "okapi", "gharial bank", "gharial",
        "axolotl", "axolotl kelvin istanbul stanbul", "axolotl nul inside", "the and with",
        "", "   ", "xy ab", "xylophone quartet", "check", "checkpoint wal logger",
        "dugong meadow", "dugong survey",
    )
    for n, question in enumerate(questions):
        for place in (home, None):
            _ask(surface, cases, f"written {n} {'home' if place else 'brain'}",
                 {"work": question, "conversation": place})
    for n in range(ASKS):
        said = [rng.choice(WORDS) for _ in range(rng.choice((1, 1, 2, 3, 4, 7, 12)))]
        said += [rng.choice(FILLER) for _ in range(rng.choice((0, 0, 2, 6)))]
        rng.shuffle(said)
        args = {"work": " ".join(said),
                "conversation": rng.choice((home, home, quiet, renamed, None))}
        if rng.random() < 0.25:
            args["full"] = True
        if rng.random() < 0.25:
            args["limit"] = rng.choice((1, 2, 3, "4", 100))
        _ask(surface, cases, f"drawn {n}", args)
    work = "quokka census"
    for n, persona in enumerate((worn, "Keeper", " Keeper ", older, "Old keeper", newer,
                                 "New keeper", candidate, "Candidate", "Twin", "Nobody", "   ",
                                 twin[0], disputed, home, "ent-000000000000", narwhal_rule)):
        for place in (home, None):
            _ask(surface, cases, f"persona {n} {'home' if place else 'brain'}",
                 {"work": work, "conversation": place, "persona": persona})
    for n, args in enumerate((
            {"work": work, "conversation": "ent-000000000000"},
            {"work": work, "conversation": posts[0]},
            {"work": work, "conversation": "   "},
            {"work": work, "conversation": ""},
            {"work": work, "conversation": 5},
            {"work": work, "conversation": f"  {home} "},
            {"work": work, "conversation": home, "persona": ""},
            {"work": work, "conversation": home, "limit": 0},
            {"work": work, "conversation": "nowhere", "limit": 0},
            {"work": work, "conversation": home, "limit": "none"},
            {"work": work, "conversation": home, "limit": 1.9},
            {"work": work, "conversation": home, "full": 1},
            {"work": work, "conversation": home, "full": ""},
            {"work": work, "limit": 1, "persona": "Nobody"},
    )):
        _ask(surface, cases, f"arguments {n}", args)
    # `knowledge.considered`, which learning reads: every standing match, unbounded, in order
    asked = list(questions) + [" ".join(rng.choice(WORDS) for _ in range(rng.choice((1, 3, 6))))
                               for _ in range(40)]
    found = {q: [row["entry"] for row in knowledge.considered(corpus, q)] for q in asked}
    corpus.close()
    print(json.dumps({"cases": cases, "home": home, "considered": found}))


def grow(root, count):
    """`count` Conversations whose Turns say the asked words: history no statement is part of."""
    corpus = open_corpus(root)
    cv = api_brain(corpus).conversations
    owner = next(p["id"] for p in cv.all_participants()
                 if cv.alias(p["id"]).lstrip("@") == "brian")
    for n in range(int(count)):
        c = cv.open_conversation(f"Unrelated {n}", about="", attributed_to=owner)
        cv.join(owner, c, attributed_to=owner)
        cv.say(c, owner, [text("zebrafish pipeline quokka census narwhal tusk okapi gate "
                               + " ".join(WORDS))], written_by=owner)
    corpus.close()
    print(json.dumps({"grown": int(count)}))


def sample(root, count="30"):
    """What a migrated COPY of a real Brain answers: questions made of the words its own posts
    and statements say, at its busiest Conversations and at none, as each of its standing
    Personas; with how long Python took."""
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    pick = random.Random(7)
    db = sqlite3.connect(f"file:{root}/corpus.db?mode=ro", uri=True)
    homes = [r[0] for r in db.execute(
        "SELECT l.link_to FROM entry l WHERE l.link_relation = 'in-conversation' "
        "GROUP BY l.link_to ORDER BY COUNT(*) DESC LIMIT 40")]
    said = [r[0] for r in db.execute(
        "SELECT json_extract(body, '$.text') FROM entry WHERE family = 'entry' "
        "AND link_relation IS NULL AND json_valid(body) "
        "AND json_type(body, '$.text') = 'text' ORDER BY seq")]
    said += [r[0] for r in db.execute(
        "SELECT json_extract(body, '$.parts[0].text') FROM entry "
        "WHERE def_name = 'contribution' AND family = 'entry' AND link_relation IS NULL "
        "AND json_valid(body) AND json_type(body, '$.parts[0].text') = 'text' "
        "ORDER BY seq DESC LIMIT 600")]
    personas = [r[0] for r in db.execute(
        "SELECT id FROM entry WHERE def_name = 'persona' AND family = 'entry' "
        "AND link_relation IS NULL")]
    db.close()
    personas = [p for p in personas if corpus.stands(p)["stands"]]
    cases = []
    for n in range(int(count)):
        words = pick.choice(said).split()
        size = pick.choice((3, 6, 12, 40, 120))
        at = pick.randrange(max(1, len(words) - size))
        args = {"work": " ".join(words[at:at + size]) or "release",
                "conversation": None if n % 10 == 9 else pick.choice(homes)}
        if n % 7 == 3 and personas:
            args["persona"] = pick.choice(personas)
        if n % 11 == 5:
            args["full"] = True
        started = time.perf_counter()
        try:
            _ask(surface, cases, f"sample {n}", args)
        except Exception as exc:                          # noqa: BLE001
            cases.append({"name": f"sample {n}", "args": args,
                          "raises": f"{type(exc).__name__}: {exc}"})
        cases[-1]["py_ms"] = (time.perf_counter() - started) * 1e3
    corpus.close()
    print(json.dumps({"cases": cases}))


if __name__ == "__main__":
    what, *rest = sys.argv[1:]
    {"seed": seed, "grow": grow, "sample": sample}[what](*rest[:2])
