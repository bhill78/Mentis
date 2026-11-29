#!/usr/bin/env python3
"""Build one deterministic Perspective record for the Rust read-door acceptance."""
import json
import os
import pathlib
import sys
import time
import uuid

os.environ.setdefault("MENTIS_TEST_OWNER_TOKEN", "perspective-seed")

from mentis import artifacts
from mentis.conversation import text
from mentis.conversation.owner import _owner
from mentis.fluid import commands
from mentis.fluid.inspect import brain_key
from mentis.magnet import perspectives as P
from mentis.magnet import perspectives_evidence as E
from mentis.magnet import perspectives_work as W
from mentis.web import _State, fixture
from tests.test_magnet_activation import World, artifact_of, ask_commit, define_from

root = pathlib.Path(sys.argv[1])
fixture.build(str(root))
credential = root.parent / f"{root.name}.owner-auth.json"
credential.write_text('{"format":1,"install":"native","mode":"trusted-local","sessions":[]}',
                      encoding="utf-8")
activation_world = World(root)
activation_raw = artifact_of(activation_world, op="perspective-seed-batch")
define_from(activation_world, activation_raw)
activated = ask_commit(activation_world, activation_raw)
assert "artifact" in activated.get("body", {}), activated
batch = activated["body"]["artifact"]
activation_world.stop()
state = _State(str(root))
mid = "mag-a1c7e2f09b3d4e68"
artifact = json.loads(pathlib.Path(
    "tests/fixtures/magnet-conformance/activation/artifacts/complete.bin"
).read_text(encoding="utf-8"))
path = root / "presentation" / "magnets" / f"{mid}.json"
path.parent.mkdir(parents=True, exist_ok=True)
definition = json.loads(artifact["definition"]["raw"])
definition["conversation"] = activated["body"]["conversation"]
path.write_text(json.dumps(definition), encoding="utf-8")
brain = brain_key(state.corpus)
by = _owner(state.cv)
mode = sys.argv[2] if len(sys.argv) > 2 else None
if mode == "empty":
    print(json.dumps({"brain": brain, "magnet": mid}, sort_keys=True))
    raise SystemExit(0)


def command(verb, topic, op, **body):
    return P.command(state, mid, topic, verb, {"brain": brain, "op": op, **body},
                     written_by="unattributed-local-request")


standing = command("create", None, "standing-create", name=P.STANDING_NAME,
                   question=P.STANDING_QUESTION, standing=True)
ordinary = command("create", None, "ordinary-create", name="Inquiry",
                   question="What changed?")
command("rename", ordinary["perspective"], "ordinary-rename", name="Changes")
command("selected", None, "ordinary-selected", perspective=ordinary["perspective"])
manifest = P.hold(state, mid, {"format": P.FORMAT, "version": 1, "kind": "manifest",
    "brain": brain, "magnet": mid, "dependencies": [], "originals": [],
    "support": "unsupported"}, by, name="manifest")
records = P.hold(state, mid, {"format": P.FORMAT, "version": 1, "kind": "records",
    "brain": brain, "magnet": mid, "perspective": ordinary["perspective"],
    "dependencies": [], "events": []}, by, name="records")
prepared = P.event(state, mid, ordinary["perspective"], "prepared", {
    "question": ordinary["question"], "manifest": manifest, "records": records,
    "artifacts": [ordinary["question"], manifest, records],
    "closure": {"count": 3, "bytes": (ordinary["question"]["size"] +
        manifest["size"] + records["size"])}, "text": "What changed?"}, by,
    written_by="unattributed-local-request")
intent = prepared["post"]
P.event(state, mid, ordinary["perspective"], "bound",
    {"intent": intent, "request": "opr-request", "post": "ent-request"}, by,
    written_by="unattributed-local-request")
answer = P.hold(state, mid, {"format": P.FORMAT, "version": 1, "kind": "answer",
    "brain": brain, "magnet": mid, "perspective": ordinary["perspective"],
    "intent": intent, "text": "It changed."}, by, name="answer")
P.event(state, mid, ordinary["perspective"], "answered",
    {"intent": intent, "answer": answer, "text": "It changed."}, by,
    written_by="unattributed-local-request")
# A second immutable intent and the actual ordinary request that carries it are left unbound for
# the Rust write-door acceptance.  The request itself is produced by the mature Composer writer,
# so its operation-key, work reach, attachments and attribution are the real record shapes.
bind_prepared = P.event(state, mid, ordinary["perspective"], "prepared", {
    "question": ordinary["question"], "manifest": manifest, "records": records,
    "artifacts": [ordinary["question"], manifest, records],
    "closure": {"count": 3, "bytes": (ordinary["question"]["size"] +
        manifest["size"] + records["size"])}, "text": "What changed?"}, by,
    written_by="unattributed-local-request")
bind_intent = bind_prepared["post"]
agent = state.cv.create_participant("@PerspectiveBind")
declared = (P.hold(state, mid, {"format": P.FORMAT, "version": 1, "kind": "records",
    "brain": brain, "magnet": mid, "perspective": ordinary["perspective"],
    "dependencies": [], "events": []}, by, name="declared")
    if mode == "started" else None)
parts = [{"type": "text", "text": "What changed?"}] + [
    {"type": "file", "ref": item["ref"], "media_type": item["media_type"],
     "alt": "Perspective evidence"}
    for item in (ordinary["question"], manifest, records, *([declared] if declared else []))]
status, sent, _ = commands.write_post(state, {
    "conversation": definition["conversation"], "author": by, "text": "What changed?",
    "parts": parts, "op": "perspective-request:" + bind_intent,
    "action": "ask-participant", "addressed_to": [agent],
    "topics": [ordinary["perspective"]],
    "dispatch": [{"participant": agent, "runtime": "codex", "reach": "work",
                  "work": "What changed?"}]},
    written_by=lambda: "unattributed-local-request", _request=True)
assert status == 200, sent
bind_request = sent["expectations"][0]
started = None
reply = None
if mode in ("started", "continuation"):
    command("bind", ordinary["perspective"], "bind-started", intent=bind_intent,
            request=bind_request)
    execution = "exe-" + uuid.uuid4().hex[:12]
    request_act = state.cv._act(bind_request)
    actual_request = bind_request
    if mode == "continuation":
        actual_request = state.cv.record_act(actor=agent, act="expectation-recorded",
            conversation=request_act["conversation"], turn=request_act["turn"],
            caused_by=bind_request, detail={"reach": "work"})
    run = state.cv.record_act(actor=agent, act="execution-started",
        conversation=request_act["conversation"], turn=request_act["turn"],
        execution=execution, caused_by=actual_request)
    persona = state.cv.define_persona("Perspective fixture", "Do the bounded fixture work.")
    grant = {"expectation": actual_request, "run": run, "delivered": [persona]}
    why = artifacts.available(state.corpus, state.cv, grant)
    state.cv.record_act(actor=agent, act=artifacts.MADE_AVAILABLE,
        conversation=request_act["conversation"], turn=request_act["turn"],
        execution=execution, caused_by=run, about=[row["ref"] for row in why],
        detail={"why": why})
    state.corpus._store.append_delivery({
        "id": "dlv-" + uuid.uuid4().hex[:12], "execution": execution,
        "conversation": request_act["conversation"], "participant": agent,
        "runtime": "codex", "mechanism": "dispatch", "at": time.time(),
        "material": {"text": "fixture"}, "behavioural_sources": [{
            "source_id": persona, "source_kind": "persona", "scope": "invocation:persona",
            "supplied_as": "governance", "for_expectation": actual_request}],
        "operation_ok": True})
    started = {"execution": execution, "run": run, "request": actual_request}
    reply = state.cv.say(request_act["conversation"], agent,
        [text("A provisional answer.")], replies_to=request_act["turn"])
    state.cv.record_act(actor=agent, act="turn-said", conversation=request_act["conversation"],
        turn=reply, execution=execution, caused_by=actual_request,
        detail={"said_span": {"part": 0, "start": 0, "end": len("A provisional answer.")}})
    state.cv.record_act(actor=agent, act="result-returned", conversation=request_act["conversation"],
        turn=request_act["turn"], execution=execution, caused_by=run,
        detail={"reply_turn": reply})
basis = E.summary_basis(state, mid)
P.event(state, mid, standing["perspective"], "answered",
        {"basis": {"summary_context": basis}}, by,
        written_by="unattributed-local-request")
ordinary_id, standing_id = ordinary["perspective"], standing["perspective"]
common = {"magnet": mid, "selected": P.selected(state, mid), "brain": brain,
          "disclosure": P.DISCLOSURE, "grounded_answers": P.GROUNDED_ANSWERS_ENABLED,
          "standing": P.standing(state, mid)}
expected = {
    "listing": P.listing(state, mid, limit="1"),
    "ordinary": {**common, **P.state(state, mid, ordinary_id, detail=True)},
    "standing": {**common, **P.state(state, mid, standing_id, detail=True)},
    "history": P.history(state, mid, ordinary_id, limit="2"),
    "intent": W.intent_read(state, mid, ordinary_id, intent),
}
print(json.dumps({"brain": brain, "magnet": mid,
                  "standing": standing_id, "ordinary": ordinary_id, "intent": intent,
                  "question": ordinary["question"]["ref"],
                  "standing_question": standing["question"]["ref"], "batch": batch["ref"],
                  "bind_intent": bind_intent, "bind_request": bind_request,
                  "started": started, "declared": declared, "reply": reply,
                  "expected": expected}, sort_keys=True))
