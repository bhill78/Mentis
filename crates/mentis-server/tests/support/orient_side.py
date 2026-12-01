"""Python's side of the whole-Brain `orient` parity test (`tests/orient_whole.rs`).

    orient_side.py seed <brain>          a new Brain holding every shape the listing, the governance
                                         and the Kinds answer differently, and its ids
    orient_side.py answer <brain> <grant-json> <args-json>
                                         `/api/worker`'s `orient` for that grant, as the route says it
    orient_side.py grow <brain> <n>      n more Conversations of five Turns
"""

import json
import sys

from mentis import worker
from mentis.api import brain as open_brain, create_corpus, open_corpus
from mentis.conversation import erasure, versions


def text(words):
    return [{"type": "text", "text": words}]


def seed(root):
    corpus = create_corpus(root)
    cv = open_brain(corpus).conversations
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    renamed = cv.create_participant("@Before", about="renamed later")
    cv.rename_participant(renamed, "@After", by=owner, because="a better name")

    def opened(name, about=""):
        c = cv.open_conversation(name, about=about, attributed_to=owner)
        cv.join(owner, c, attributed_to=owner)
        return c

    first = opened("First name", "what it was for")
    cv.rename_conversation(first, "Second name — é \U0001f600", by=owner, because="renamed")
    turns = opened("With Turns", "edited, deleted and linked")
    cv.say(turns, owner, text("one"))
    edited = cv.say(turns, owner, text("two"))
    versions.edit(cv, edited, by=owner, text="two, as it now reads")
    gone = cv.say(turns, owner, text("three"))
    versions.delete(cv, gone, by=owner, because="taken back")
    empty = opened("Empty")
    cv.link_into(edited, empty, by=owner)
    deleted = opened("Deleted for good")
    cv.say(deleted, owner, text("to be erased"))
    cv.change_conversation_state(deleted, "trash", by=owner, because="done with it")
    erasure.delete(cv, deleted, by=owner, token=erasure.impact(cv, deleted)["token"])
    trashed = opened("Only in Trash")
    cv.change_conversation_state(trashed, "trash", by=owner, because="for now")

    # -- what governs the whole Brain ------------------------------------------------------------
    def rule(words, kind="rule"):
        return corpus.create_and_establish(kind=kind, body={"text": words}, attributed_to=owner)

    def everywhere(entry, **kw):
        cv.place(entry, whole_brain=True, by=owner, because="applies everywhere", **kw)
        return entry

    long = everywhere(rule("\n\n   " + "a long first line é " * 12 + "\nsecond line"))
    everywhere(rule("\x1c  a first line Python strips  \x1f\nand a second"))
    formed = everywhere(corpus.create_and_establish(
        kind="discipline",
        body={"name": "  The discipline ", "about": "when parity matters",
              "text": "Compare exact bytes.", "limits": "none"},
        attributed_to=owner))
    untitled = everywhere(corpus.create_and_establish(
        kind="discipline", body={"name": "  ", "about": "", "text": "Words with no title."},
        attributed_to=owner))
    corpus.define_kind(
        "switch", fields=["on", "count"], properties={"knowing": "how", "standing_apt": True},
        attributed_to=owner)
    switched = everywhere(corpus.create_and_establish(
        kind="switch", body={"on": False, "count": 0}, attributed_to=owner))
    # The placing door refuses material that does not stand; a record may still hold such a link.
    proposed = corpus.write(kind="rule", body={"text": "Proposed and never established."},
                            attributed_to=agent)
    corpus.write(body={"reason": "linked, never established"}, attributed_to=owner,
                 link={"from": proposed, "to": cv.whole_brain(), "relation": "scoped-to"})
    superseded = everywhere(rule("The old wording."))
    successor = rule("The new wording.")
    corpus.write(body={"reason": "reworded"}, attributed_to=owner,
                 link={"from": successor, "to": superseded,
                       "relation": corpus.superseding_relation()})
    ended = everywhere(rule("Placed, then taken off the whole Brain."))
    cv.end_placement(ended, cv.whole_brain(), by=owner, because="no longer everywhere")
    lesson = corpus.create_and_establish(kind="lesson", body={"text": "Knowledge, not governance."},
                                         attributed_to=owner)
    corpus.write(body={"reason": "linked, though it governs nothing"}, attributed_to=owner,
                 link={"from": lesson, "to": cv.whole_brain(), "relation": "scoped-to"})
    everywhere(successor)
    again = everywhere(rule("Placed twice."))
    everywhere(again)
    here = rule("Only in one Conversation.")
    cv.place(here, turns, by=owner, because="local")
    print(json.dumps({"owner": owner, "agent": agent, "turns": turns, "long": long,
                      "formed": formed, "untitled": untitled, "switched": switched}))
    corpus.close()


def answer(root, grant, args):
    grant, args = json.loads(grant), json.loads(args)
    corpus = open_corpus(root, access="write")
    surface = worker.Surface(root, corpus=corpus)
    allowed = worker.permitted(grant.get("scope"), grant.get("operations"))
    surface.permits = allowed
    value = worker._result(surface, "orient", args, participant=grant.get("participant"),
                           grant=grant, scope=None)
    print(json.dumps(worker.session_orient(grant, value), default=str))
    corpus.close()


def grow(root, count):
    corpus = open_corpus(root, access="write")
    cv = open_brain(corpus).conversations
    owner = cv.resolve_participant("@Owner")
    for at in range(int(count)):
        c = cv.open_conversation(f"Grown {at}", attributed_to=owner)
        for turn in range(5):
            cv.say(c, owner, text(f"grown {at} {turn}"))
    print("{}")
    corpus.close()


if __name__ == "__main__":
    what, *rest = sys.argv[1:]
    {"seed": seed, "answer": answer, "grow": grow}[what](*rest)
