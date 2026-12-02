"""Python's side of `tests/fluid_commands.rs`: Fluid's post commands (`mentis.fluid.commands`).

    python fluid_commands_side.py seed <brain dir>
    python fluid_commands_side.py run <brain dir> <steps.json>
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
    seam._new_id = lambda prefix: ids.pop(0)  # noqa: E731
    seam._now = lambda: at  # noqa: E731


def _managed(corpus, cv, owner, agent, root, mode):
    """One Conversation holding one owner Turn with a frozen, accepted managed context."""
    import json as _json
    from pathlib import Path
    from mentis.conversation import text
    from mentis.fluid import message_context as M
    from mentis.fluid.inspect import brain_key
    from mentis.magnet import snapshot as S

    magnet = "mag-a1c7e2f09b3d4e68"
    fixture = (Path(__file__).parents[4] / "tests" / "fixtures" / "magnet-conformance"
               / "activation" / "artifacts" / "complete.bin")
    definition_file = Path(root) / "presentation" / "magnets" / f"{magnet}.json"
    definition_file.parent.mkdir(parents=True, exist_ok=True)
    definition_file.write_text(_json.loads(fixture.read_bytes())["definition"]["raw"], encoding="utf-8")
    definition = S.take(corpus.root, magnet)
    configuration = _json.loads(definition.canonical)
    conversation = cv.open_conversation(f"Managed {mode}", attributed_to=owner)
    cv.join(owner, conversation, attributed_to=owner)
    cv.join(agent, conversation, attributed_to=owner)
    words = "Use this exact managed request."
    parts = [text(words)]
    turn = cv.say(conversation, owner, parts, addressed_to=[agent], written_by=owner)
    selection = {"version": 1, "mode": "ordinary", "configuration_digest": definition.digest,
                 "perspective": None, "references": []}
    base = {
        "managed_context_version": M.VERSION, "policy": M.POLICY, "policy_version": M.POLICY,
        "brain": brain_key(corpus), "corpus": corpus.corpus_id, "magnet": magnet,
        "brain_instance": brain_key(corpus), "configuration_digest": definition.digest,
        "configuration": configuration, "definition_digest": definition.digest,
        "definition_revision": definition.revision, "definition_file_sha256": definition.file_sha256,
        "conversation": conversation, "selector": selection, "question": None, "references": [],
        "submitted_form": "omitted", "selections": selection, "author": owner,
        "action": "ask-participant", "authored_parts_digest": M.digest(parts),
        "submitted_parts_digest": M.digest(parts), "text_digest": M.text_digest(words),
    }
    context = M.bind(base, turn=turn, conversation=conversation, writer=owner,
                     op=f"managed-{mode}", origin=("magnet", magnet), destination=None,
                     fence=f"opr-managed-{mode}", authored_parts=parts)
    context = _json.loads(_json.dumps(context, ensure_ascii=False))
    cv.record_act(actor=owner, act=M.ROUTED, conversation=conversation, turn=turn,
                  detail={"managed_context_version": M.VERSION, "own": ["magnet", "ent-magnet-mc"],
                          "managed_context": context})
    if mode == "edited":
        from mentis.conversation import versions

        versions.edit(cv, turn, text="changed after the managed snapshot", by=owner)
    return conversation, turn


def seed(root):
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    cv = surface.cv
    owner = cv.create_participant("@brian", about="the owner")
    coach = cv.create_participant("@coach")
    checker = cv.create_participant("@checker")
    builder = cv.create_participant("@builder")

    coach_p = cv.define_persona("Coach", "Work as Coach.")
    cv.designate_persona(coach, coach_p, by=owner)
    cv.declare_runtime_default(builder, "claude", by=owner)

    c1 = cv.open_conversation("Work", attributed_to=owner)
    c2 = cv.open_conversation("Linked", attributed_to=owner)
    c3 = cv.open_conversation("Elsewhere", attributed_to=owner)
    c_trash = cv.open_conversation("Binned", attributed_to=owner)
    c_mag = cv.open_conversation("Claimed", attributed_to=owner)
    for p in (owner, coach, checker, builder):
        cv.join(p, c1, attributed_to=owner)
        cv.join(p, c2, attributed_to=owner)

    for p in (owner, coach):
        cv.join(p, c_mag, attributed_to=owner)
    cv.record_act(actor=owner, act="own-conversation-claimed", conversation=c_mag, detail={"magnet": "mag-1"})
    t1 = cv.open_topic(c1, "Caching", attributed_to=owner)
    t2 = cv.open_topic(c1, "Releases", attributed_to=owner)
    t_other = cv.open_topic(c3, "OtherConvTopic", attributed_to=owner)

    # A Turn with an inline reference and text, for edit & passage anchoring.
    p1 = cv.say(
        c1,
        owner,
        [
            {"type": "text", "text": "Hello "},
            {"type": "topic", "ref": t1, "text": "#Caching"},
            {"type": "text", "text": " world 👍🏽 flag 🇺🇸!"},
        ],
        addressed_to=[coach],
    )
    # A Turn linked into c2, so comments and topics in c2 can be tested.
    p_linked = cv.say(c1, owner, [{"type": "text", "text": "Shared post across conversations"}])
    cv.link_into(p_linked, c2, by=owner)
    t_c2 = cv.open_topic(c2, "InLinked", attributed_to=owner)
    cv.link_into(p_linked, c_mag, by=owner)
    p_mag = cv.say(c_mag, owner, [{"type": "text", "text": "In a Magnet Conversation"}])
    p_mag_c = cv.say(c_mag, coach, [{"type": "text", "text": "A coach says"}])

    # A Turn to be deleted.
    p_del = cv.say(c1, coach, [{"type": "text", "text": "Temporary note to delete"}])

    # A Turn that replies to p1, for address ask-participant `in_reply_to` check.
    p_reply = cv.say(c1, owner, [{"type": "text", "text": "Follow-up turn"}], replies_to=p1)

    # A renamed Conversation's later version.
    renamed_ver = cv.rename_conversation(c3, "Elsewhere Renamed", by=owner)["version"]
    p_trash = cv.say(c_trash, owner, [{"type": "text", "text": "Said before the bin"}])
    cv.change_conversation_state(c_trash, "trash", by=owner)

    # Managed Magnet Turns (frozen contexts), for `address`: one intact, one edited after freezing.
    man = _managed(corpus, cv, owner, builder, root, "intact")
    man_edit = _managed(corpus, cv, owner, builder, root, "edited")

    corpus.close()
    print(
        json.dumps(
            {
                "owner": owner,
                "coach": coach,
                "checker": checker,
                "builder": builder,
                "coach_p": coach_p,
                "c1": c1,
                "c2": c2,
                "c3": c3,
                "c_trash": c_trash,
                "c_mag": c_mag,
                "p_mag": p_mag,
                "p_mag_c": p_mag_c,
                "renamed_ver": renamed_ver,
                "t1": t1,
                "t2": t2,
                "t_c2": t_c2,
                "t_other": t_other,
                "p1": p1,
                "p_linked": p_linked,
                "p_del": p_del,
                "p_reply": p_reply,
                "p_trash": p_trash,
                "c_man": man[0],
                "p_man": man[1],
                "c_man_edit": man_edit[0],
                "p_man_edit": man_edit[1],
            }
        )
    )


class Judge:
    def __init__(self, said):
        self.said = said

    def execution_usable(self, runtime, requires=(), model=None, holds=None, tier=None):
        if runtime in self.said.get("unavailable", ()):
            return f"{runtime} is not available"
        unmet = sorted(set(requires) & set(self.said.get("lacks", {}).get(runtime, ())))
        return f"{runtime} cannot be given work requiring {unmet}" if unmet else None


def _dispatch_command(st, path: str, body: dict):
    rest = path[len("/fluid/api/") :].rstrip("/")
    which = commands.command_of(rest)
    assert which is not None, f"unknown command path: {path}"
    cmd, tid = which
    writer = lambda: "unattributed-local-request"  # noqa: E731
    if cmd == commands.ADDRESS:
        return commands.address_post(st, tid, body)
    if cmd in ("post-topics", "post-unfile", "post-move"):
        return commands.filing(st, tid, cmd[len("post-") :], body)
    return commands._ACTS[cmd](st, tid, body, written_by=writer)


def run(root, steps_file):
    with open(steps_file, encoding="utf-8") as fh:
        steps = json.load(fh)
    corpus = open_corpus(root)
    surface = worker.Surface(root, corpus=corpus)
    out = []
    for s in steps:
        _pin(s["ids"], s["at"])
        st = SimpleNamespace(
            cv=surface.cv,
            corpus=corpus,
            brain=surface.brain,
            path=root,
            agents=Judge(s.get("judge") or {}),
        )
        try:
            status, answer, later = _dispatch_command(st, s["path"], s["body"])
        except ConversationNotWritable:
            out.append({"status": 409})
            continue
        except Exception as exc:  # noqa: BLE001
            refusal = getattr(exc, "refusal", None)
            if isinstance(refusal, dict) and refusal.get("code") in commands.NOT_WRITABLE:
                out.append({"status": 409})
            else:
                out.append(
                    {
                        "status": 400,
                        "body": {"error": str(exc), "kind": type(exc).__name__},
                    }
                )
            continue
        if status == 200:
            answer = {k: answer[k] for k in answer if k != "cursor"}
            out.append(
                {
                    "status": status,
                    "answer": answer,
                    "dispatch": [[kw["expectation"], kw.get("because"), kw.get("work")]
                                 for kw in later],
                }
            )
        else:
            out.append({"status": status, "body": answer})
    print(json.dumps(out))
    corpus.close()


if __name__ == "__main__":
    {
        "seed": lambda: seed(*sys.argv[2:]),
        "run": lambda: run(sys.argv[2], sys.argv[3]),
    }[sys.argv[1]]()
