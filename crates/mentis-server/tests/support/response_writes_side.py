"""Python oracle for the owner's response-set and interpretation commands."""

from __future__ import annotations

import json
import sys
import urllib.parse
from pathlib import Path
from types import SimpleNamespace

from mentis.api import open_corpus
from mentis.conversation import responses, text, versions
from mentis.fluid import commands
from mentis import fluid
from mentis.spine import seam
from mentis import worker


FORM = ("Fill this in.\n\n```form version=1 name=plan\n"
        "when: text \"When?\" required\n"
        "choice: text \"Choose\"\n```")
FORM2 = ("Fill this in.\n\n```form version=1 name=plan\n"
         "when: text \"When exactly?\" required\n"
         "choice: text \"Choose\"\n"
         "note: text \"Note\"\n```")


def seed(root):
    corpus = open_corpus(root)
    cv = worker.Surface(root, corpus=corpus).cv
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    home = cv.open_conversation("Forms", attributed_to=owner)
    shown = cv.open_conversation("Shown", attributed_to=owner)
    for participant in (owner, agent):
        cv.join(participant, home, attributed_to=owner)
        cv.join(participant, shown, attributed_to=owner)
    post = cv.say(home, agent, [text(FORM)], addressed_to=[owner])
    cv.link_into(post, shown, by=owner)
    deleted_post = cv.say(home, agent, [text(FORM)], addressed_to=[owner])
    deleted_set = responses.open_set(
        cv, deleted_post, block="plan", by=owner, op="seed-deleted-set")["set"]
    versions.delete(cv, deleted_post, by=agent)

    main = responses.open_set(cv, post, block="plan", by=owner, op="seed-main")["set"]
    move = responses.open_set(cv, post, block="plan", mode="each", by=owner,
                              op="seed-move")["set"]
    old = responses.answer(cv, move, field="when", value="tomorrow", by=owner,
                           owner=owner, op="seed-old")["answer"]
    def interpretation(label, proposal, mode="each"):
        sid = responses.open_set(cv, post, block="plan", mode=mode, by=owner,
                                 op=f"seed-{label}-set")["set"]
        words = responses.write_words(cv, sid, text="Tomorrow morning", by=owner,
                                      owner=owner, op=f"seed-{label}-words")["words"]
        iid = responses.interpret(
            cv, sid, words=words,
            passage={"start": 0, "end": 8, "unit": "codepoint",
                     "expected_excerpt": "Tomorrow"},
            proposes=proposal, by=agent,
            op=f"seed-{label}-interpretation")["interpretation"]
        return sid, words, iid

    main, words, interp = interpretation(
        "confirm", {"type": "set-field", "field": "when", "value": "tomorrow"},
        mode="shared")
    change_set, change_words, change_interp = interpretation(
        "change", {"type": "set-field", "field": "choice", "value": "yes"})
    decline_set, decline_words, decline_interp = interpretation(
        "decline", {"type": "set-field", "field": "when", "value": "later"})
    wait = cv.expect(post, of=owner, kind="input", by=agent,
                     detail={"response_set": main})
    held_wait, held_set, held_answer, held_claim = held(cv, owner, agent, home)
    versions.edit(cv, post, text=FORM2, by=agent)
    version = responses.current_version(corpus, post)["id"]
    from mentis.fluid.inspect import brain_key
    fixture = (Path(__file__).parents[4] / "tests" / "fixtures" / "magnet-conformance"
               / "activation" / "artifacts" / "complete.bin")
    magnet = "mag-a1c7e2f09b3d4e68"
    definition = Path(root) / "presentation" / "magnets" / f"{magnet}.json"
    definition.parent.mkdir(parents=True, exist_ok=True)
    definition.write_text(json.loads(fixture.read_bytes())["definition"]["raw"], encoding="utf-8")
    managed_home = cv.open_conversation("Managed forms", attributed_to=owner)
    for participant in (owner, agent):
        cv.join(participant, managed_home, attributed_to=owner)
    cv.record_act(actor=owner, act="own-conversation-claimed", conversation=managed_home,
                  detail={"magnet": magnet})
    managed_post = cv.say(managed_home, agent, [text(FORM)], addressed_to=[owner])
    managed_set = responses.open_set(
        cv, managed_post, block="plan", by=owner, op="seed-managed-set")["set"]
    responses.answer(cv, managed_set, field="choice", value="yes", by=owner,
                     owner=owner, op="seed-managed-answer")
    responses.write_words(cv, managed_set, text="Please use this.", by=owner,
                          owner=owner, op="seed-managed-words")
    # A second Magnet's Conversation: answered with no words of the owner's own, on a post its
    # agent has edited since.
    other = "mag-a1c7e2f09b3d4e69"
    definition.with_name(f"{other}.json").write_text(
        definition.read_text(encoding="utf-8").replace(magnet, other), encoding="utf-8")
    wordless_home = cv.open_conversation("Wordless forms", attributed_to=owner)
    for participant in (owner, agent):
        cv.join(participant, wordless_home, attributed_to=owner)
    cv.record_act(actor=owner, act="own-conversation-claimed", conversation=wordless_home,
                  detail={"magnet": other})
    wordless_post = cv.say(wordless_home, agent, [text(FORM)], addressed_to=[owner])
    wordless_set = responses.open_set(
        cv, wordless_post, block="plan", by=owner, op="seed-wordless-set")["set"]
    responses.answer(cv, wordless_set, field="choice", value="yes", by=owner,
                     owner=owner, op="seed-wordless-answer")
    versions.edit(cv, wordless_post, text=FORM + "\nChanged since.", by=agent)
    serving_brain = brain_key(corpus)
    corpus.close()
    print(json.dumps({"owner": owner, "agent": agent, "home": home, "shown": shown,
                      "post": post, "version": version,
                      "main": main, "move": move, "old": old, "wait": wait,
                      "held_wait": held_wait, "held_set": held_set,
                      "held_answer": held_answer, "held_claim": held_claim,
                      "deleted_set": deleted_set,
                      "words": words, "interpretation": interp,
                      "change_set": change_set, "change_words": change_words,
                      "change_interpretation": change_interp,
                      "decline_set": decline_set, "decline_words": decline_words,
                      "decline_interpretation": decline_interp,
                      "managed_set": managed_set, "wordless_set": wordless_set,
                      "brain": serving_brain}))


def held(cv, owner, agent, home):
    """Work whose claim of met is held by the input it asked for (`completion`,
    rule 2), a second run of it still going, so Ready resumes nothing and only
    reconciles."""
    post = cv.say(home, agent, [text(FORM)], addressed_to=[owner])
    sid = responses.open_set(cv, post, block="plan", by=owner, op="seed-held-set")["set"]
    answer = responses.answer(cv, sid, field="choice", value="yes", by=owner,
                              owner=owner, op="seed-held-answer")["answer"]
    turn = cv.say(home, owner, [text("@Agent plan it")], addressed_to=[agent])
    work = cv.expect(turn, of=agent, kind="result", by=owner)
    run = cv.record_act(actor=agent, act="execution-started", conversation=home,
                        turn=turn, execution="E-held", runtime="codex", caused_by=work)
    wait = cv.expect(post, of=owner, kind="input", by=agent, caused_by=work,
                     detail={"response_set": sid, "block": "plan", "part": 0,
                             "ready_before": []})
    cv.record_act(actor=agent, act="execution-started", conversation=home,
                  turn=turn, execution="E-held-live", runtime="codex", caused_by=work)
    reply = cv.say(home, agent, [text("claimed")], replies_to=turn)
    claim = cv.record_act(
        actor=agent, act="outcome-claimed", conversation=home, turn=reply,
        execution="E-held", runtime="codex", caused_by=work, about=[work],
        because="done",
        detail={"result": "met", "summary": "done", "evidence": [],
                "claimed_by": "E-held", "runtime": "codex", "participant": agent,
                "via": "respond", "reply_turn": reply, "because": "done",
                "result_kind": "done"})
    cv.record_act(actor=agent, act="result-returned", conversation=home, turn=reply,
                  execution="E-held", runtime="codex", caused_by=run)
    cv.record_act(actor="mentis", act="outcome-pending", conversation=home, turn=reply,
                  caused_by=work, about=[work, claim],
                  because="claimed met; pending: input is awaited",
                  detail={"claim": claim, "reasons": [f"input {wait} is awaited"]})
    return wait, sid, answer, claim


def command(st, path, body, brain=None):
    cmd, identity = commands.command_of(path[len("/fluid/api/"):])
    if cmd == "set-send-back":
        return commands.set_send_back(st, identity, body,
                                      written_by=lambda: "unattributed-local-request",
                                      brain=brain)
    return commands._ACTS[cmd](st, identity, body,
                                written_by=lambda: "unattributed-local-request")


def run(root, steps_file):
    from mentis.fluid.inspect import brain_key
    steps = json.load(open(steps_file, encoding="utf-8"))
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    out = []
    for step in steps:
        ids = iter(step["ids"])

        def new_id(_prefix, ids=ids, rewrite=[step.get("rewrite")]):
            # The first id is asked for inside the write: a definition file replaced there
            # was replaced while the boundary was held.
            if rewrite[0]:
                with open(Path(root) / rewrite[0], "ab") as fh:
                    fh.write(b"\n")
                rewrite[0] = None
            return next(ids)

        seam._new_id = new_id
        seam._now = lambda at=step["at"]: at
        st = SimpleNamespace(cv=surface.cv, corpus=corpus, brain=surface.brain,
                             path=root, agents=None)
        named_brain = brain_key(corpus) if step.get("brain") == "$served" else step.get("brain")
        status, answer, later = command(st, step["path"], step["body"], named_brain)
        answer.pop("cursor", None)
        out.append({"status": status, "answer": answer,
                    "dispatch": [[x["expectation"], x.get("because"), x.get("work")]
                                 for x in later]})
    corpus.close()
    print(json.dumps(out))


def read(root, paths_file):
    paths = json.load(open(paths_file, encoding="utf-8"))
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    st = SimpleNamespace(cv=surface.cv, corpus=corpus, brain=surface.brain,
                         path=root, agents=None)
    out = []
    for target in paths:
        parsed = urllib.parse.urlsplit(target)
        query = urllib.parse.parse_qs(parsed.query)
        out.append(fluid.route(st, parsed.path, query))
    corpus.close()
    print(json.dumps(out))


if __name__ == "__main__":
    {"seed": lambda: seed(sys.argv[2]),
     "run": lambda: run(sys.argv[2], sys.argv[3]),
     "read": lambda: read(sys.argv[2], sys.argv[3])}[sys.argv[1]]()
