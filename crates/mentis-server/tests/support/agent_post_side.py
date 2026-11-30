"""Python's side of `tests/agent_post.rs`: the owner's post that asks an agent for work.

    python agent_post_side.py seed <brain dir>               what the posts name; prints the ids
    python agent_post_side.py run <brain dir> <steps.json>   one answer per step

`seed` builds, through Mentis's own writers, every fact `posting.owe` reads: the owner, Participants
with a designated Persona, a review Persona, an intake designation, several designations, one whose
Persona doesn't stand, none; declared runtime defaults and declared runtime-auto; Topics; governing
material that requires a runtime capability; a Magnet's Conversation, one in Trash, a renamed one.

`run` is Fluid's command door (`fluid.commands.write_post`, which is `posting.post` and the answer's
shape), with ids and the clock pinned from the step. A step's `judge` stands in for the agent
service: the runtimes it says can't take work, and the capabilities each one lacks.
"""

from __future__ import annotations

import json
import sys
from types import SimpleNamespace

from mentis import worker
from mentis.api import open_corpus
from mentis.conversation.erasure import ConversationNotWritable
from mentis.fluid import commands
from mentis.spine import seam


def _pin(ids, at):
    ids = list(ids)
    seam._new_id = lambda prefix: ids.pop(0)        # noqa: E731
    seam._now = lambda: at                          # noqa: E731


def seed(root):
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    owner = cv.create_participant("@brian", about="the owner")
    people = {name: cv.create_participant(f"@{name}") for name in (
        "coach", "checker", "builder", "auto", "plain", "intake", "several", "stale", "gem",
        "carried")}

    def persona(name):
        return cv.define_persona(name, f"Work as {name}.")

    coach_p, review_p, intake_p = persona("Coach"), persona("Independent Reviewer"), persona("Intake")
    one_p, two_p, chosen_p = persona("One"), persona("Two"), persona("Chosen")
    cv.designate_persona(people["coach"], coach_p, by=owner)
    cv.designate_persona(people["checker"], review_p, by=owner)
    cv.designate_intake_carrier(people["intake"], intake_p, attributed_to=owner)

    def designation(who, which):
        link = corpus.write(body={"reason": "designated"}, attributed_to=owner,
                            link={"from": who, "to": which, "relation": "designated-as"})
        corpus.establish(link, attributed_to=owner, reason="designated")

    designation(people["several"], one_p)
    designation(people["several"], two_p)
    draft = corpus.write(kind="persona", body={"name": "Draft", "about": "", "behaviour": "x"},
                         attributed_to=owner)
    designation(people["stale"], draft)

    cv.declare_runtime_default(people["builder"], "claude", by=owner)
    cv.declare_runtime_default(people["auto"], None, by=owner)
    cv.declare_runtime_default(people["gem"], "codex", by=owner)
    cv.declare_runtime_default(people["carried"], "claude", by=owner)

    c1 = cv.open_conversation("Work", attributed_to=owner)
    c2 = cv.open_conversation("Binned", attributed_to=owner)
    c3 = cv.open_conversation("Old name", attributed_to=owner)
    c4 = cv.open_conversation("Browser work", attributed_to=owner)
    c5 = cv.open_conversation("A Magnet's", attributed_to=owner)
    c6 = cv.open_conversation("By reference", attributed_to=owner)
    for p in [owner, *people.values()]:
        cv.join(p, c1, attributed_to=owner)
    t1 = cv.open_topic(c1, "Caching", attributed_to=owner)
    t2 = cv.open_topic(c1, "Releases", attributed_to=owner)
    elsewhere = cv.open_topic(c3, "Elsewhere", attributed_to=owner)

    discipline = corpus.create_and_establish(
        kind="discipline",
        body={"name": "Browser checks", "about": "UI work", "text": "Check it in a browser.",
              "requires": ["drive_browser"]},
        attributed_to=owner)
    cv.place(discipline, c4, by=owner, because="applies here", delivery="full")
    cv.place(discipline, c6, by=owner, because="by reference here", delivery="reference")

    # What carrying a Persona requires: a Discipline placed on it.
    carried_p = persona("Carries")
    carried_d = corpus.create_and_establish(
        kind="discipline",
        body={"name": "Live", "about": "live work", "text": "Deliver live.",
              "requires": ["build_ui"]},
        attributed_to=owner)
    cv.place(carried_d, carried_p, by=owner, because="carried")
    cv.designate_persona(people["carried"], carried_p, by=owner)

    cv.record_act(actor=owner, act="own-conversation-claimed", conversation=c5,
                  detail={"magnet": "mag-1"})
    cv.change_conversation_state(c2, "trash", by=owner)
    renamed = cv.rename_conversation(c3, "New name", by=owner)["version"]
    cv.say(c1, owner, [{"type": "text", "text": "an earlier post"}])
    corpus.close()
    print(json.dumps({"owner": owner, **people, "coach_p": coach_p, "review_p": review_p,
                      "chosen_p": chosen_p, "c1": c1, "c2": c2, "c3": c3, "c4": c4, "c5": c5,
                      "c6": c6, "t1": t1, "t2": t2, "elsewhere": elsewhere, "renamed": renamed,
                      "discipline": discipline}))


class Judge:
    """`execution_usable`, as the catalogue the step describes answers it."""

    def __init__(self, said):
        self.said = said

    def execution_usable(self, runtime, requires=(), model=None, holds=None, tier=None):
        if runtime in self.said.get("unavailable", ()):
            return f"{runtime} is not available"
        unmet = sorted(set(requires) & set(self.said.get("lacks", {}).get(runtime, ())))
        return f"{runtime} cannot be given work requiring {unmet}" if unmet else None


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    out = []
    for s in steps:
        _pin(s["ids"], s["at"])
        st = SimpleNamespace(cv=surface.cv, corpus=corpus, path=root,
                             agents=Judge(s.get("judge") or {}))
        try:
            status, answer, later = commands.write_post(
                st, s["body"], written_by=lambda: "unattributed-local-request")
        except ConversationNotWritable:
            out.append({"status": 409})
            continue
        if status == 200:
            answer = {k: answer[k] for k in answer if k != "cursor"}
            out.append({"status": status, "answer": answer,
                        "dispatch": [kw["expectation"] for kw in later]})
        else:
            out.append({"status": status, "body": answer})
    print(json.dumps(out))
    corpus.close()


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]),
     "run": lambda: run(sys.argv[2], sys.argv[3])}[sys.argv[1]]()
