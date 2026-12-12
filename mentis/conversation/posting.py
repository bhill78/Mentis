"""Writing a post: the domain-level write operations every door uses.

ONE OPERATION, SEVERAL DOORS. Production's `POST /api/conversations/<id>/turns`
and Fluid's `POST /fluid/api/posts` both write a post by calling `post` here,
and both address an existing post by calling `address`. Neither calls the
other's HTTP route. Each door parses its own request, decides who the writer
observably is, calls the operation, shapes its own answer and starts the
dispatches the operation hands back -- after the operation has committed.

WHAT MOVED HERE, UNCHANGED (Fluid stage F2, Part A). The body of the turns
route and the helpers only it used, out of `mentis/web/__init__.py`: op-key
idempotency, the intake and inert refusals, continuation, choice and
withdrawal checks, anchor checks, staged artifact submissions, `say`, Topic
filing, `turn-said`, what each dispatch owes (`owe`), Ask Mentis
(`ask_mentis`), and the order of all of it inside one transaction. The words
of every refusal and every response are the ones the route gave.

WHAT THE OPERATIONS RETURN is `(answer, dispatches)`: the answer the route
always gave -- a refusal is an answer with `error` in it, and so is a replayed
operation key -- and the keyword arguments of each dispatch to start once the
record is durable. A refusal or a replay starts nothing, so its list is empty.
Starting them is the caller's (`mentis.web.dispatch.dispatch_soon`), because
when a run starts is a property of the server, not of the record.
"""
from __future__ import annotations

import os

from mentis.conversation import text as text_part
from mentis.core.routing import TIERS


def declared_normpath(path: str, flavour=os.path) -> str:
    """A directory a request declares, as Mentis records it. Work may run on
    another node: a POSIX-absolute path (one leading ``/``, not ``//``, no
    backslash) is a Linux or macOS node's and is ``posixpath.normpath``-ed
    whatever this server runs on -- a Windows server must not record
    ``/home/dev/repo`` with backslashes, which that node refuses.
    Anything else is ``flavour.normpath`` (this platform's ``os.path``).
    ``mentis_server::pypath::declared_normpath`` says the same."""
    import posixpath
    if (path.startswith("/") and not path.startswith("//")
            and "\\" not in path):
        return posixpath.normpath(path)
    return flavour.normpath(path)


#: THE THREE AUTHORED ACTIONS. Vocabulary, not a state machine: nothing
#: branches on these beyond the one intake rule, and a Turn carrying none
#: behaves exactly as Turns did before they existed.
RECORD_ONLY = "record-only"
ASK_MENTIS = "ask-mentis"
ASK_PARTICIPANT = "ask-participant"
INTAKE_ACTIONS = (RECORD_ONLY, ASK_MENTIS, ASK_PARTICIPANT)

#: WHAT CARRYING AN UNADDRESSED REQUEST ACTUALLY NEEDS OF A RUNTIME, as declared
#: capabilities rather than as prose about runtimes. It organises through the
#: Mentis tools, so being able to CALL them is a hard requirement -- an execution
#: that cannot reach them can neither read the record nor delegate, and would
#: report an apology instead. Writing is NOT here: most requests need none, and
#: requiring it would rule out runtimes for work that never touches a file.
INTAKE_REQUIRES = ("call_mentis_tools",)


# -- the post -----------------------------------------------------------------

#: WHAT A POST STILL CARRYING RUN CONSENT IS TOLD (2026-12-10): the same words as the native
#: door. Execution Mode (`execution_mode`, `execution_mode_ack`) is unaffected.
CONSENT_RETIRED = ("run consent was retired on 2026-12-10: Mentis does not approve individual "
                   "runtime operations; a run's reach is its runtime and Execution Mode")


class ConsentRetired(ValueError):
    """A spec carrying `consent`: refused (422), before anything is written."""


def consent_retired() -> dict:
    """The refusal body, as the native door words it (422 at the HTTP doors)."""
    return {"error": CONSENT_RETIRED, "refused": True}


def post(cv, corpus, cid, body, *, agents=None, written_by, _managed=False,
         _record_only=False) -> tuple[dict, list]:
    """Record the Turn, then do only what the AUTHOR asked for.

    THE ONE THING DECIDED MECHANICALLY is which of three authored
    actions this was, and each has exactly one consequence:

      record-only        the Turn. Nothing else, ever.
      ask-participant    an expectation of them, and a dispatch.
      ask-mentis         an expectation owed to the author, assigned to
                         whoever is designated to carry unaddressed
                         requests, and a dispatch of them.

    NOTHING IS INFERRED FROM PROSE, from ancestry, or from a mention.
    No classifier reads the text; no reply resumes anybody because a
    reply exists. The action is a field the author set, and a Turn that
    carries none behaves exactly as it did before this existed -- which
    is what keeps every Turn already in the record meaning what it meant
    when it was written.

    `written_by` is called once, where the route used to observe the writer:
    after every refusal that needs no write, before staged bytes are checked.
    `agents` is the agent service each dispatch's runtime is judged by.
    """
    from mentis import artifacts as _artifacts
    from mentis.conversation import anchors as _anchors
    from mentis.conversation.versions import Refused as _AnchorRefused
    from mentis.fluid import message_context as MC
    try:
        refusal = MC.post_refusal(cv, cid, body, managed=_managed, record_only=_record_only)
    except _AnchorRefused as exc:
        return exc.refusal, []
    if refusal:
        return refusal, []
    # A RETRY OF THE SAME TURN IS THE SAME TURN. `op` is the author's
    # operation key: the same key and request returns the response the
    # first request gave and writes and dispatches nothing again; the
    # same key with a different request is refused; a new key is a new
    # Turn.
    #
    # ASKED BEFORE ANY INTAKE CHECK, found by review. A completed
    # operation is answered with what it came to even if what it named
    # has since been deleted, a choice has stopped matching or a plan
    # has moved on: replaying writes nothing, so it is not new use.
    # A fresh key gets no such answer and goes through every check
    # below, which is where new use of deleted material is refused.
    op = body.get("op")
    keyed_request = {"route": "turn", "conversation": cid,
                     **{k: body.get(k) for k in (
                         "parts", "text", "replies_to", "addressed_to",
                         "action", "dispatch", "chose", "topics",
                         "because", "requires", "ask_mentis",
                         "governed")}}
    if "magnet_context" in body:
        keyed_request["magnet_context"] = body["magnet_context"]
        keyed_request["magnet_context_present"] = True
    if op and body.get("author"):
        try:
            prior = _anchors.prior_outcome(cv, body["author"], op,
                                           keyed_request)
        except _AnchorRefused as refused:
            return refused.refusal, []
        if prior is not None:
            return prior, []

    # A POST IS NEVER HOMED ON A CONVERSATION'S LATER VERSION: refused, with
    # the Conversation it is a version of named, before anything is written
    # or dispatched (`Conversations.version_refusal`). `say` asks it again.
    refusal = cv.version_refusal(cid)
    if refusal:
        return refusal, []

    action = (body.get("action") or "").strip() or None
    if action and action not in INTAKE_ACTIONS:
        return {"error": f"unknown action {action!r}",
                "actions": sorted(INTAKE_ACTIONS)}, []

    # Concrete owner selections, never a preset lookup. Validate before the
    # Turn's transaction, including empty objects and fields on other actions:
    # none of these may be silently discarded or leave a half-written post.
    intake_permissions = {}
    if body.get("ask_mentis") is not None:
        if action != ASK_MENTIS:
            return {"error": "ask_mentis permissions require action ask-mentis"}, []
        from mentis.conversation.owner import _owner
        owner = _owner(cv)
        if not owner or body.get("author") != owner:
            return {"error": "only the owner may submit ask_mentis permissions"}, []
        try:
            intake_permissions = ask_mentis_permissions(body["ask_mentis"])
        except ConsentRetired:
            return consent_retired(), []
        except ValueError as exc:
            return {"error": str(exc)}, []

    # WHAT EACH DISPATCH CONTINUES, DECIDED BEFORE ANYTHING IS WRITTEN,
    # so an ambiguity refuses the whole Turn rather than leaving half of
    # it recorded. Nothing here is inferred from prose: it is read from
    # the reply the author made and the record of the work it answers.
    plans = []
    # WHAT EACH DISPATCH'S WORK REQUIRES, judged with its plan and before
    # anything is written (`spec_requirements`), beside it.
    work_reqs = []
    # WHAT GOVERNS AN ASK-MENTIS REQUEST is checked exactly as a
    # spec's `governed` is below, and before anything is written: a
    # reference the record does not hold, or deleted material, refuses
    # the whole Turn. It is a list or absent; anything else is refused
    # rather than read as either.
    if action == ASK_MENTIS and body.get("governed") is not None:
        named = body.get("governed")
        if not isinstance(named, list):
            return {"error": "governed is a list of entry ids, or "
                             "absent", "governed": named}, []
        unheld = [str(g) for g in named
                  if g and not corpus.read([str(g)])]
        if unheld:
            return {"error": f"{unheld} name nothing this record "
                             f"holds, so they could not govern the "
                             f"work", "governed": unheld}, []
        from mentis.conversation.versions import inert_refusal
        refusal = inert_refusal(corpus, *[str(g) for g in named if g])
        if refusal:
            return {**refusal, "governed": [refusal["entry"]]}, []
    if action != RECORD_ONLY:
        for spec in body.get("dispatch", ()):
            # A reach that is not one of the two words is refused,
            # never read as the wider one (found by review).
            if spec.get("reach") not in (None, "work", "conversation"):
                return {"error": f"reach is 'work' or 'conversation', "
                                 f"not {spec.get('reach')!r}"}, []
            # WHAT ROUTES THE WORK IS REFUSED IN WORDS, NEVER GUESSED AT.
            if spec.get("advisory_tier") not in (None, *TIERS):
                return {"error": f"advisory_tier is one of {list(TIERS)}, not "
                                 f"{spec.get('advisory_tier')!r}"}, []
            if not isinstance(spec.get("authority_sensitive", False), bool):
                return {"error": "authority_sensitive is true or false"}, []
            # A LIST OR ABSENT, as for Ask Mentis above: a string was
            # iterated a character at a time (found by review).
            if spec.get("governed") is not None and not isinstance(
                    spec.get("governed"), list):
                return {"error": "governed is a list of entry ids, or "
                                 "absent", "governed": spec["governed"]}, []
            # A GOVERNED REFERENCE THE RECORD DOES NOT HOLD IS A
            # MISTAKE WORTH SAYING NOW. Refused whole, like the two
            # checks either side of it, so the Turn is never recorded
            # naming material that could never arrive. `delegate`
            # already checked this on the worker's side and this route
            # did not, which is how an unknown id reached composition.
            # ONLY EXISTENCE: whether it STANDS is the composer's
            # question, asked when the run happens and not now.
            unheld = [str(g) for g in (spec.get("governed") or ())
                      if g and not corpus.read([str(g)])]
            if unheld:
                return {"error": f"{unheld} name nothing this record "
                                 f"holds, so they could not govern "
                                 f"the work", "governed": unheld}, []
            # NOR IS DELETED MATERIAL NAMED AS GOVERNING NEW WORK:
            # naming it is new forward use, whatever composition would
            # later make of it. The same answer `delegate` gives.
            from mentis.conversation.versions import inert_refusal
            refusal = inert_refusal(
                corpus, *[str(g) for g in (spec.get("governed") or ())
                          if g])
            if refusal:
                return {**refusal, "governed": [refusal["entry"]]}, []
            plan = continuation(cv, spec, author=body["author"],
                                replying_to=body.get("replies_to"))
            if "error" in plan:
                return plan, []
            # A REPOSITORY IS DECLARED, NEVER INFERRED. The author
            # names the directory the work runs in (`path`, absolute;
            # `dispatch.declared_workspace`); nothing reads that out of
            # the work's words. Mentis makes no worktree: Git is the
            # author's and the agent's. A Mark IV `base` is still
            # recorded as said, and names no directory.
            repo = spec.get("repository")
            if repo is not None:
                path = (repo.get("path") if isinstance(repo, dict)
                        else repo if isinstance(repo, str) else None)
                base = (repo.get("base") if isinstance(repo, dict)
                        else None)
                if isinstance(path, str) and path.strip():
                    if not os.path.isabs(path.strip()):
                        return {"error": "a repository is an absolute "
                                         "directory: {\"repository\": "
                                         "{\"path\": \"<directory>\"}}"}, []
                    plan = {**plan, "repository": {
                        "path": declared_normpath(path.strip())}}
                elif isinstance(base, str) and base.strip():
                    plan = {**plan, "repository": {"base": base.strip()}}
                else:
                    return {"error": "a repository request names its "
                                     "directory: {\"repository\": "
                                     "{\"path\": \"<directory>\"}}"}, []
            # FOLLOW-UP PERMISSION IS THE AUTHOR'S, on this request:
            # ask afterward (absent), {"depth": N} or "unrestricted".
            # It carries through the work's follow-ups
            # (`operational.follow_up_for`); refused in words when
            # it is not one of those, never read as a wider one.
            #
            # A CONTINUATION TAKES IT TOO (owner, 2026-11-28): inheriting it
            # is a convenience, not a constraint. Said
            # here it is recorded on the continuing request and governs that
            # work and what it hands on; the request it continues keeps its
            # own. Only the owner's word is read below the original request,
            # so an agent's request never widens it.
            if spec.get("follow_up") is not None:
                from mentis.operational import follow_up_value
                try:
                    plan = {**plan, "follow_up":
                            follow_up_value(spec["follow_up"])}
                except ValueError as exc:
                    return {"error": str(exc)}, []
            # RUN CONSENT IS RETIRED (2026-12-10): a spec still carrying it is
            # refused in the same words as the native door, before anything is
            # written. Requests recorded with it earlier keep it in the record.
            if "consent" in spec:
                return consent_retired(), []
            # EXECUTION MODE IS THE AUTHOR'S TOO, on this request (owner, 2026-11-11;
            # `execution.mode`): recorded on the request
            # so every run of it uses it. Only the owner chooses beyond `sandboxed`;
            # unrestricted host execution carries the owner's acknowledgement of the
            # current notice; a named runtime that does not support the mode is refused
            # here, before anything is written (a runtime chosen later is checked when
            # the run would start). Raised as `Refused`: answered 400 with its kind.
            if (spec.get("execution_mode") is not None
                    or spec.get("execution_mode_ack") is not None):
                from mentis.conversation.owner import _owner
                from mentis.execution import mode as _mode
                owner = _owner(cv)
                chosen_mode = _mode.requested(
                    spec.get("execution_mode"), spec.get("execution_mode_ack"),
                    by_owner=bool(owner) and body.get("author") == owner,
                    selected_by=body.get("author"))
                if chosen_mode:
                    named_rt = spec.get("runtime")
                    if named_rt:
                        contract_of = getattr(agents, "runtime_contract", None)
                        try:
                            mode_contract = (contract_of(named_rt)
                                             if callable(contract_of) else None)
                        except Exception:                 # noqa: BLE001
                            mode_contract = None
                        _mode.supported(mode_contract, chosen_mode["mode"], named_rt)
                    plan = {**plan, "execution_mode": chosen_mode}
            # WHAT THE WORK REQUIRES (contract section 2), refused in words
            # a caller can act on before anything is written.
            got = spec_requirements(cv, spec, plan,
                                    replying_to=body.get("replies_to"),
                                    conversation=cid)
            if "error" in got:
                return got, []
            work_reqs.append(got)
            plans.append(plan)

    # A CHOSEN OPTION IS A FACT THE AUTHOR SET, checked against what
    # was actually offered before anything is written. It answers the
    # ask it names and nothing else -- it records no material and
    # establishes nothing -- and it is never read out of the reply's
    # prose. Refused whole when it does not match, so a Turn is never
    # recorded claiming a choice that was not on offer.
    chose = None
    if body.get("chose") is not None:
        chose = chosen(cv, corpus, body.get("chose"),
                       replies_to=body.get("replies_to"))
        if "error" in chose:
            return chose, []
    # A WITHDRAWAL IS THE OWNER'S REPLY SAYING WHY, plus the act that
    # closes the decision. Checked whole before anything is written:
    # theirs to make, still open, a reason given -- and it only
    # records, so a withdrawal never also starts or continues work.
    withdrawing = bool(chose and chose.get("withdraw"))
    reason = None
    if withdrawing:
        if (action not in (None, RECORD_ONLY) or body.get("dispatch")
                or body.get("ask_mentis") is not None):
            return {"error": "a withdrawal records only; it starts "
                             "and continues no work",
                    "expectation": chose["expectation"]}, []
        reason = " ".join(
            p.get("text") or "" for p in (
                body.get("parts")
                or [text_part(body.get("text", ""))])
            if isinstance(p, dict) and p.get("type") == "text").strip()
        refused = withdrawal_refusal(cv, chose["expectation"],
                                     author=body.get("author"), reason=reason)
        if refused:
            return refused, []
    # A RECONSIDERATION IS DECIDED BY THE PERSON IT WAS ASKED OF, for
    # the findings it offered, and is checked before anything is
    # written. The choice is the structured `chose`; prose decides
    # nothing (an answer in the owner's own words is recorded as their
    # answer and selects nothing).
    from mentis.operational import (reconsideration_choices,
                                    resolve_reconsideration_decision)
    reconsidering = bool(chose and not withdrawing and (cv._act(
        chose["expectation"])["detail"] or {}).get("reconsideration"))
    # AN ANSWER TO ONE QUESTION OF A DECISION FORM (P7): by the person it
    # was asked of, while it is open, and -- in their own words -- with
    # words. Checked before anything is written and again under the lock.
    # The reply and its `turn-said` are recorded exactly as any answer's;
    # the `decision-answered` beside them is what closes that one question.
    answering = bool(chose and not withdrawing and (cv._act(
        chose["expectation"])["detail"] or {}).get("form"))
    said_text = " ".join(
        p.get("text") or "" for p in (
            body.get("parts") or [text_part(body.get("text", ""))])
        if isinstance(p, dict) and p.get("type") == "text").strip()
    if answering:
        refused = form_answer_refusal(cv, chose, author=body.get("author"),
                                      text=said_text)
        if refused:
            return refused, []
    if reconsidering:
        checked = reconsideration_choices(
            cv, chose["expectation"], actor=body["author"],
            chose=chose)
        if "error" in checked:
            return checked, []

    parts = (body["parts"] if "magnet_context" in body and "parts" in body
             else body.get("parts") or [text_part(body.get("text", ""))])
    # NOTHING NEW IS BUILT ON A DELETED TURN. Replying to it, or
    # naming it as a structured reference -- which is what hands a
    # run the artifacts it held -- would use it as new provenance.
    from mentis.conversation.versions import inert_refusal
    refusal = inert_refusal(
        corpus, body.get("replies_to"),
        *[p.get("ref") for p in parts if isinstance(p, dict)
          and p.get("type") == "turn"])
    if refusal:
        return refusal, []
    # AN OBJECT REFERENCE NAMES ONE OBJECT IN A POST THAT STANDS, at a
    # version where that object is, by the same key (`objectref`). Asked
    # before anything is written; refused in words.
    from mentis.conversation import objectref
    refusal = objectref.refusal(corpus, parts)
    if refusal:
        return refusal, []
    # AN ANCHORED REPLY IS AN ORDINARY TURN, and the rule for its one
    # anchor part is `anchors.check_parts` -- asked here so a refusal
    # is an answer before anything is written, and asked again by
    # `say` itself, which is where every Turn is written.
    try:
        _anchors.check_parts(cv, cid, parts, body.get("replies_to"))
    except _AnchorRefused as refused:
        return refused.refusal, []
    # STAGED BYTES BECOME SUBMISSIONS HERE, AND ONLY HERE: the
    # Admission, the artifact-submitted act and the Turn naming it are
    # one transaction. A staged ref whose bytes never arrived is
    # refused before anything is written.
    writer = written_by()
    _artifacts.staged_parts(corpus, parts)
    # ONE TRANSACTION FOR EVERYTHING THE REQUEST RECORDS -- the Turn,
    # its Topics, `turn-said`, what is owed and the authority granted,
    # and last of all the operation key -- so a request that fails
    # partway leaves nothing behind, and above all no key that would
    # answer its retry as a success (found by review: an unknown Topic
    # left the Turn and the key written and nothing dispatched). The
    # dispatches are collected here and started after it commits.
    later = []
    try:
        with corpus.atomic():
            if op:
                # Asked again under the write lock, so two racing
                # requests with one key cannot both miss it.
                prior = _anchors.prior_outcome(cv, body["author"], op,
                                               keyed_request)
                if prior is not None:
                    return prior, []
            refusal = MC.post_refusal(cv, cid, body, managed=_managed, record_only=_record_only)
            if refusal:
                raise _AnchorRefused(refusal)
            # Asked again under the lock too: an answer or another
            # withdrawal written meanwhile closes it first.
            if withdrawing:
                refused = withdrawal_refusal(
                    cv, chose["expectation"],
                    author=body["author"], reason=reason)
                if refused:
                    raise _AnchorRefused(refused)
            if answering:
                refused = form_answer_refusal(
                    cv, chose, author=body["author"], text=said_text)
                if refused:
                    raise _AnchorRefused(refused)
            parts, submitted = _artifacts.submit_staged(
                corpus, cv, parts, author=body["author"],
                conversation=cid, written_by=writer)
            new = cv.say(cid, body["author"], parts,
                         addressed_to=body.get("addressed_to", ()),
                         replies_to=body.get("replies_to"),
                         written_by=writer)
            _artifacts.record_submissions(
                corpus, cv, submitted, author=body["author"],
                conversation=cid, turn=new, written_by=writer)
            for t in body.get("topics", ()):
                cv.assign_topic(new, t)
            cv.record_act(
                actor=body["author"], act="turn-said",
                conversation=cid, turn=new,
                because=body.get("because"),
                # WHICH ACTION THE AUTHOR CHOSE, kept durably beside
                # the Turn. Without it, "was this meant as work?" is
                # answerable only by re-reading the prose later, which
                # is the inference this whole design refuses.
                detail={**({"action": action} if action else {}),
                        **({"chose": chose} if chose else {})}
                or None)
            # THE CLOSURE IS ITS OWN ACT, the house pattern for
            # closing an ask (`_answered_asks`): the decision's
            # `expectation-met`, by the owner, with their reason and
            # the reply that gave it. Nothing already recorded -- the
            # question, the decision, its options -- is touched.
            withdrawn = None
            if withdrawing:
                asked = cv._act(chose["expectation"])
                withdrawn = cv.record_act(
                    actor=body["author"], act="expectation-met",
                    conversation=asked["conversation"],
                    turn=cv.asked_on(asked),
                    caused_by=chose["expectation"], about=[new],
                    because=reason,
                    detail={"withdrawn": True, "reply": new})
            answered = None
            if answering:
                from mentis.conversation import DECISION_ANSWERED
                asked = cv._act(chose["expectation"])
                answered = cv.record_act(
                    actor=body["author"], act=DECISION_ANSWERED,
                    conversation=asked["conversation"],
                    turn=cv.asked_on(asked),
                    caused_by=chose["expectation"], about=[new],
                    because="answered by the person it was asked of",
                    detail={"reply": new,
                            **{k: chose[k] for k in ("option", "label",
                                                     "words")
                               if k in chose}})
            # THE OWNER'S CHOICE FOR EACH FINDING, recorded once, and
            # what they chose to pursue carried and started. A choice
            # made otherwise in the meantime refuses this whole
            # request. Pursuing is what the chosen option says it
            # does, so it starts work even when the reply itself only
            # records: the owner's choice is the instruction, not the
            # note beside it.
            # THE OWNER'S ANSWER TO A RECOVERY QUESTION: a request that
            # ended with nothing reported twice is retried (dispatched
            # again) or parked, as they chose (`dispatch.retry_if_chosen`).
            if chose and not withdrawing and chose.get("option") is not None:
                from mentis.web.dispatch import retry_if_chosen
                later.extend(retry_if_chosen(cv, chose, by=body["author"],
                                             turn=new))
            reconsidered = None
            if reconsidering:
                reconsidered = resolve_reconsideration_decision(
                    cv, chose["expectation"], chose=chose,
                    actor=body["author"], turn=new)
                if "error" in reconsidered:
                    raise _AnchorRefused(reconsidered)
                if not reconsidered["repeat"]:
                    reconsidered["started"] = pursue_chosen(
                        cv, reconsidered["pursued"],
                        by=body["author"],
                        decision=chose["expectation"],
                        enqueue=lambda **kw: later.append(kw))

            # THE TURN IS DURABLE BEFORE ANYTHING IS DISPATCHED, and it
            # stays durable whether or not a runtime ever answers.
            # Saying something to somebody is the record; a dispatch
            # is a consequence of it.
            #
            # RECORD ONLY STOPS HERE, and it stops here EXPLICITLY
            # rather than by there being nothing left to do. A note is
            # not an instruction and must never cost a runtime, so
            # anything a caller also sent is refused rather than
            # quietly honoured.
            if action == RECORD_ONLY:
                # `governed` names what governs WORK, and nothing
                # here is work: refused in words like the others.
                ignored = ([k for k in ("dispatch", "ask_mentis")
                            if (body.get(k) is not None if k == "ask_mentis"
                                else body.get(k))]
                           + (["governed"]
                              if body.get("governed") is not None
                              else []))
                out = {"turn": new, "number": cv.turn_number(new),
                       "action": action, "dispatched": 0,
                       "expectations": [],
                       "nothing_is_owed": True,
                       **({"refused": ignored,
                           "why": "record only records; it never "
                                  "dispatches"}
                          if ignored else {})}
            else:
                owed = []
                # Only an addressee the composer marked for execution
                # is run. An ordinary `@` mention addresses a person or
                # an agent WITHOUT asking for work, and the difference
                # has to come from the owner -- inferring "they meant
                # to dispatch" from a mention would make every mention
                # spend a runtime.
                authority = {}
                said_warnings = []
                for spec, plan, wreq in zip(body.get("dispatch", ()), plans,
                                            work_reqs):
                    exp = owe(cv, turn=new, spec=spec, plan=plan,
                              body=body, svc=agents, work_req=wreq)
                    said_warnings += [w for w in wreq.get("warnings") or ()
                                      if w not in said_warnings]
                    owed.append(exp)
                    authority[exp] = plan
                    later.append(dict(
                        conversation=cid, turn=new,
                        participant=spec["participant"],
                        # THE SAME FACTS AN ASK MENTIS INTAKE IS GIVEN
                        # (continuity correction 4): what the same person
                        # already has being carried here, so a follow-up
                        # about it is handed over, not carried twice.
                        work=(spec.get("work") or body.get("text", ""))
                        + already_carried(cv, cid, body["author"],
                                          besides=exp, turn=new,
                                          continues=plan.get("continues")),
                        runtime=spec.get("runtime"),
                        model=spec.get("model"),
                        effort=spec.get("effort"),
                        # WHAT `owe` RESOLVED AND RECORDED: the Persona
                        # chosen, the designated one, or none.
                        persona=recorded_persona(cv, exp),
                        new_instance=bool(spec.get("new_instance")),
                        difficulty=spec.get("difficulty") or "ordinary",
                        requires=spec.get("requires") or (),
                        expectation=exp,
                        because="the author addressed this work to "
                                "them here",
                        **({"deadline_s": spec["deadline_s"]}
                           if "deadline_s" in spec else {})))

                out = {"turn": new, "number": cv.turn_number(new),
                       "action": action,
                       "dispatched": len(body.get("dispatch", ())),
                       "expectations": owed, "authority": authority,
                       **({"requirement_warnings": said_warnings}
                          if said_warnings else {})}
                if action == ASK_MENTIS:
                    out.update(ask_mentis(
                        cv, conversation=cid, turn=new,
                        author=body["author"],
                        work=body.get("text") or "",
                        because=body.get("because"),
                        requires=body.get("requires") or (),
                        governed=body.get("governed"),
                        permissions=intake_permissions,
                        enqueue=lambda **kw: later.append(kw),
                        # NOT ON A MAGNET'S CONVERSATION: its requests come
                        # through the managed door, and stay as they are.
                        attach=not _managed
                        and not MC.association(cv, cid)
                        # A DECISION ANSWER resumes through its own path
                        # (`resume_closed_form`), never also as a follow-up.
                        and not chose))
            if reconsidered:
                out["reconsidered"] = reconsidered
            if withdrawn:
                out["withdrawn"] = {"expectation": chose["expectation"],
                                    "act": withdrawn}
            if answered:
                out["answered"] = {"expectation": chose["expectation"],
                                   "act": answered}
            # THE LAST QUESTION OF A FORM CLOSING RESUMES THE WORK THAT
            # ASKED IT, once, through the one resumption path. Claimed
            # inside this transaction, after anything this reply itself
            # continues was owed -- so a reply that also continues the work
            # is that work running, and does not resume it a second time.
            if answered or (withdrawn and (cv._act(chose["expectation"])[
                    "detail"] or {}).get("form")):
                resumed = resume_closed_form(
                    cv, chose["expectation"],
                    enqueue=lambda **kw: later.append(kw))
                if resumed:
                    out["resumed"] = resumed
            # AND A CLAIM OF MET THE OPEN QUESTION WAS HOLDING (`completion`,
            # rule 2) is reconciled again, now that it is answered: a form's
            # question chosen or withdrawn, or a decision asked as its own
            # Turn answered by this reply. AFTER resumption: an answer that
            # continues the work leaves the claim to the run it starts.
            cleared = ([chose["expectation"]] if answered or withdrawn
                       else [])
            if body.get("replies_to"):
                cleared += [a["id"] for a in cv.history(
                    turn=body["replies_to"])
                    if a["act"] == "expectation-recorded"
                    and (a.get("detail") or {}).get("expects") == "decision"]
            if cleared:
                from mentis.operational import completion as _completion
                for e in dict.fromkeys(cleared):
                    _completion.reconcile_held_by_quietly(cv, e)
            # THE KEY ANSWERS FOR THE WHOLE REQUEST, so it is written
            # last, beside everything it answers for, and a retry is
            # given back exactly the response this one gives.
            if op:
                _anchors.record_outcome(cv, body["author"], op,
                                        keyed_request, out,
                                        conversation=cid)
    except _AnchorRefused as refused:
        return refused.refusal, []
    # STARTED ONLY ONCE ALL OF IT IS DURABLE, by the caller. `dispatch_soon`
    # starts a thread and records its own failures, so what is owed is never
    # left without either a run or a recorded reason there is none.
    return out, later


# -- addressing an existing post ------------------------------------------------

def address(cv, corpus, tid, body, *, by, agents) -> tuple[dict, list]:
    """Record late addressing; an explicit ask also owes and dispatches work.

    `by` is who the record will say did it, already checked by the door
    (`mentis.web._attributed`). `agents` is the agent service: asking for work
    with none attached is refused before anything is written."""
    from mentis.conversation import anchors
    from mentis.conversation.versions import (Refused, flow_text,
                                              inert_refusal, presented)

    action = body.get("action") or RECORD_ONLY
    if action not in (RECORD_ONLY, ASK_PARTICIPANT):
        return {"error": "address action is record-only or ask-participant"}, []
    op = body.get("op")
    if action == ASK_PARTICIPANT and not op:
        return {"error": "sending an existing turn needs an operation key"}, []
    request = {"route": "address", "turn": tid,
               **{k: body.get(k) for k in ("participant", "because", "action")}}
    try:
        with corpus.atomic():
            if op:
                prior = anchors.prior_outcome(cv, by, op, request)
                if prior is not None:
                    return prior, []
            from mentis.fluid import message_context as MC
            try:
                managed = MC.accepted(cv, turn=tid)
            except Refused as exc:
                return exc.refusal, []
            if managed and by != managed["author"]:
                return {"error": "only the recorded owner may address this managed request",
                        "status": 403, "refused": True}, []
            refusal = inert_refusal(corpus, tid, body.get("participant"))
            if refusal:
                return refusal, []
            cid = cv.conversation_of(tid)
            entries = corpus.read([tid])
            if not cid or not entries or not cv._is(entries[0], "contribution"):
                return {"error": "that is not a turn in a conversation"}, []
            participant = body.get("participant")
            people = corpus.read([participant]) if isinstance(participant, str) else []
            if not people or not cv._is(people[0], "participant"):
                return {"error": "addressing needs a known participant"}, []
            if action == ASK_PARTICIPANT and agents is None:
                return {"error": "no agent service is attached to this server"}, []
            act = cv.address_turn(tid, participant, by=by,
                                  because=body.get("because"))
            out = {"operational_act": act, "addressees": cv.addressees_of(tid),
                   "dispatched": 0}
            if action == ASK_PARTICIPANT:
                entry = presented(corpus, entries[0])
                work = MC.words(cv, managed) if managed else flow_text(entry["body"].get("parts"))
                if body.get("because"):
                    work += "\n\nRequest from the sender:\n" + body["because"]
                plan = continuation(cv, {"participant": participant},
                                    author=by, replying_to=None)
                exp = owe(cv, turn=tid, spec={"participant": participant},
                          plan=plan, body={"author": by,
                                           "because": body.get("because")},
                          svc=agents)
                out.update(dispatched=1, expectation=exp)
            if op:
                anchors.record_outcome(cv, by, op, request, out,
                                       conversation=cid)
    except Refused as refused:
        return refused.refusal, []
    if action == ASK_PARTICIPANT:
        return out, [dict(
            conversation=cid, turn=tid, participant=participant,
            work=work, expectation=exp, persona=recorded_persona(cv, exp),
            because="the sender asked this participant to act on an existing turn")]
    return out, []


# -- what the operations are made of -------------------------------------------

def chosen(cv, corpus, chose, *, replies_to) -> dict:
    """Which offered alternative a reply chose, or why that cannot be said.

    Read from the expectation's own recorded options and nothing else: the
    reply must answer the Turn that asked, and the option must be one that
    Turn's decision actually carried, at that position and with that label.
    """
    if not isinstance(chose, dict):
        return {"error": "a choice names the expectation and the option"}
    exp_id, index = chose.get("expectation"), chose.get("option")
    rows = [a for a in corpus.operational()
            if a["id"] == exp_id and a["act"] == "expectation-recorded"]
    if not rows:
        return {"error": "there is no such decision to choose an answer to",
                "expectation": exp_id}
    exp = rows[0]
    # WHERE IT WAS ASKED, which the reply must answer: the decision's own
    # Turn, or for a question of a decision form the form's post -- None
    # while the form is on no post yet, when the answer is a reply to
    # nothing (P7). For every decision asked as its own Turn this is
    # `exp["turn"]`, exactly as before.
    asked_in = cv.asked_on(exp)
    form = (exp.get("detail") or {}).get("form")
    # WITHDRAWING IS THE OTHER THING A REPLY TO A DECISION CAN SAY: that it is
    # closed without an answer. It names no option, so it needs none to have
    # been offered; who may say it, and whether it is still open, is
    # `withdrawal_refusal`'s to check.
    if chose.get("withdraw") is not None:
        if chose.get("withdraw") is not True:
            return {"error": "withdraw is true, or absent",
                    "expectation": exp_id}
        if any(chose.get(k) is not None
               for k in ("option", "label", "selections")):
            return {"error": "a withdrawal chooses no option",
                    "expectation": exp_id}
        # a decision, or input somebody was asked for (`request_input`)
        from mentis.conversation import ASKED_UNDER_WORK
        if (exp.get("detail") or {}).get("expects") not in ASKED_UNDER_WORK:
            return {"error": "only a decision can be withdrawn, or input "
                             "you were asked for",
                    "expectation": exp_id}
        if replies_to != asked_in:
            return {"error": "a withdrawal answers the Turn that asked for "
                             "the decision",
                    "expectation": exp_id, "asked_in": asked_in}
        return {"expectation": exp_id, "withdraw": True}
    options = (exp.get("detail") or {}).get("options")
    # A QUESTION OF A DECISION FORM IS ANSWERED BY NAMING IT: with one of its
    # options, or with no option at all, in the owner's own words (the
    # reply's text). That is the only way it is answered (P7).
    if form and chose.get("option") is None and chose.get("label") is None:
        if chose.get("selections") is not None:
            return {"error": "that decision offered no findings to choose "
                             "for", "expectation": exp_id}
        if replies_to != asked_in:
            return {"error": "an answer answers the post that asked for it",
                    "expectation": exp_id, "asked_in": asked_in}
        return {"expectation": exp_id, "words": True}
    if not options:
        return {"error": "that decision offered no options, so there is "
                         "nothing to choose; answer it in your own words",
                "expectation": exp_id}
    if replies_to != asked_in:
        return {"error": "a choice answers the Turn that asked for it",
                "expectation": exp_id, "asked_in": asked_in}
    if not isinstance(index, int) or isinstance(index, bool) \
            or not 0 <= index < len(options):
        return {"error": "that is not one of the options offered",
                "offered": len(options)}
    label = options[index]["label"]
    if chose.get("label") is not None and chose.get("label") != label:
        return {"error": "the option at that position is not the one named",
                "offered": label}
    # WHAT THE OWNER CHOSE FOR EACH FINDING, where the option asks for that.
    # Only a reconsideration offers findings; whose they are and which were
    # offered is checked against it (`reconsideration_choices`).
    if chose.get("selections") is not None:
        if not (exp.get("detail") or {}).get("reconsideration"):
            return {"error": "that decision offered no findings to choose "
                             "for", "expectation": exp_id}
        return {"expectation": exp_id, "option": index, "label": label,
                "selections": chose["selections"]}
    return {"expectation": exp_id, "option": index, "label": label}


def withdrawal_refusal(cv, exp_id, *, author, reason) -> dict | None:
    """Why this author may not withdraw this decision now, or None.

    ONLY THE PERSON IT WAS ASKED OF, ONLY WHILE IT IS OPEN, AND ONLY WITH A
    REASON. Read from the expectation's own state; asked before anything is
    written and again under the write lock.
    """
    st = cv.expectation_state(exp_id)
    if not author or author != st["expected_of"]:
        return {"error": "only the person this decision was asked of can "
                         "withdraw it", "expectation": exp_id,
                "asked_of": st["expected_of"]}
    if st["response_present"]:
        return {"error": "this decision is already closed, so there is "
                         "nothing to withdraw", "expectation": exp_id,
                **({"withdrawn": st["withdrawn"]["act"]}
                   if st["withdrawn"] else {})}
    if not (reason or "").strip():
        return {"error": "withdrawing needs a reason: say why in your reply",
                "expectation": exp_id}
    return None


def form_answer_refusal(cv, chose, *, author, text) -> dict | None:
    """Why this author may not answer this question of a decision form now,
    or None. The person it was asked of, while it is open; in their own
    words only with words."""
    exp_id = chose["expectation"]
    st = cv.expectation_state(exp_id)
    if not author or author != st["expected_of"]:
        return {"error": "only the person this decision was asked of can "
                         "answer it", "expectation": exp_id,
                "asked_of": st["expected_of"]}
    if st.get("lapsed"):
        # A LATE ANSWER TO A RUN'S PERMISSION QUESTION reaches no run: the
        # wait that would have taken it is over. Refused, so nothing is
        # recorded as allowed for work that can no longer use it.
        return {"error": "this question is no longer asked: "
                         + (st["lapsed"].get("because") or "its run no "
                            "longer waits for an answer")
                         .removeprefix("no longer asked: "),
                "expectation": exp_id, "lapsed": st["lapsed"]["act"]}
    if st["response_present"]:
        return {"error": "this question is already closed, so it cannot be "
                         "answered again", "expectation": exp_id,
                **({"answered": st["answer"]["reply"]} if st.get("answer")
                   else {}),
                **({"withdrawn": st["withdrawn"]["act"]}
                   if st["withdrawn"] else {})}
    if chose.get("words") and not (text or "").strip():
        return {"error": "an answer in your own words needs the words: say "
                         "it in your reply, or choose one of the options",
                "expectation": exp_id}
    return None


#: How an answer in the owner's own words begins when it is itself a question.
_ASKING = ("how", "what", "why", "which", "where", "can", "could")


def asks_back(words) -> bool:
    """Whether the owner's own words read as a question back to the asker:
    they end with "?" or begin with how/what/why/which/where/can/could.
    Advisory only (C5): it decides nothing about the answer."""
    w = " ".join((words or "").split())
    if not w:
        return False
    first = w.split(" ", 1)[0].strip(",:;.!").casefold()
    return w.endswith("?") or first in _ASKING


#: How much of the owner's own words a restate quotes (`OWNER_SAID_MAX` in
#: the server's `resumption.rs`).
OWNER_SAID_MAX = 2000


def _owner_words(words, reply=None) -> str:
    """The owner's own words as a restate quotes them (`resumption::owner_words`):
    stripped, and cut at `OWNER_SAID_MAX` characters with the cut said, naming
    the reply Turn that holds the rest."""
    words = (words or "").strip()
    if len(words) <= OWNER_SAID_MAX:
        return words
    rest = f"; resolve {reply} for the rest" if reply else ""
    return (f"{words[:OWNER_SAID_MAX]}\u2026 [cut at {OWNER_SAID_MAX} of "
            f"{len(words)} characters{rest}]")


def unanswerable_as_asked(cv, form) -> list[dict]:
    """THE QUESTIONS OF A CLOSED FORM THE OWNER COULD NOT ACT ON AS ASKED
    (C5): each withdrawn with a reason, and each answered in their own words
    that ask back. Read from the record when the form closes; nothing new is
    recorded for it beyond the resumption act's own event."""
    from mentis.conversation.versions import flow_text
    out = []
    for q in form.get("questions") or ():
        w, a = q.get("withdrawn"), q.get("answer")
        if isinstance(w, dict) and (w.get("because") or "").strip():
            out.append({"question": q["expectation"], "why": "withdrawn",
                        "owner_said": _owner_words(w["because"], w.get("reply"))})
        elif a and a.get("words") and a.get("reply"):
            got = cv.corpus.read([a["reply"]])
            said = flow_text(((got[0].get("body") or {}) if got else {}).get("parts"))
            if asks_back(said):
                out.append({"question": q["expectation"], "why": "asked-back",
                            "owner_said": _owner_words(said, a["reply"])})
    return out


def resume_closed_form(cv, exp_id, *, enqueue) -> list[str]:
    """If this question's decision form is now closed -- every question
    answered or withdrawn -- resume the work that asked it, once
    (`claim_resumption`, whose own act is its guard). Its dispatch is
    handed to `enqueue`, to start once everything is durable. Returns the
    `work-resumed` acts written: none while a question is open."""
    exp = cv._act(exp_id)
    fid = (exp.get("detail") or {}).get("form") if exp else None
    form = cv.decision_form(fid) if fid else None
    if not form or not form["closed"] or not form["request"]:
        return []
    # A CHILD THAT ASKED AND HAS ALREADY RETURNED IS NOT RE-RUN BY THE
    # ANSWER. Its run is over and what it returned is its parent's to judge;
    # re-running it beside work its siblings still carry is what happened in
    # the Quiet run (2026-11-06). The work it returns to is resumed instead,
    # through the same `claim_resumption`, so it waits while anything it
    # waits on -- a sibling still running, another open question -- is
    # outstanding. An asker still live, or that returns to nobody, is
    # resumed as before.
    request = form["request"]
    target = request
    exp_req = cv._act(request)
    returns_to = (exp_req.get("caused_by")
                  if exp_req and (exp_req.get("detail") or {}).get("returns_to")
                  else None)
    # Its LATEST run returned: a later failure, a run going or one about to
    # start is not a return (`_child_state`).
    # Not split into "paused on its question" and "finished and also asked":
    # the record holds no difference -- both are a result-returned with the
    # question open, `fulfils` is refused while it is open, and
    # `awaited_state` calls both paused -- so a returned child's answer
    # always goes to the work it returns to.
    returned = bool(returns_to) and cv._child_state(
        request)["state"] == "returned"
    if returned:
        target = returns_to
    restate = unanswerable_as_asked(cv, form)
    act = cv.claim_resumption(target, event={
        "kind": "decision-form-closed", "form": fid, "expectation": exp_id,
        # WHICH DECISION CLOSED, and whose it was: the form, the question
        # whose answer closed it, and the request that asked it.
        "asked_by": request, "question": exp_id,
        "resumes": "parent" if returned else "asker",
        # AND WHICH OF ITS QUESTIONS THE OWNER COULD NOT ACT ON AS ASKED (C5),
        # so the resumed run is told to restate them in full.
        **({"restate": restate} if restate else {})})
    if act is None:
        return []
    from mentis.web.dispatch import resume_dispatch
    enqueue(**resume_dispatch(cv, target, act))
    return [act]


def pursue_chosen(cv, findings, *, by, decision, enqueue) -> list[dict]:
    """The owner chose to pursue these findings: each is carried and started.

    AS ITSELF AND AS ITS OWN WORK. The finding is assigned where it stands --
    the same expectation, Turn and discovery -- to the carrier designated for
    requests addressed to nobody, and dispatched as any such request is. It is
    its own trunk (`operational.trunk_of` stops at a finding), so it finishes,
    and is reconsidered, on its own; nothing ties it to the work it was found
    under unless somebody declares a wait. Assigned only while nobody carries
    it, inside the caller's transaction, so it is started once. With nobody
    designated it stays chosen and unassigned, for whoever coordinates.
    """
    from mentis.operational import finding_words
    designated = cv.intake_carrier()
    out = []
    for f in findings:
        if cv.assigned_carrier(f)["carrier"] is not None:
            continue
        if not designated["resolved"]:
            out.append({"expectation": f, "assigned": False,
                        "why_not": designated["detail"]})
            continue
        exp = cv._act(f)
        carrier, persona = designated["participant"], designated["persona"]
        if carrier not in cv.participants(exp["conversation"]):
            cv.join(carrier, exp["conversation"], attributed_to=by)
        cv.assign(f, carrier, by=by,
                  because="the owner chose to pursue this finding",
                  detail={"designation": designated["designation"],
                          "persona": persona, "chosen_in": decision})
        enqueue(conversation=exp["conversation"], turn=exp["turn"],
                participant=carrier, persona=persona,
                work=finding_words(cv, f) or "the finding this Turn records",
                requires=tuple(dict.fromkeys(
                    (*INTAKE_REQUIRES, *(exp["detail"].get("requires") or ())))),
                expectation=f, because="the owner chose to pursue this finding")
        out.append({"expectation": f, "assigned": True, "carrier": carrier})
    return out


def ask_mentis_permissions(raw) -> dict:
    """Validate the bounded Ask Mentis transport with the existing validators.

    Absent coordination retains legacy intake authority; explicit false records
    an empty authority result at assignment. Task Gravity is the same concrete
    value a named request carries. Run consent is retired (`ConsentRetired`).
    """
    if not isinstance(raw, dict):
        raise ValueError("ask_mentis is an object of coordinate and follow_up")
    unknown = set(raw) - {"consent", "coordinate", "follow_up", "reach"}
    if unknown:
        raise ValueError(f"unknown ask_mentis fields: {sorted(unknown)}")
    if "consent" in raw:                       # its presence alone, even null
        raise ConsentRetired(CONSENT_RETIRED)
    out = {}
    if "reach" in raw:
        if raw["reach"] != "work":
            raise ValueError("ask_mentis reach can only narrow artifacts to work")
        out["reach"] = "work"
    if "coordinate" in raw:
        if not isinstance(raw["coordinate"], bool):
            raise ValueError("ask_mentis coordinate is true or false, or absent")
        out["coordinate"] = raw["coordinate"]
    if "follow_up" in raw:
        from mentis.operational import follow_up_value
        follow_up = raw["follow_up"]
        if isinstance(follow_up, dict) and set(follow_up) - {"depth"}:
            raise ValueError("ask_mentis follow_up object carries only depth")
        out["follow_up"] = follow_up_value(follow_up)
    return out


def ask_mentis(cv, *, conversation, turn, author, work, because=None,
               requires=(), governed=None, permissions=None, enqueue,
               attach=True) -> dict:
    """Record what is owed, then assign and dispatch it -- in that order.

    THE ORDER IS THE DESIGN. The expectation is written FIRST and UNASSIGNED, so
    a request survives everything that can go wrong after it: no designation, no
    eligible runtime, a summon that throws. In every one of those the record
    still says something is owed, to whom it is owed, and why nobody is carrying
    it. Nothing here can leave a request invisible.

    AND NOTHING HERE IS A DECISION ABOUT THE WORK. It resolves one designation
    and dispatches it. What to do with the request -- answer it, continue with
    somebody, give it a Topic, delegate it, assemble two people -- is judgment
    the carrier exercises while carrying it, under its own governed Persona. This
    function has no opinion about any of that, and adding one would be the
    workflow engine the whole design refuses.

    THE SECOND HALF IS `carry_unaddressed`, shared with `resume_intake`, so a
    request intake could not assign is carried later by exactly the code that
    would have carried it then.

    `governed` IS WHAT THE OWNER SAID GOVERNS THIS WORK, by reference, exactly
    as an ask-participant spec carries it: recorded on the request, so the
    carrier's run -- first, resumed, or carried late by `resume_intake` -- is
    composed against what stands when it runs (`dispatch._governed_for`).
    PRESENT MEANS ANSWERED: `[]` says nothing governs this work, and None says
    nothing was said. Existence and deletion are checked by `post` before
    anything is written, as they are for a spec.

    `enqueue` is handed the dispatch; `post` collects it and its caller starts
    it once the Turn's transaction commits.
    """
    # ADDED TO, NEVER REPLACED. This was `requires or INTAKE_REQUIRES`, so a
    # request naming any requirement of its own REPLACED the hard one -- and a
    # carrier could be dispatched to a runtime that cannot call the Mentis tools
    # at all, which is the one thing carrying an unaddressed request cannot do
    # without. Found by both reviewers.
    asked = tuple(dict.fromkeys(tuple(INTAKE_REQUIRES) + tuple(requires or ())))
    # THE POST IT REPLIES TO, as `owe` records it (`threads.in_reply_to`).
    from mentis.conversation import threads as _threads
    replied = _threads.in_reply_to(cv, _threads.replies_to_of(cv, turn))
    expectation = cv.expect(
        turn, of=None, kind="result", by=author, because=because,
        requires=asked,
        detail=({**(permissions or {}),
                 **({"governed": [str(g) for g in governed if g]}
                    if governed is not None else {}),
                 **({"in_reply_to": replied} if replied else {})} or None))
    out = {"expectation": expectation, "expectations": [expectation]}

    # A REPLY TO WORK ALREADY BEING CARRIED IS HANDED TO IT HERE, when the
    # record leaves nothing to judge (`follow_up_target`): it used to be left
    # to the new request's carrier, which sometimes carried the owner's
    # constraint as separate work while the work it constrained ran on.
    # NOT WHEN THE OWNER SAID SOMETHING OF THIS REQUEST AN ATTACHED ONE DOES
    # NOT CARRY ON: what governs it, its reach, or its coordination. Their
    # follow-up permission does carry.
    if attach and governed is None and not (
            set(permissions or ()) & {"reach", "coordinate"}):
        target = follow_up_target(cv, expectation, replied,
                                  conversation=conversation, author=author)
        if target:
            handed = attach_at_posting(cv, expectation, target,
                                       enqueue=enqueue)
            if handed:
                out.update(handed)
                return out

    designated = cv.intake_carrier()
    if not designated["resolved"]:
        # UNRESOLVED IS RECORDED, NOT GUESSED AT. Not the first Participant, not
        # the most recently active, not the newest designation of several: each
        # of those would be Mentis making a choice the owner has not made. The
        # expectation stays owed and visible with the reason attached, and
        # `resume_intake` carries it once a designation resolves.
        act = cv.record_act(
            actor=author, act="assignment-unresolved", conversation=conversation,
            turn=turn, caused_by=expectation,
            because=designated["detail"],
            detail={"reason": designated["reason"],
                    "candidates": designated.get("candidates") or []})
        out.update({"assigned": False, "why_not": designated["detail"],
                    "reason": designated["reason"], "act": act,
                    "unresolved": True})
        return out

    out.update(carry_unaddressed(
        cv, designated, conversation=conversation, turn=turn, author=author,
        expectation=expectation, work=work, requires=asked, enqueue=enqueue))
    return out


def follow_up_target(cv, request, replied, *, conversation, author):
    """The one open request this new one is unambiguously a follow-up to, or
    None.

    Read only from what posting recorded (`threads.in_reply_to`): the post it
    replies to and the requests that post belongs to. Kept are requests
    somebody asked for -- not work delegated under one, nor a decision or an
    input -- that `author` asked in this Conversation, that somebody carries,
    that are not met, withdrawn or stopped by the owner. Exactly one, or None:
    two candidates, or none, are the carrier's to judge as before, with
    `attach_follow_up`. And only for a new request nothing hangs off yet."""
    requests = list((replied or {}).get("requests") or ())
    if not requests:
        return None
    from mentis.operational import owner_stop as _owner_stop
    kept = []
    for r in requests:
        if r == request or r in kept:
            continue
        a = cv._act(r)
        if (not a or a["act"] != "expectation-recorded" or a.get("caused_by")
                or a.get("conversation") != conversation
                or a.get("actor") != author
                or (a.get("detail") or {}).get("expects") in (
                    "decision", "input")):
            continue
        state = cv.expectation_state(r)
        if (state["satisfied_by"] or state["withdrawn"]
                or not cv.assigned_carrier(r)["carrier"]
                or _owner_stop.parked_over(cv, r)):
            continue
        kept.append(r)
    if len(kept) != 1:
        return None
    if request is not None and (cv.follow_ups(request) or any(
            a["act"] in ("expectation-recorded", "work-awaited")
            for a in cv._children(request))):
        return None
    return kept[0]


def attach_at_posting(cv, request, work, *, enqueue) -> dict | None:
    """Hand `request` to `work` as its carrier would with `attach_follow_up`,
    and resume that carrier with it -- or, while it runs, leave it to be shown
    to that run (`follow_ups_unseen`). None, with nothing written, when
    `attach_follow_up` refuses."""
    got = cv.attach_follow_up(
        request, work, by="mentis",
        because="the owner's reply to the post of open work they asked for, "
                "handed to that work's carrier when posted")
    if "error" in got:
        return None
    resumed = cv.claim_resumption(work, event={
        "kind": "follow-up", "request": request,
        "attached": got["attached"]})
    if resumed:
        from mentis.web.dispatch import resume_dispatch
        enqueue(**resume_dispatch(cv, work, resumed))
    return {"assigned": False, "attached_to": work,
            "attached": got["attached"], "met": got["met"],
            "carrier": got["carrier"], "alias": cv.alias(got["carrier"]),
            "resumed": resumed}


def carry_unaddressed(cv, designated, *, conversation, turn, author,
                      expectation, work, requires, enqueue,
                      assign_detail=None) -> dict:
    """Assign an unassigned request to the designated carrier, and dispatch it.

    THE REMAINING HALF OF `ask_mentis`, and the only copy of it: called with
    the expectation recorded and `designated` resolved, when a request is
    posted and again by `resume_intake` for one intake could not assign then.
    Writes only; `enqueue` is handed the dispatch and decides when it starts.
    """
    carrier, persona = designated["participant"], designated["persona"]
    # Joining is idempotent, so a brand-new Conversation needs no setting up:
    # this is the whole of what "works in a Conversation with no prior carrier
    # configuration" required.
    if carrier not in cv.participants(conversation):
        cv.join(carrier, conversation, attributed_to=author)
    assignment = cv.assign(
        expectation, carrier, by=author,
        because=f"designated to carry requests addressed to nobody "
                f"({designated['designation']})",
        detail={"designation": designated["designation"], "persona": persona,
                **(assign_detail or {})})

    # WHAT THIS REQUEST MAY ORGANISE, RECORDED AS A FACT ABOUT THE REQUEST. It
    # used to ride only on the grant this dispatch minted, which died with the
    # run -- so continuing the same work later reached a Participant with no
    # authority at all. It belongs to THIS request: not to the Participant, not
    # to its Persona, and not to anybody it delegates to. Superseding the
    # designation that chose the carrier affects the NEXT assignment, not this.
    # Organising operations and authority to coordinate (`worker.AUTHORITY`),
    # never the `delegate` capability every run holds anyway.
    from mentis.worker import AUTHORITY
    coordinate = (cv._act(expectation)["detail"] or {}).get("coordinate")
    cv.grant_authority(
        expectation, [] if coordinate is False else AUTHORITY,
        by=author, source="unaddressed-request",
        origin=designated["designation"],
        because=("the owner declined coordination for this request"
                 if coordinate is False else
                 "carries a request addressed to nobody, which is organising work"))
    # WHAT THE SAME PERSON ALREADY HAS BEING CARRIED HERE, said as facts, so
    # the carrier can tell a follow-up about that work from a separate request
    # (`attach_follow_up`) without having to go looking for it.
    work += already_carried(cv, conversation, author, besides=expectation,
                            turn=turn)
    enqueue(conversation=conversation, turn=turn, participant=carrier,
            work=work, persona=persona, requires=requires,
            expectation=expectation,
            because="assigned as the carrier designated for unaddressed "
                    "requests")
    return {"assigned": True, "carrier": carrier,
            "alias": designated["alias"], "persona": persona,
            "designation": designated["designation"],
            "assignment": assignment}


def already_carried(cv, conversation, author, *, besides, turn=None,
                    continues=None) -> str:
    """WHAT THE SAME PERSON ALREADY HAS BEING CARRIED HERE, said as facts, so
    the carrier can tell a follow-up about that work from a separate request
    (`attach_follow_up`) without having to go looking for it. '' when
    nothing is. Said on an Ask Mentis intake and on a directly addressed
    request alike (continuity correction 4).

    AN EARLIER ROUND THE OWNER HAS SINCE REPLIED PAST SAYS SO
    (`threads.owner_replied_later`): it is still open, and it is not a fresh
    pending choice."""
    from mentis.conversation import threads
    # NOT WHAT THIS SAME POST ASKED OF SOMEBODY ELSE: a post dispatching two
    # Participants is one request of the owner's, not a follow-up to itself.
    already = [r for r in cv.open_requests_by(conversation, author,
                                              besides=besides)
               if (not turn or r["turn"] != turn)
               and r["expectation"] != continues]
    if not already:
        return ""
    from mentis.conversation.owner import _owner
    owner = _owner(cv)
    # BOUNDED (review R6): newest first, at most ALREADY_ROWS lines and
    # ALREADY_CHARS characters of them; how many more there are is said, with
    # where to list them all.
    already = sorted(already, key=lambda r: r.get("at") or 0, reverse=True)
    lines, used = [], 0
    for r in already[:ALREADY_ROWS]:
        later = (threads.owner_replied_later(cv, r["expectation"], owner)
                 if owner and owner == author else None)
        line = (f"- request {r['expectation']}"
                + (f" (#{r['number']})" if r["number"] else "")
                + f", carried by {cv.alias(r['carrier']) or r['carrier']}"
                + f": {_first_words(cv, r['turn'])}"
                + (f" [{threads.replied_words(later)}: the owner has since "
                   f"replied to a later round of this work]" if later else ""))
        if lines and used + len(line) > ALREADY_CHARS:
            break
        lines.append(line)
        used += len(line) + 1
    left = len(already) - len(lines)
    if left:
        lines.append(f"- and {left} more not shown (older); "
                     f"work_overview conversation={conversation} lists them all")
    return ("\n\nAlready being carried in this Conversation for the same "
            "person, newest first (a follow-up about one of these is handed "
            "to it with attach_follow_up; a separate request is carried as "
            "its own):\n"
            + "\n".join(lines))


#: The most rows, and characters of rows, the "already being carried" list
#: puts in a prompt (review R6).
ALREADY_ROWS = 8
ALREADY_CHARS = 2400


def _first_words(cv, turn, limit=160) -> str:
    """The opening words of a Turn, on one line, for a list of requests."""
    from mentis.conversation.versions import flow_text
    try:
        got = cv._c.read([turn])
    except Exception:                                     # noqa: BLE001
        return ""
    said = " ".join(flow_text((got[0].get("body") or {}).get("parts")).split()
                    ) if got else ""
    return said if len(said) <= limit else said[:limit - 1] + "…"


def continued_request(cv, replying_to, carrier) -> str | None:
    """The request whose result this reply answers, when that result was the
    SAME carrier's -- so continuing somebody's work keeps the runtime it was
    bound to. Read from the record (the result's run and what it carried),
    never from names. None when the reply answers anything else."""
    if not replying_to:
        return None
    for a in cv.history(turn=replying_to):
        if a["act"] != "result-returned" or a["actor"] != carrier:
            continue
        try:
            started = cv._act(a["caused_by"]) if a.get("caused_by") else None
        except Exception:                                # noqa: BLE001
            started = None
        if started and started.get("caused_by"):
            return started["caused_by"]
    return None


def handed_over_request(cv, replying_to, addressee) -> str | None:
    """The request a replied-to post belongs to, when the reply continues none
    by `continuation` or `continued_request`: a result put to another
    Participant, or a post of work that granted nothing. Only the lineage
    follows it, so the owner's earlier words stay told: no authority, runtime,
    Workflow or activity comes with it. What the post answered comes before
    what it asked for; a post that answered several names none of them."""
    from mentis.conversation.threads import requests_of_post
    requests = requests_of_post(cv, replying_to) if replying_to else []
    answered = [r["expectation"] for r in requests if r["role"] == "answered"]
    if answered:
        return answered[0] if len(answered) == 1 else None
    # Several recorded on one post are the same words put to several
    # Participants: the addressee's own, where one is theirs.
    for r in requests:
        if cv.assigned_carrier(r["expectation"])["carrier"] == addressee:
            return r["expectation"]
    return requests[0]["expectation"] if requests else None


#: What a dispatch spec says to choose explicitly no Persona. Absent or null
#: is "nothing chosen" and is a different answer.
NO_PERSONA = "none"


def addressed_persona(cv, spec, *, by_owner: bool = True) -> dict:
    """Which Persona a directly addressed Participant works as, and why.

    OWNER RULING 2026-10-29: directly addressing a participant uses its
    designated Persona unless the owner explicitly selects another, for every
    participant. So `persona` in a dispatch spec is read as:

      absent or null -> the Participant's designated Persona
                        (`Conversations.designated_persona`), `persona_from`
                        "designation" or "intake"; when none resolves, no
                        Persona, "unresolved", with `persona_why`;
      "none"         -> explicitly no Persona, "none-chosen";
      a Persona id   -> that Persona, "chosen".

    Returned as the keys recorded on the request: `persona` (None for none)
    and `persona_from`, plus `persona_why` when unresolved. Resolved once, in
    `owe`; resume, retry and intake never come here.
    """
    chosen = spec.get("persona")
    if isinstance(chosen, str):
        chosen = chosen.strip() or None
    if chosen == NO_PERSONA:
        return {"persona": None, "persona_from": "none-chosen"}
    if chosen:
        return {"persona": chosen, "persona_from": "chosen"}
    # THE OWNER'S ADDRESSING ONLY: the ruling is about what the owner does
    # when they address someone. A post by anyone else dispatches as before,
    # with no Persona it did not name (found by the independent review).
    if not by_owner:
        return {}
    got = cv.designated_persona(spec["participant"])
    if got["resolved"]:
        return {"persona": got["persona"], "persona_from": got["source"]}
    return {"persona": None, "persona_from": "unresolved",
            "persona_why": got["why"]}


def recorded_persona(cv, expectation) -> str | None:
    """The Persona `owe` recorded on this request, or None."""
    return ((cv._act(expectation) or {}).get("detail") or {}).get("persona")


def carried_governed(cv, continued) -> list[str]:
    """The Workflows the request `continued` names as governing it, for a
    continuation of it to carry (owner's scope item 6, 2026-10-29), with its
    step (delivery correction R4).

    ONLY A WORKFLOW IS CARRIED: material whose Kind's `form` declares an
    `activities` input -- the same test `delegate` uses to refuse handing a
    Workflow on in `governed`. A Discipline or other material named for the
    earlier request was the owner's answer for THAT work and is not assumed
    for this one. Read
    with `governed_named`, so what was named, assigned or itself carried is
    what carries on; nothing is resolved or standing-checked here, because the
    composer asks that at delivery. The Rust twin is
    `agent_post_reply::carried_governed`."""
    from mentis.conversation import ROW_GROUP, fields_with_input
    out = []
    for ref in cv.governed_named(continued):
        got = cv.corpus.read([ref]) if ref else []
        kind = (got[0].get("definition") or {}).get("name") if got else None
        if (kind and ref not in out
                and fields_with_input(cv.corpus, kind, ROW_GROUP)):
            out.append(ref)
    return out


def spec_requirements(cv, spec, plan, *, replying_to=None,
                      conversation=None) -> dict:
    """What one dispatch's work requires (`dispatch.work_requirements`):
    `{"requirements", "warnings"}`, or `{"error"}` in words the author can act
    on. What it continues is the request this reply continues (`plan`), the
    same carrier's work whose result it answers (`continued_request`), and any
    request whose result the replied-to Turn returned. A legacy `difficulty`
    is read with source `compat`."""
    from mentis.core import requirements as R
    from mentis.web.dispatch import work_requirements
    continues = [c for c in (plan.get("continues"),
                             continued_request(cv, replying_to,
                                               spec.get("participant")))
                 if c]
    try:
        req, warnings, _ = work_requirements(
            cv, solution=spec.get("solution"), reasoning=spec.get("reasoning"),
            difficulty=spec.get("difficulty"), relation=spec.get("relation"),
            relation_ref=spec.get("relation_ref"),
            exploratory=spec.get("exploratory"),
            done_when=spec.get("done_when"), scope=spec.get("scope"),
            requires=spec.get("requires") or (), activity=spec.get("activity"),
            references=[replying_to] if replying_to else (),
            continues=continues, conversation=conversation)
    except R.Invalid as exc:
        return {"error": str(exc)}
    return {"requirements": req, "warnings": warnings}


def owe(cv, *, turn, spec, plan, body, svc=None, work_req=None) -> str:
    """Record what one dispatch of an owner's Turn owes, and the authority
    it carries. Writes only; the dispatch itself is the caller's, after
    the Turn's transaction commits."""
    # WHAT IS OWED IS RECORDED BEFORE ANYTHING IS ATTEMPTED. It used
    # to be dispatched with no expectation at all, so a run that
    # never started left nothing saying anybody was waiting.
    #
    # AND WHICH RUNTIME IT IS BOUND TO, ON THE REQUEST ITSELF. It used to
    # travel only in the dispatch arguments, so the first run honoured it and
    # a resumed run -- which reads the record -- did not. A runtime the owner
    # chose, the runtime of the same carrier's work this continues, or the
    # Participant's declared default: resolved once, here, and recorded.
    from mentis.web.dispatch import (constraint_of, full_requires, resolve_runtime,
                                     review_signal_of, routing_inputs,
                                     runtime_judge, yield_to_review, yields_to)
    from mentis.web.quota import quota_holds
    # AND WHICH PERSONA IT IS WORN AS, resolved once, here, beside the
    # runtime and for the same reason: what the dispatch and every later
    # reader see is what the request recorded (`addressed_persona`). Read
    # first, because whether this is review decides whether a default binds.
    from mentis.conversation.owner import _owner
    from mentis.lineage import HANDED_OVER
    worn = addressed_persona(cv, spec, by_owner=body.get("author") == _owner(cv))
    continued = (plan.get("continues")
                 or continued_request(cv, body.get("replies_to"),
                                      spec["participant"]))
    # WHAT GOVERNS THIS WORK: what the spec names, or -- when it names
    # nothing and this continues a request -- the Workflow that request was
    # selected with (`carried_governed`). Absent is "nothing said"; `[]` is
    # the owner clearing it, and is respected.
    governed = spec.get("governed")
    governed_from = None
    handed_over = (None if continued
                   else handed_over_request(cv, body.get("replies_to"),
                                            spec["participant"]))
    if governed is None and continued:
        carried = carried_governed(cv, continued)
        if carried:
            governed, governed_from = carried, "continued"
    # AND THE STEP IT WAS FOR (delivery correction R4): saying neither what
    # governs nor which activity carries the continued request's activity,
    # when its Workflow is carried with it.
    carried_activity = None
    if (spec.get("governed") is None and not spec.get("activity")
            and continued):
        label = cv.activity_named(continued)
        if (isinstance(label, str) and label.count("#") == 1
                and label.split("#")[0].strip() in (
                    governed if governed_from else ())):
            carried_activity = label
    # WHAT THE WORK NEEDS, from THIS request's own structured fields: one that
    # continues another keeps its runtime and selects its own model and effort.
    if work_req is None:
        work_req = spec_requirements(cv, spec, plan,
                                     replying_to=body.get("replies_to"),
                                     conversation=cv.conversation_of(turn))
    routed = routing_inputs(cv, difficulty=spec.get("difficulty"),
                            authority_sensitive=spec.get("authority_sensitive"),
                            advisory_tier=spec.get("advisory_tier"),
                            advisory_by=body["author"],
                            activity=spec.get("activity") or carried_activity,
                            persona=worn.get("persona"),
                            repository=plan.get("repository"),
                            requirements=(work_req or {}).get("requirements"))
    binding = resolve_runtime(
        cv, participant=spec["participant"], named=spec.get("runtime"),
        continues=continued,
        # A DECLARED DEFAULT IS A PREFERENCE: recorded on the request only
        # when its runtime could take the work now. See `resolve_runtime`.
        judge=runtime_judge(svc, requires=full_requires(
                                cv, cv.conversation_of(turn),
                                governed=governed or (),
                                persona=worn.get("persona"),
                                requires=spec.get("requires") or ()),
                            model=spec.get("model"),
                            holds=lambda: quota_holds(cv),
                            tier=(routed or {}).get("required_tier")))
    # A DEFAULT GIVES WAY TO INDEPENDENT REVIEW: never recorded on the
    # request when it is the reviewed work's runtime (`yield_to_review`).
    binding = yield_to_review(binding, yields_to(
        cv, worn.get("persona"),
        review_signal_of(cv, worn.get("persona"), plan.get("repository"))[1]))
    constraints = constraint_of(binding, supplied_by=body["author"],
                                basis=turn, model=spec.get("model"),
                                effort=spec.get("effort"),
                                requires=spec.get("requires") or (),
                                node=spec.get("node") or None)
    # WHAT THE POST ASKING FOR THIS REPLIES TO, AND THE WORK THAT POST BELONGS
    # TO (`threads.in_reply_to`), on the request itself: so every run of it --
    # first, resumed, restarted -- is told exactly which post "this" means.
    # Threading, recorded beside lineage and not as it: it continues nothing,
    # decides nothing and grants nothing.
    from mentis.conversation import threads as _threads
    replied = _threads.in_reply_to(
        cv, body.get("replies_to") or _threads.replies_to_of(cv, turn))
    exp = cv.expect(turn, of=spec["participant"],
                    kind=spec.get("expects") or "result",
                    by=body["author"],
                    because=body.get("because"),
                    caused_by=plan["continues"],
                    requires=spec.get("requires") or (),
                    detail=({**worn,
                             **({"repository": plan["repository"]}
                                if plan.get("repository") else {}),
                             # "ask" SAID ON A CONTINUATION IS KEPT: it
                             # narrows what the continued work allowed.
                             **({"follow_up": plan["follow_up"]}
                                if plan.get("follow_up") is not None
                                and (plan["follow_up"] != "ask"
                                     or plan.get("continues"))
                                else {}),
                             # THE OWNER'S EXECUTION MODE for every run of
                             # this request (`execution.mode.of_request`).
                             **({"execution_mode": plan["execution_mode"]}
                                if plan.get("execution_mode") else {}),
                             **({"constraints": constraints}
                                if constraints else {}),
                             **({"routing": routed} if routed else {}),
                             # BOUNDED BY THE OWNER: the run reads
                             # what it was asked with, not the
                             # Conversation (artifacts.reach_of)
                             **({"reach": "work"}
                                if spec.get("reach") == "work"
                                else {}),
                             # WHAT THE OWNER SAID GOVERNS THIS
                             # WORK, by reference, on the request
                             # itself -- so every run of it, first
                             # or resumed, is composed against what
                             # stands at that moment.
                             #
                             # WHERE EACH QUESTION IS ASKED, said
                             # as it actually is. EXISTENCE is
                             # checked at `post`'s intake, with the
                             # other per-spec refusals: a reference
                             # the record does not hold refuses the
                             # whole Turn rather than being
                             # recorded. STANDING is not asked here
                             # at all -- the composer asks it at
                             # delivery and withholds a superseded
                             # or unestablished item with the
                             # reason, which is what keeps a run
                             # composed against what stands when it
                             # runs instead of when it was asked
                             # for.
                             #
                             # PRESENT MEANS THE OWNER ANSWERED,
                             # and `[]` is the answer that nothing
                             # governs this work. Truthiness here
                             # collapsed that into having said
                             # nothing, so no caller on this route
                             # could ever clear what applied.
                             #
                             # CARRIED INTO A CONTINUATION, and said so:
                             # `governed_from: "continued"` when the
                             # Workflow came from the request this
                             # continues rather than from this spec.
                             **({"governed": [
                                 str(g) for g in
                                 (governed or ()) if g]}
                                if governed is not None
                                else {}),
                             **({"governed_from": governed_from,
                                 "governed_continues": continued}
                                if governed_from else {}),
                             # THE REQUEST IT CONTINUES, where its cause
                             # does not already say so (delivery correction
                             # R4): the lineage follows it.
                             **({"continues_request": continued}
                                if continued and continued != plan.get("continues")
                                else {}),
                             # HANDED OVER: nothing of this carrier's is
                             # continued, and the post answered belongs to a
                             # request. Its lineage is told, nothing else.
                             **({"continues_request": handed_over,
                                 "continues_as": HANDED_OVER}
                                if handed_over else {}),
                             **({"activity": carried_activity,
                                 "activity_from": "continued"}
                                if carried_activity else {}),
                             **({"in_reply_to": replied} if replied else {})}
                            or None))
    if spec.get("restricted"):
        # PRIVATE WORK: what it returns is reached by its own
        # lineage only, never by others through the Conversation.
        from mentis.artifacts import restrict as _restrict
        _restrict(
            cv, exp, by=body["author"],
            because=spec.get("restricted_because")
            or "restricted by the person who asked for it")
    if plan["operations"] is not None:
        cv.grant_authority(exp, plan["operations"],
                           by=body["author"], source=plan["source"],
                           origin=plan["continues"],
                           because=plan["because"])
    # WHAT IT CORRECTS, LINKED WHEN IT IS MADE (`dispatch.corrective_regards`):
    # a revision names what it revises, and a reply to a post of work in
    # another Conversation regards that work -- linked, never continued.
    from mentis.web.dispatch import corrective_regards
    from mentis.operational.completion import link_regarding
    regards = corrective_regards(
        cv, (work_req or {}).get("requirements"),
        references=[body["replies_to"]] if body.get("replies_to") else (),
        conversation=cv.conversation_of(turn))
    if regards:
        link_regarding(cv, exp, regards, body["author"])
    return exp


def continuation(cv, spec, *, author, replying_to) -> dict:
    """What one dispatch continues, and what it may therefore organise.

    AUTHORITY FOLLOWS THE WORK, AND ONLY EXPLICIT LINEAGE. A reply by the person
    who made an open, authorised request, dispatching the Participant carrying
    it, continues it -- and inherits exactly what it may organise. Anything
    else is ordinary work: new work to the same Participant, a reply to work
    that was never authorised, a reply to finished work.

    TWO CANDIDATES IS A QUESTION, NOT A GUESS. It is refused before anything is
    written, and says which, so the author can reply to the one they mean.

    `authority` on the spec is the author's explicit override: it grants, narrows
    (to nothing, with an empty list) or broadens, and it settles an ambiguity.
    `continues` names one of the candidates this reply offered.
    """
    from mentis.worker import AUTHORITY, AUTHORITY_ALLOWED, COORDINATE, HANDS_OFF
    who = spec["participant"]
    # THE OWNER SAYING WHAT THE WORK MAY DO on a reply continues that work,
    # authorised or not: their authorization is about the work they reply to,
    # not a reason for a new request beside it (owner, 2026-11-28).
    says_permissions = any(spec.get(k) is not None for k in
                           ("authority", "follow_up")) or bool(spec.get("coordinate"))
    candidates = (cv.continuation_candidates(replying_to, requester=author,
                                             carrier=who)
                  if replying_to else [])
    if not candidates and says_permissions and replying_to:
        candidates = cv.continuation_candidates(replying_to, requester=author,
                                                carrier=who, ordinary=True)
    explicit = spec.get("authority")
    # "MAY COORDINATE THIS WORK": the author's one gesture, granting THIS
    # request the organising set and `coordinate` (`worker.AUTHORITY`). The
    # interface never names individual operations; the record still says
    # exactly which ones the grant contained.
    if spec.get("coordinate") and explicit is None:
        explicit = list(AUTHORITY)
    if explicit is not None:
        if not isinstance(explicit, list):
            return {"error": "authority is a list of what this work may "
                             "organise",
                    "organising": list(AUTHORITY)}
        # `delegate` IS A CAPABILITY EVERY RUN HOLDS, NOT AUTHORITY (owner
        # ruling ent-94edb8bc6342), so it is refused by name rather than as
        # merely unknown: what was meant by it is `coordinate`.
        capability = [o for o in explicit if o in HANDS_OFF]
        if capability:
            return {"error": f"{capability} is not authority: every run can "
                             f"hand on the work it carries, with its runtime, "
                             f"model, effort and participant. To let this "
                             f"work organise work beyond what it carries -- "
                             f"pick up discovered work -- name "
                             f"{COORDINATE!r}",
                    "organising": list(AUTHORITY)}
        unknown = [o for o in explicit if o not in AUTHORITY_ALLOWED]
        if unknown:
            return {"error": f"authority names operations that are not "
                             f"organising operations: {unknown}",
                    "organising": list(AUTHORITY_ALLOWED)}
    chosen_one = None
    if spec.get("continues"):
        chosen_one = next((c for c in candidates
                           if c["expectation"] == spec["continues"]), None)
        if chosen_one is None:
            return {"error": "that is not open, authorised work this reply "
                             "continues"}
    elif len(candidates) == 1:
        chosen_one = candidates[0]
    elif len(candidates) > 1 and explicit is None:
        return {"error": "this reply could continue more than one piece of "
                         "organising work ("
                         + ", ".join(f"#{c['number']}" for c in candidates)
                         + "). Reply to the Turn of the one you mean, or say "
                           "what it may organise.",
                "ambiguous_continuation": candidates}

    if explicit is not None:
        return {"continues": chosen_one["expectation"] if chosen_one else None,
                "operations": sorted(set(explicit)), "source": "explicit",
                "because": ("the author granted this work coordination"
                            if spec.get("coordinate") else
                            "the author said what this work may organise")}
    if chosen_one is not None:
        return {"continues": chosen_one["expectation"],
                "operations": chosen_one["operations"], "source": "continuation",
                "because": f"continues the author's "
                           f"{'authorised ' if chosen_one['operations'] else ''}"
                           f"request at #{chosen_one['number']}"}
    return {"continues": None, "operations": None, "source": None,
            "because": "no authorised work is being continued"}
