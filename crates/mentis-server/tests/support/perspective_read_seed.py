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
mode = sys.argv[2] if len(sys.argv) > 2 else None
# "started-object": "started", with the bound request's asking Turn also carrying an `object` part
# naming a held artifact (F2: a reconcile follows it natively, read ahead before the job).
object_mode = mode == "started-object"
if object_mode:
    mode = "started"
fixture.build(str(root))
credential = root.parent / f"{root.name}.owner-auth.json"
credential.write_text('{"format":1,"install":"native","mode":"trusted-local","sessions":[]}',
                      encoding="utf-8")
activation_world = World(root)
activation_raw = artifact_of(activation_world, op="perspective-seed-batch")
define_from(activation_world, activation_raw)
if mode == "content":
    source_conversation = json.loads(activation_raw)["definition"]["value"]["sources"][0]["conversation"]
    activation_world.cv.say(source_conversation, activation_world.who,
        [text("Roman Space Telescope mission dates remain provisional.")])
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
if mode not in ("direct", "content"):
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
object_artifact = None
if object_mode:
    from mentis.fluid import objects as fluid_objects
    object_artifact = artifacts.hold(state.corpus, state.cv, "object evidence é\n".encode(),
        act=artifacts.SUBMITTED, actor=by, source=f"submission:{by}", door="human-ingress",
        conversation=definition["conversation"], claimed_name="object.txt",
        claimed_media_type="text/plain")["admission"]
    attached = state.cv.say(definition["conversation"], by,
                            [artifacts.part(object_artifact, corpus=state.corpus)])
    listed = fluid_objects.post_objects(state.corpus, attached)
    assert listed.get("extracted"), listed
    media = listed["objects"][0]
    parts.append({"type": "object", "ref": attached, "key": media["key"],
                  "exact": media["address"]["exact"], "text": "the attached evidence",
                  "about": {"kind": media.get("kind"), "title": media.get("title"),
                            "home": definition["conversation"], "home_name": listed["home_name"],
                            "number": listed["number"], "by": "@owner"}})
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
summary_started = None
summary_reply = None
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
if mode == "summary":
    summary_prepared = command("prepare", standing["perspective"], "summary-prepare-seed",
        question=standing["question"]["ref"], batches=[batch["ref"]], selections=[])
    summary_agent = state.cv.create_participant("@PerspectiveSummary")
    summary_parts = [{"type": "text", "text": P.STANDING_QUESTION}] + [{
        "type": "file", "ref": item["ref"], "media_type": item["media_type"],
        "alt": "Perspective evidence"} for item in summary_prepared["artifacts"]]
    status, summary_sent, _ = commands.write_post(state, {
        "conversation": definition["conversation"], "author": by, "text": P.STANDING_QUESTION,
        "parts": summary_parts, "op": "perspective-request:" + summary_prepared["intent"],
        "action": "ask-participant", "addressed_to": [summary_agent],
        "topics": [standing["perspective"]],
        "dispatch": [{"participant": summary_agent, "runtime": "codex", "reach": "work",
                      "work": P.STANDING_QUESTION}]},
        written_by=lambda: "unattributed-local-request", _request=True)
    assert status == 200, summary_sent
    summary_request = summary_sent["expectations"][0]
    command("bind", standing["perspective"], "summary-bind-seed",
            intent=summary_prepared["intent"], request=summary_request)
    summary_execution = "exe-" + uuid.uuid4().hex[:12]
    summary_request_act = state.cv._act(summary_request)
    summary_run = state.cv.record_act(actor=summary_agent, act="execution-started",
        conversation=summary_request_act["conversation"], turn=summary_request_act["turn"],
        execution=summary_execution, caused_by=summary_request)
    summary_persona = state.cv.define_persona("Summary fixture", "Synthesize the bounded fixture.")
    summary_grant = {"expectation": summary_request, "run": summary_run,
                     "delivered": [summary_persona]}
    summary_why = artifacts.available(state.corpus, state.cv, summary_grant)
    state.cv.record_act(actor=summary_agent, act=artifacts.MADE_AVAILABLE,
        conversation=summary_request_act["conversation"], turn=summary_request_act["turn"],
        execution=summary_execution, caused_by=summary_run,
        about=[row["ref"] for row in summary_why], detail={"why": summary_why})
    state.corpus._store.append_delivery({
        "id": "dlv-" + uuid.uuid4().hex[:12], "execution": summary_execution,
        "conversation": summary_request_act["conversation"], "participant": summary_agent,
        "runtime": "codex", "mechanism": "dispatch", "at": time.time(),
        "material": {"text": "fixture"}, "behavioural_sources": [{
            "source_id": summary_persona, "source_kind": "persona", "scope": "invocation:persona",
            "supplied_as": "governance", "for_expectation": summary_request}],
        "operation_ok": True})
    summary_words = "# Mission schedule\n\nLaunch plans remain provisional."
    summary_reply = state.cv.say(summary_request_act["conversation"], summary_agent,
        [text(summary_words)], replies_to=summary_request_act["turn"])
    state.cv.record_act(actor=summary_agent, act="turn-said",
        conversation=summary_request_act["conversation"], turn=summary_reply,
        execution=summary_execution, caused_by=summary_request,
        detail={"said_span": {"part": 0, "start": 0, "end": len(summary_words)}})
    state.cv.record_act(actor=summary_agent, act="result-returned",
        conversation=summary_request_act["conversation"], turn=summary_request_act["turn"],
        execution=summary_execution, caused_by=summary_run, detail={"reply_turn": summary_reply})
    summary_started = {"intent": summary_prepared["intent"], "execution": summary_execution,
                       "run": summary_run, "request": summary_request}
basis = E.summary_basis(state, mid)
if mode not in ("direct", "content"):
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
                  "object_artifact": object_artifact,
                  "summary_started": summary_started, "summary_reply": summary_reply,
                  "expected": expected}, sort_keys=True))
