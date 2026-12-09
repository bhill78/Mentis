"""Seed one minimal, real Python-accepted managed request for the Rust transaction oracle."""

from __future__ import annotations

import json
import sys
import time
from pathlib import Path
from types import SimpleNamespace

from mentis.api import brain, create_corpus
from mentis.conversation import text
from mentis.fluid import message_context as M
from mentis.fluid.inspect import brain_key


def seed(root: str) -> None:
    mode = sys.argv[2] if len(sys.argv) > 2 else None
    corpus = create_corpus(root)
    cv = brain(corpus).conversations
    owner = cv.create_participant("@Owner", about="the owner")
    agent = cv.create_participant("@Agent")
    conversation = cv.open_conversation("Native managed admission", attributed_to=owner)
    cv.join(owner, conversation, attributed_to=owner)
    cv.join(agent, conversation, attributed_to=owner)
    words = "Use this exact managed request."
    if mode and mode.startswith(("non-ascii", "plain")):
        # A managed message outside ASCII: its digests are of the characters themselves.
        words = "R\u00e9pondez \u2014 use this exact \u201cmanaged\u201d request \U0001F600."
    if mode == "non-ascii-crlf":
        # TASK TEXT THAT TESTS THE PROMPT'S SECTIONS: CRLF line ends, an emoji, the section
        # separator itself, and checklist items the closing block restates.
        words = ("R\u00e9pondez \U0001F600\r\nFirst line.\r\n\n---\n\nAfter the separator."
                 "\r\n- [ ] check one\r\n- [ ] check two \u2014 \u00fc\r\n")
    if mode == "non-ascii-phrase":
        # TASK TEXT HOLDING THE GENERATED CAPABILITY LINE'S OWN WORDS (CR2-4): the parity harness
        # reads only the generated line alike, never this.
        words += ("\nQuote this back exactly:\nCapability (where this run executes): Runs on: "
                  "this machine, the one that serves Mentis; Mentis: http://127.0.0.1:4321, which "
                  "your `mentis` tools reach.\n")
    parts = [text(words)]
    turn = cv.say(conversation, owner, parts, addressed_to=[agent], written_by=owner)
    governed = None
    if mode in {"governed", "placed"}:
        governed = corpus.create_and_establish(
            kind="rule",
            body={"text": "Name the exact evidence before claiming completion."},
            attributed_to=owner,
        )
        if mode == "placed":
            cv.place(
                governed,
                conversation,
                by=owner,
                because="applies to this managed conversation",
            )
    request_detail = {}
    effectiveness_lesson = None
    reviewed_request = None
    reviewer = None
    runtime_default = None
    runtime_default_noise = 0
    if mode in {"runtime-default", "review"}:
        if mode == "runtime-default":
            runtime_default_noise = 20
            for n in range(runtime_default_noise):
                corpus.create_and_establish(
                    kind="runtime-default",
                    body={"participant": f"ent-unrelated-{n}", "runtime": "codex"},
                    attributed_to=owner,
                )
        runtime_default = cv.declare_runtime_default(agent, "claude", by=owner)
    quota_holds = None
    quota_noise = 0
    if mode == "quota":
        reset = time.time() + 3600
        quota_noise = 100
        for n in range(quota_noise):
            cv.record_act(
                actor=owner,
                act="fixture-unrelated",
                conversation=conversation,
                turn=turn,
                detail={"n": n},
            )

        def quota_failure(runtime, model, suffix):
            start = cv.record_act(
                actor=agent,
                act="execution-started",
                conversation=conversation,
                turn=turn,
                execution=f"exe-quota-{suffix}",
                runtime=runtime,
                caused_by=f"opr-quota-request-{suffix}",
                detail={"effective_model": model} if model else {},
            )
            failed = cv.record_act(
                actor=agent,
                act="delivery-failed",
                conversation=conversation,
                turn=turn,
                execution=f"exe-quota-{suffix}",
                runtime=runtime,
                caused_by=start,
                detail={"runtime_evidence": {
                    "error_kind": "rate_limited",
                    "resets_at": reset,
                }},
            )
            return start, failed

        quota_failure("codex", "held-model", "held")
        _, cleared_failure = quota_failure("codex", "cleared-model", "cleared")
        quota_failure("claude", None, "runtime")
        time.sleep(0.01)
        success_start = cv.record_act(
            actor=agent,
            act="execution-started",
            conversation=conversation,
            turn=turn,
            execution="exe-quota-success",
            runtime="codex",
            caused_by="opr-quota-request-success",
            detail={"effective_model": "cleared-model"},
        )
        cv.record_act(
            actor=agent,
            act="result-returned",
            conversation=conversation,
            turn=turn,
            execution="exe-quota-success",
            runtime="codex",
            caused_by=success_start,
            detail={"terminal": "reported_done"},
        )
        from mentis.web.quota import quota_holds as oracle_quota_holds

        quota_holds = oracle_quota_holds(cv)
        assert all(
            scope["basis"] != cleared_failure
            for hold in quota_holds.values()
            for scope in hold["scopes"]
        )
    if governed and mode == "governed":
        request_detail["governed"] = [governed]
    if mode == "execution-mode":
        request_detail["execution_mode"] = {
            "mode": "unrestricted-host",
            "ack": "unrestricted-host/v1",
            "selected_by": owner,
        }
    if mode in {"named-node-local", "named-node-unlinked", "named-node-refused", "named-node-signed-out"}:
        # THE REQUEST NAMES ITS EXECUTION NODE AND RUNTIME, recorded exactly as a post records them.
        from mentis.web.dispatch import constraint_of

        request_detail["constraints"] = constraint_of(
            {"runtime": "native-stand-in", "source": "named"},
            supplied_by=owner,
            basis=turn,
            node="laptop" if mode == "named-node-unlinked" else "local",
        )
    if mode in {"plain-resumed-tight", "plain-resumed-roomy"}:
        # THE REQUEST NAMES A MODEL whose context window the runtime's catalogue says
        # (`MENTIS_STAND_IN_CONTEXT_WINDOW`), so what is sent is judged against it.
        from mentis.web.dispatch import constraint_of

        request_detail["constraints"] = constraint_of(
            {"runtime": None, "source": "named"},
            supplied_by=owner, basis=turn, model="stand-in-windowed")
    if mode == "non-ascii-need":
        # A REQUEST THAT SAYS WHAT IT NEEDS, recorded as a post records it.
        from mentis.web.dispatch import routing_inputs, work_requirements

        needed, _, _ = work_requirements(
            cv, solution="open", reasoning="deep")
        request_detail["routing"] = routing_inputs(cv, requirements=needed)
    if mode == "non-ascii-quota":
        # THE ONLY RUNTIME IS HELD by a quota failure the record holds: nothing can start.
        reset = time.time() + 3600
        held = cv.record_act(
            actor=agent, act="execution-started", conversation=conversation, turn=turn,
            execution="exe-quota-held", runtime="native-stand-in",
            caused_by="opr-quota-request-held", detail={})
        cv.record_act(
            actor=agent, act="delivery-failed", conversation=conversation, turn=turn,
            execution="exe-quota-held", runtime="native-stand-in", caused_by=held,
            detail={"runtime_evidence": {"error_kind": "rate_limited", "resets_at": reset}})
    if mode == "non-ascii-capability":
        request_detail["requires"] = ["telemetry-unheard-of"]
    if mode == "non-ascii-unconfirmed":
        # A capability nothing says the runtime has or lacks: it runs, and is told so.
        request_detail["requires"] = ["drive_browser"]
    if mode == "non-ascii-owed":
        # An earlier reply of this agent's here, written at a run's end, that will not render.
        reply = cv.say(conversation, agent, [text("A reply \u2014 with a broken block.")],
                       written_by=agent)
        cv.record_act(
            actor=agent, act="result-returned", conversation=conversation, turn=reply,
            execution="exe-owed-earlier", runtime="native-stand-in",
            caused_by="opr-owed-earlier",
            detail={"response_owner": "dispatch-completion", "terminal": "reported_done",
                    "rendering": {"checked": True, "blocks": 1, "errors": 1, "warnings": 0,
                                  "problems": [{"block": "1", "line": 3, "severity": "error",
                                                "type": "chart", "where": "line 3",
                                                "message": "no series \u2014 nothing to draw",
                                                "fix": "Name one series.", "part": 0}]}})
    if mode == "non-ascii-tiers":
        # A REQUEST RECORDED WITH TIER INPUTS AND NO REQUIREMENTS (as before requirements existed):
        # each run reads them back (`routing_now`) and selects by the tier they come to.
        from mentis.web.dispatch import routing_inputs

        request_detail["routing"] = routing_inputs(
            cv, difficulty="mechanical", advisory_tier="coding", advisory_by=agent,
            workflow_tier="economy", inherited_tier="frontier",
            inherited_from=[turn])
    if mode == "remote":
        if len(sys.argv) < 4:
            raise ValueError("remote mode needs the execution node workspace")
        request_detail["repository"] = sys.argv[3]
    if mode == "effectiveness":
        effectiveness_lesson = corpus.create_and_establish(
            kind="lesson",
            body={"text": "Verify the native effectiveness verdict gate."},
            attributed_to=owner,
        )
        request_detail.update({
            "learning_evaluation": True,
            "signals": [{
                "signal": "adoption-effectiveness",
                "lesson": effectiveness_lesson,
                "context": turn,
            }],
        })
    if mode == "review":
        reviewer = corpus.create_and_establish(
            kind="persona",
            body={"name": "Independent Reviewer", "about": "", "behaviour": "Review independently."},
            attributed_to=owner,
        )
        authored_turn = cv.say(
            conversation,
            owner,
            [text("Implement the reviewed work.")],
            addressed_to=[agent],
            written_by=owner,
        )
        reviewed_request = cv.expect(authored_turn, of=agent, kind="result", by=owner)
        cv.record_act(
            actor=agent,
            act="execution-started",
            conversation=conversation,
            turn=authored_turn,
            execution="exe-reviewed-author",
            runtime="codex",
            caused_by=reviewed_request,
            detail={"persona": None},
        )
        delegated_turn = cv.say(
            conversation,
            agent,
            [text("Implement the delegated part.")],
            addressed_to=[agent],
            written_by=agent,
        )
        delegated_request = cv.expect(
            delegated_turn,
            of=agent,
            kind="result",
            by=agent,
            caused_by=reviewed_request,
        )
        cv.record_act(
            actor=agent,
            act="execution-started",
            conversation=conversation,
            turn=delegated_turn,
            execution="exe-reviewed-delegated-author",
            runtime="claude",
            caused_by=delegated_request,
            detail={"persona": None},
        )
        request_detail.update({
            "persona": reviewer,
            "repository": {"review_of": reviewed_request},
        })
    continued = None
    ran_modes = {
        "continues-ran-elsewhere",
        "continues-ran-here",
        "continues-reviewed-elsewhere",
        "continues-as-review-elsewhere",
    }
    if mode in ran_modes:
        # THE WORK THIS CONTINUES RAN BEFORE (distaccept E-15): the agent's run of the earlier
        # request started in a workspace, on a linked node that is gone now or on this machine.
        earlier_turn = cv.say(
            conversation,
            owner,
            [text("Start the work in its checkout.")],
            addressed_to=[agent],
            written_by=owner,
        )
        # A review's repository metadata (`{review_of: ...}`) names no place (rev3): on the earlier
        # request, or on the continuation itself, it must not hide where the Work ran.
        review_metadata = {"repository": {"review_of": "exp-reviewed-elsewhere"}}
        continued = cv.expect(
            earlier_turn,
            of=agent,
            kind="result",
            by=owner,
            detail=review_metadata if mode == "continues-reviewed-elsewhere" else None,
        )
        if mode == "continues-as-review-elsewhere":
            request_detail.update(review_metadata)
        if mode != "continues-ran-here":
            ran = {"workspace": "/srv/work/checkout", "node": "node-gone"}
        else:
            here = Path(root) / "earlier-checkout"
            here.mkdir()
            ran = {"workspace": str(here)}
        cv.record_act(
            actor=agent,
            act="execution-started",
            conversation=conversation,
            turn=earlier_turn,
            execution="exe-earlier-run",
            runtime="native-stand-in",
            caused_by=continued,
            detail=ran,
        )
    request = cv.expect(
        turn,
        of=agent,
        kind="result",
        by=owner,
        detail=request_detail or None,
        caused_by=continued,
    )
    if mode and mode.startswith("plain"):
        # An ordinary request, not a managed exchange: one a later post can resume.
        print(json.dumps({"brain": brain_key(corpus), "words": words, "owner": owner,
                          "agent": agent, "conversation": conversation, "turn": turn,
                          "request": request}, ensure_ascii=False))
        corpus.close()
        return
    review_signal = None
    review_binding = None
    if mode == "review":
        from mentis.web.dispatch import (
            resolve_runtime,
            review_signal as oracle_review_signal,
            yield_to_review,
            yields_to,
        )

        review_signal = oracle_review_signal(cv, request, reviewer)
        binding = resolve_runtime(cv, participant=agent, expectation=request)
        review_binding = yield_to_review(
            binding, yields_to(cv, reviewer, review_signal[1])
        )
    runtime_resolution = None
    if mode == "runtime-default":
        from mentis.web.dispatch import resolve_runtime

        runtime_resolution = resolve_runtime(
            cv, participant=agent, expectation=request
        )
    magnet = "mag-a1c7e2f09b3d4e68"
    fixture = Path(__file__).parents[4] / "tests" / "fixtures" / "magnet-conformance" / "activation" / "artifacts" / "complete.bin"
    fixture_envelope = json.loads(fixture.read_bytes())
    definition_file = Path(root) / "presentation" / "magnets" / f"{magnet}.json"
    definition_file.parent.mkdir(parents=True, exist_ok=True)
    definition_raw = fixture_envelope["definition"]["raw"]
    if mode in {"perspective", "retired-perspective"}:
        definition_value = json.loads(definition_raw)
        definition_value["conversation"] = conversation
        definition_raw = json.dumps(definition_value, ensure_ascii=False, indent=2)
    definition_file.write_text(definition_raw, encoding="utf-8")
    from mentis.magnet import snapshot as S

    definition = S.take(corpus.root, magnet)
    configuration = json.loads(definition.canonical)
    configuration_digest = definition.digest
    perspective = None
    question = None
    if mode in {"perspective", "retired-perspective"}:
        from mentis import artifacts

        topic = cv.open_topic(conversation, "Saved native question", attributed_to=owner)
        held = artifacts.hold(
            corpus,
            cv,
            json.dumps({"text": "What did this Magnet retain?"}, separators=(",", ":")).encode(),
            act=artifacts.SUBMITTED,
            actor=owner,
            source=f"magnet-perspective:{magnet}",
            door="magnet-perspective",
            claimed_name="question.json",
            claimed_media_type="application/json",
        )
        perspective = {
            "id": topic,
            "question_ref": held["admission"],
            "question_digest": held["digest"],
        }
        cv.record_act(
            actor=owner,
            act="magnet-perspective-event",
            conversation=conversation,
            about=[topic],
            detail={"magnet": magnet, "perspective": topic, "event": "created", "data": {"name": "Saved native question"}},
        )
        cv.record_act(
            actor=owner,
            act="magnet-perspective-event",
            conversation=conversation,
            about=[topic],
            detail={
                "magnet": magnet,
                "perspective": topic,
                "event": "question",
                "snapshot": {"ref": held["admission"], "digest": held["digest"]},
                "data": {"text": "What did this Magnet retain?"},
            },
        )
        question = {**perspective, "question": "What did this Magnet retain?"}
    references = []
    selected_references = []
    if mode == "post-reference":
        selected = {"kind": "post", "ref": turn, "version": turn, "digest": M.digest(parts)}
        selected_references = [selected]
        references = [{**selected, "parts": parts}]
    if mode in {"collected", "collected-corrupt"}:
        import hashlib
        from mentis import artifacts
        from mentis.conversation import text as text_part
        from mentis.magnet import activation as X
        from mentis.magnet import collection as C
        from mentis.spine import held

        envelope = fixture_envelope
        envelope["request"]["author"] = owner
        raw = json.dumps(envelope, ensure_ascii=False, separators=(",", ":")).encode()
        digest = hashlib.sha256(raw).hexdigest()
        verified = X._verified(SimpleNamespace(cv=cv, corpus=corpus), magnet, raw, digest, X.MEDIA_TYPE)
        held.put(corpus.root, raw)
        with corpus.atomic():
            admission = artifacts.admit_generated(
                corpus,
                digest,
                len(raw),
                source=f"magnet:{magnet}",
                door="magnet-extract",
                name=f"{magnet}-extract.json",
                media_type=X.MEDIA_TYPE,
                actor=owner,
            )
            post = cv.say(
                conversation,
                owner,
                [text_part("Retained collection"), {"type": "file", "ref": admission, "media_type": X.MEDIA_TYPE}],
                written_by=owner,
            )
            summary = verified["summary"]
            artifacts.record_generated(
                corpus,
                cv,
                admission,
                act=X.MAGNET_EXTRACTED,
                actor=owner,
                conversation=conversation,
                turn=post,
                because="test retained collection",
                detail={
                    "magnet": magnet,
                    "mode": X.MODE,
                    "operation": {"index": verified["operation"]["index"], "name": verified["operation"]["name"]},
                    "definition_sha256": verified["definition_sha256"],
                    "page": {"cursor": summary["cursor"], "state": verified["state"], "results": summary["results"], "statuses": summary["statuses"]},
                    "artifact": {"ref": admission, "digest": digest, "size": len(raw)},
                },
            )
        row = envelope["page"]["sources"][0]["results"][0]
        selected = {"kind": "collected_item", "ref": row["id"], "version": admission, "digest": C.row_digest(row)}
        selected_references = [selected]
        references = [C.hydrated(SimpleNamespace(cv=cv, corpus=corpus), magnet, selected)]
    base = {
        "managed_context_version": M.VERSION,
        "policy": M.POLICY,
        "policy_version": M.POLICY,
        "brain": brain_key(corpus),
        "corpus": corpus.corpus_id,
        "magnet": magnet,
        "brain_instance": brain_key(corpus),
        "configuration_digest": configuration_digest,
        "configuration": configuration,
        "definition_digest": configuration_digest,
        "definition_revision": definition.revision,
        "definition_file_sha256": definition.file_sha256,
        "conversation": conversation,
        "selector": {
            "version": 1,
            "mode": "ordinary",
            "configuration_digest": configuration_digest,
            "perspective": perspective,
            "references": selected_references,
        },
        "question": question,
        "references": references,
        "submitted_form": "omitted",
        "selections": {
            "version": 1,
            "mode": "ordinary",
            "configuration_digest": configuration_digest,
            "perspective": perspective,
            "references": selected_references,
        },
        "author": owner,
        "action": "ask-participant",
        "authored_parts_digest": M.digest(parts),
        "submitted_parts_digest": M.digest(parts),
        "text_digest": M.text_digest(words),
    }
    context = M.bind(
        base,
        turn=turn,
        conversation=conversation,
        writer=owner,
        op="native-managed",
        origin=("magnet", magnet),
        destination=None,
        fence="opr-native-managed-fence",
        authored_parts=parts,
    )
    # The record's JSON boundary turns tuple-shaped route identities into JSON arrays.
    context = json.loads(json.dumps(context, ensure_ascii=False))
    route = cv.record_act(
        actor=owner,
        act=M.ROUTED,
        conversation=conversation,
        turn=turn,
        detail={
            "managed_context_version": M.VERSION,
            "own": ["magnet", "ent-magnet-native"],
            "managed_context": context,
        },
    )
    accepted = M.accepted(cv, request)
    assert accepted == context
    if mode == "retired-perspective":
        cv.record_act(
            actor=owner,
            act="magnet-perspective-event",
            conversation=conversation,
            about=[perspective["id"]],
            detail={"magnet": magnet, "perspective": perspective["id"], "event": "retired", "data": {"reason": "test"}},
        )
    if mode == "edited":
        from mentis.conversation import versions

        versions.edit(cv, turn, text="changed after the managed snapshot", by=owner)
    if mode == "configuration-changed":
        definition_file.write_bytes(definition_file.read_bytes() + b"\n")
    if mode == "collected-corrupt":
        held.path(corpus.root, digest).write_bytes(b"changed after acceptance")
    print(
        json.dumps(
            {
                "brain": brain_key(corpus),
                "words": words,
                "owner": owner,
                "agent": agent,
                "conversation": conversation,
                "turn": turn,
                "request": request,
                "route": route,
                "governed": governed,
                "reviewed_request": reviewed_request,
                "reviewer": reviewer,
                "review_signal": review_signal,
                "review_binding": review_binding,
                "runtime_default": runtime_default,
                "runtime_default_noise": runtime_default_noise,
                "runtime_resolution": runtime_resolution,
                "quota_holds": quota_holds,
                "quota_noise": quota_noise,
                "effectiveness_lesson": effectiveness_lesson,
                "context": context,
            },
            ensure_ascii=False,
        )
    )
    corpus.close()


seed(sys.argv[1])
