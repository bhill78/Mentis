"""Session continuity across runs of the same work (WS-P,
docs/modernization/CONTRACT.md).

MARS keeps no process between runs. What it can keep is the RUNTIME's own
session (a Claude Code session id, an agy conversation): session/new returns a
token for it (`_meta["mars/resume"]`), and a later session/new may ask for it
back. This module decides, from the record alone, whether a run may ask:

  * only a CONTINUATION -- the same expectation resumed (`resume_if_ready` ->
    `resume_dispatch`) -- by the same participant, on the same backend and
    model, whose previous run of that expectation ended with a result and a
    token;
  * and only while nothing the session was told has changed: the governing
    material (the binding's fingerprint), the Workflow (its change line), the
    run's authority and its consent. Any difference at all -- narrowed,
    revoked or widened -- starts a fresh session, which is told everything.

It also writes the CONTINUATION PROMPT a resumed session is sent: a resume
notice, what is new (the resume text: follow-ups, children's results,
answered decisions), and always the current authority, consent and the
closing block. The full composition is built anyway, and sent whenever MARS
does not say it resumed.

Nothing here permits anything, and nothing is kept outside the record.
"""

from __future__ import annotations

import hashlib
import json
import os

#: The act a run's normal end is recorded as (`dispatch.RETURNED`).
_RETURNED = "result-returned"
_STARTED = "execution-started"


def signature(value) -> str:
    """A short, stable tag of a JSON-shaped value."""
    raw = json.dumps(value, sort_keys=True, default=str)
    return hashlib.sha256(raw.encode("utf-8")).hexdigest()[:16]


def consent_signature(c: dict | None) -> str:
    """What of a run's consent a session was told, as a tag: its mode,
    workspaces, routine categories, the tools the owner allowed and whether
    research is authorised. Not who granted it or when."""
    c = c or {}
    return signature({
        "mode": c.get("mode"),
        "workspaces": sorted(c.get("workspaces") or ()),
        "categories": sorted(c.get("categories") or ()),
        "tools": sorted(c.get("tools") or ()),
        "research": bool((c.get("research") or {}).get("authorized")),
    })


def consent_before_start(cv, expectation, workspace) -> dict:
    """The consent a run of `expectation` in `workspace` starts with, read
    before its start is recorded: what `consent.of_run` gives a new run (its
    request's consent, the run's workspace where that counts, and no tools
    allowed for it yet), so the continuity decision can be recorded on the
    start itself."""
    from mentis.operational import consent as _consent
    if not expectation:
        return {}
    got = _consent.of_request(cv, expectation)
    ws = list(got["workspaces"])
    if workspace and (got["granted_at"] == expectation or got["source"] == "none"
                      or any(_consent.inside(workspace, w) for w in ws)):
        if workspace not in ws:
            ws.insert(0, workspace)
    return {**got, "workspaces": ws, "tools": []}


def start_note(resume, why, resumed_from) -> str | None:
    """What the start record says about the runtime session, in words."""
    if resume:
        return ("continuation asked: MARS is asked to resume the runtime "
                "session this work's previous run left; whether it did is "
                "recorded on this run's end (`continuity`)")
    if resumed_from:
        return f"a fresh runtime session: {why.removeprefix('fresh session: ')}"
    return None


def authority_signature(authority: dict | None) -> str:
    a = authority or {}
    return signature({"scope": a.get("scope"),
                      "organising": sorted(a.get("organising") or ()),
                      "permitted": sorted(a.get("permitted") or ())})


def _path(p) -> str | None:
    if not p:
        return None
    return os.path.normcase(os.path.normpath(os.path.abspath(str(p))))


def basis(*, participant, backend, model, context, authority, consent,
          workflow_line, workspace=None, managed_context=None) -> dict:
    """What a session was opened under, recorded beside its token so a later
    run can tell whether it is still the same: who, where (its workspace and
    the additional directories its consent gives MARS), on what, and under
    which governance, Workflow, authority and consent."""
    return {"participant": participant, "backend": backend,
            "model": model or None, "context": context or None,
            "workspace": _path(workspace),
            "directories": sorted({_path(w) for w in
                                   (consent or {}).get("workspaces") or () if w}),
            "authority": authority_signature(authority),
            "consent": consent_signature(consent),
            "workflow": signature(workflow_line or ""),
            **({"managed_context": managed_context} if managed_context else {})}


def previous_session(cv, expectation, participant, *, exclude=None):
    """The runtime session the latest earlier run of `expectation` left, as
    `(runtime_session, None)`, or `(None, why not)`."""
    try:
        acts = [a for a in cv.history(caused_by=expectation)
                if a.get("act") == _STARTED and a.get("id") != exclude]
    except Exception as exc:                              # noqa: BLE001
        return None, f"the earlier runs could not be read ({exc})"
    if not acts:
        return None, "no earlier run of this work"
    last = max(enumerate(acts), key=lambda p: (p[1].get("at") or 0, p[0]))[1]
    if last.get("actor") != participant:
        return None, "the earlier run was another participant's"
    try:
        ends = [a for a in cv.history(caused_by=last["id"])
                if a.get("act") == _RETURNED]
    except Exception as exc:                              # noqa: BLE001
        return None, f"how the earlier run ended could not be read ({exc})"
    if not ends:
        return None, "the earlier run did not end with a result"
    held = (ends[-1].get("detail") or {}).get("runtime_session")
    if not isinstance(held, dict) or not held.get("token"):
        return None, "the earlier run left no runtime session"
    if held.get("supported") is False:
        return None, "MARS said that runtime session cannot be resumed"
    return held, None


def decide(cv, *, expectation, participant, resumed_from, now: dict,
           exclude=None, contract: dict | None = None) -> tuple[dict | None, str]:
    """Whether this run asks MARS to continue the previous runtime session:
    `({"token"}, why)` or `(None, why not)`. `now` is this run's `basis`.

    `contract` is the runtime's capability contract (`MentisService.
    runtime_contract`): a runtime it declares to have NO native resume is not
    asked, and the record says the continuation is given the record-derived
    context instead -- decided by the declared state, never by the runtime's
    name. Not yet verified is still asked: MARS says whether it resumed."""
    if not resumed_from:
        return None, "not a continuation of the same work"
    if not expectation:
        return None, "this run carries no request"
    try:
        from mentis.web.dispatch import withdrawal_of
        if withdrawal_of(cv, expectation):
            return None, "the request was withdrawn"
    except Exception:                                     # noqa: BLE001
        return None, "whether the request was withdrawn could not be read"
    if contract is not None:
        from mentis.core.runtime_contract import resume_words
        unsupported = resume_words(contract)
        if unsupported:
            return None, f"fresh session: {unsupported}"
    held, why = previous_session(cv, expectation, participant, exclude=exclude)
    if held is None:
        return None, why
    for key, words in (("participant", "a different participant"),
                       ("backend", "a different runtime"),
                       ("model", "a different model"),
                       ("workspace", "a different workspace"),
                       ("directories", "different additional directories"),
                       ("context", "the governing material changed"),
                       ("managed_context", "the managed request context changed"),
                       ("workflow", "the Workflow changed"),
                       ("authority", "what the work may do changed"),
                       ("consent", "the run consent changed")):
        if held.get(key) != now.get(key):
            return None, f"fresh session: {words}"
    return {"token": held["token"]}, "same work, participant, runtime and terms"


RESUME_NOTICE = (
    "# Continuing your session\n\n"
    "This is the same session as your previous run of this work, in the same "
    "workspace. The reply format you were told then still stands. Everything "
    "else below is as it stands NOW and replaces what you were told before: "
    "what is new since that run, what this run may do, what governs the work "
    "(sent again in full, because it may have changed), the work above yours, "
    "the objects, posts and artifacts you may read, other work's leases in "
    "this workspace, and the consent.")

#: A continuation's governance section (delivery correction R1; the Rust twin
#: is `mars::prompt_text`): its heading and what it says of itself.
GOVERNS_NOW = "# What governs this work now"
REESTABLISHED = (
    "This re-establishes what governs this work now, composed from the record "
    "as a fresh run of it is given it. It replaces the governing material given "
    "earlier in this session, and differs from it wherever governance, the "
    "Workflow or your step changed since.")
NOTHING_GOVERNS = (
    "No governing material applies to this work now; none given earlier in "
    "this session still governs it.")
#: A run's authority section (delivery correction A1).
AUTHORITY_HEADING = "# What this run may do"


def governs_now(governed: str) -> str:
    """A continuation's governance section (R1; `mars::prompt::governs_now`):
    the governing material composed now, under a heading that says it
    re-establishes what governs, or that nothing does."""
    governed = (governed or "").strip("\n")
    if not governed:
        return f"{GOVERNS_NOW}\n\n{NOTHING_GOVERNS}"
    return f"{GOVERNS_NOW}\n\n{REESTABLISHED}\n\n{governed}"


def runs_on(node: str | None, via: str | None) -> str:
    """WHERE A RUN EXECUTES AND HOW IT REACHES MENTIS (A1/R2;
    `mars::prompt::runs_on`): capability, said apart from authority. A run on
    another node reaches the server over that node's own link, so it is not
    told this machine's address."""
    if node in (None, "", "local"):
        if not via:
            return ("Runs on: this machine, the one that serves Mentis; Mentis: "
                    "through your `mentis` tools.")
        return ("Runs on: this machine, the one that serves Mentis; Mentis: "
                f"{via}, which your `mentis` tools reach.")
    return (f"Runs on: node {node}, not the machine that serves Mentis; Mentis: "
            f"through your `mentis` tools, which reach it from {node} over that "
            "node's link to the server (the server's own local address does not "
            "reach it from there).")


def authority_section(authority: dict | None, where: str | None) -> str:
    """WHAT THIS RUN MAY DO (delivery correction A1;
    `mars::prompt::authority_section`), in every prompt: its authority --
    organising operations, and governed ones said as governed, inherited from
    the work above where they were handed down -- then, apart from it, where it
    runs (capability), what it can read (accessibility) and what only the owner
    does (a signpost). Said from the authority the run's grant is minted with;
    it grants nothing."""
    from mentis.worker import GOVERNED, owner_only_line
    a = authority or {}
    held = [o for o in (a.get("organising") or []) if isinstance(o, str)]
    gov = [o for o in held if o in GOVERNED]
    plain = [o for o in held if o not in GOVERNED]
    if a.get("source") == "delegated":
        whence = (f"inherited from {a.get('origin') or 'the work above yours'}; "
                  "narrowed by the owner's words")
    else:
        whence = "granted for this work by the owner"
    if not plain and not gov:
        ops = "no organising operations: a worker's operations only"
    elif not gov:
        ops = f"organising operations: {', '.join(plain)}"
    elif not plain:
        ops = f"governed operations only: {', '.join(gov)} ({whence})"
    else:
        ops = (f"organising operations: {', '.join(plain)}; governed "
               f"operations: {', '.join(gov)} ({whence})")
    where = where or ("Runs on: not known when this was composed; Mentis: "
                      "through your `mentis` tools.")
    return (f"{AUTHORITY_HEADING}\n\n"
            "Authority (what Mentis permits this run; it checks every operation "
            f"against this): {ops}. Whatever it may organise, this run can still "
            "hand on parts of the work it carries with `delegate` -- an "
            "independent review, or a re-review of what was corrected, included "
            "-- and hand the owner's follow-up about work it carries to that work "
            "with `attach_follow_up`; only taking on work it does not carry needs "
            "`coordinate`.\n"
            f"Capability (where this run executes): {where}\n"
            "Accessibility (what this run can read): the record through your "
            "`mentis` tools, as far as your grant reaches; each reference named "
            "in this prompt says whether you can read it, and offered artifacts "
            "are read with `read_artifact`.\n"
            "Owner-only (a signpost, not a permission: the owner does these, a "
            f"run does not): {owner_only_line()}")


def request_pointer(turn: str | None, request: str) -> str | None:
    """THE REQUEST, POINTED AT, in a continuation (the Rust twin is
    `mars::prompt::request_pointer`). A resumed session is not sent the request
    again, and a runtime may have compacted or summarised the session since the
    run read it -- Mentis is not told when it does. So every continuation names
    the request Turn, its length, and how to read it in full. None with no Turn
    to name."""
    if not turn:
        return None
    asked = (request or "").strip()
    size = f" ({len(asked)} characters)" if asked else ""
    return (f"The request this work carries is Turn {turn}{size}. This "
            "continuation does not repeat it. If your runtime compacted or "
            "summarised this session since you read it, or you are not sure you "
            "still hold all of it word for word, read it again in full with "
            f"`resolve {turn}` before you continue.")


def task_record(work: str, turn: str | None, source: str) -> dict:
    """WHAT A RUN WAS GIVEN AS ITS TASK, recorded on its start (the Rust twin is
    `mars::prompt::task_record`): the words placed under "# Your task" (without
    the post replied to or a step's `Done when`), counted in characters and
    hashed (SHA-256 of their UTF-8); the request Turn they came for; and where
    they came from -- the request itself, or the words a resumption was told.
    The record keeps only digests of whole prompts, so without this "did the run
    get the whole request?" could be answered only by composing it again."""
    placed = (work or "").strip("\n")
    return {"turn": turn or None, "source": source, "chars": len(placed),
            "sha256": hashlib.sha256(placed.encode("utf-8")).hexdigest()}


def model_sent_to(detail: dict | None) -> str | None:
    """THE MODEL A RUN IS SENT TO, for judging its window (the Rust twin is
    `mars::prompt::model_sent_to`): from the run's start as recorded, its
    `effective_model`, else its `selected_model`, else the `requested_model`
    it was asked with -- so an alias or `default` asked for is judged as the
    model it resolved to, identically in both twins."""
    for name in ("effective_model", "selected_model", "requested_model"):
        got = (detail or {}).get(name)
        if isinstance(got, str) and got:
            return got
    return None


def estimated_tokens(prompt: str) -> int:
    """What Mentis counts a prompt as before sending it: its UTF-8 bytes over
    three, rounded up -- deliberately high (`mars::prompt::estimated_tokens`)."""
    return -(-len(prompt.encode("utf-8")) // 3)


def fit_prompt(prompt: str, window, model: str | None, turn: str | None,
               split: str, source: str = "model") -> tuple[str, dict | None]:
    """THE PROMPT AGAINST THE WINDOW IT IS SENT INTO (`mars::prompt::fit_prompt`).
    A provider given more than its window does not refuse: it cuts, silently,
    and one has been measured keeping the end and dropping the beginning, where
    the task is. So when the window is known -- the context a local server serves the model
    at (`served`), else the catalogue's maximum (`model`) -- and the
    prompt would not fit three quarters of it, nothing is cut here and nothing
    passes silently: the prompt opens with a note naming the request Turn to
    `resolve`, the task stays first after it, and the same pointer closes it.
    Answers the prompt and what was judged (None when no window is known)."""
    if isinstance(window, bool) or not isinstance(window, (int, float)) or window <= 0:
        return prompt, None
    window = int(window)
    tokens = estimated_tokens(prompt)
    fits = tokens <= window // 4 * 3
    judged = {"context_window": window, "window_source": source, "model": model or None,
              "prompt_chars": len(prompt), "estimated_tokens": tokens,
              "fits": fits}
    if not fits and turn:
        head = ("# Read this first: this prompt may not fit\n\n"
                f"This prompt is about {tokens} tokens, and the model it is sent "
                f"to has a context window of {window} tokens, so part of it may "
                f"be cut before it reaches you. Your task is the request Turn "
                f"{turn}. If anything below seems missing or cut, read it in "
                f"full with `resolve {turn}` before you act on it.")
        tail = ("(The end of this prompt. If its beginning did not reach you, "
                f"your task is the request Turn {turn}: read it in full with "
                f"`resolve {turn}`.)")
        prompt = split.join([head, prompt, tail])
    return prompt, judged


def continuation_prompt(*, task: str, authority: dict | None,
                        governance: str, consent_text: str,
                        closing: str, split: str,
                        pointer: str | None = None,
                        where: str | None = None) -> str:
    """What a resumed session is sent. `task` is the opening task block (the
    resume text, with the owner's follow-ups and what returned), `closing`
    the closing block, which stays last. RE-ESTABLISHED, NOT ASSUMED
    (delivery correction R1): what this run may do (`authority_section`, with
    `where` it runs), then `governance` -- the governing material composed now,
    exactly as the full payload carries it, its step and a changed Workflow's
    line included -- under `governs_now`'s heading. `consent_text` is
    everything about the run's situation the full payload tells it apart from
    the governance: the work above its own, referenced objects and posts,
    offered artifacts, the unconfirmed capability note, follow-up permission,
    consent and research, leases, an owed render check -- each current, since
    any of them may have changed."""
    parts = [RESUME_NOTICE + ("\n\n" + pointer if pointer else ""), task,
             authority_section(authority, where), governs_now(governance)]
    if consent_text.strip():
        parts.append(consent_text.strip())
    parts.append(closing)
    return split.join(parts)


#: How much of the previous run's reply a fresh session is given in full.
RESTORED_REPLY_MAX = 6000
#: How much of the request's words a fresh session is given in full.
RESTORED_REQUEST_MAX = 40000

RESTORATION_HEADING = "# The work as it began, and where your previous run left it"
#: The heading when the run shown is another participant's (review M4).
RESTORATION_HEADING_OTHER = "# The work as it began, and where its latest earlier run left it"


def restoration_block(cv, expectation, *, exclude=None, participant=None) -> str:
    """WHAT A FRESH SESSION CONTINUING THE SAME WORK MUST BE TOLD, from the record
    (round 2, context restoration): the request this work carries, in the owner's
    words as they read NOW, and what the previous run of it replied, as it reads now.

    A resumed runtime session still holds both; a fresh one -- a runtime without
    native resume (its capability contract says so), or one whose resume MARS
    could not load -- otherwise sees only the resume text and a one-line preview
    of the original post (measured, round-2 conformance: a fresh continuation did
    not know its own task or what it had said). It goes into the full payload
    only, never into the continuation a resumed session is sent. "" when there is
    nothing to restore.

    READ AS MENTIS SHOWS IT (review M4): both through `versions.presented` -- an
    edited request or reply is its current text, a deleted one is not restored
    (and a deleted reply is not brought back from the run's `final_text`). The
    request is cut to `RESTORED_REQUEST_MAX` characters, the reply to
    `RESTORED_REPLY_MAX`; a cut one names the Turn to `resolve` for the rest.
    The previous run is the latest one `participant` (the carrier being
    dispatched) returned; when it has none, the latest run of the
    work is shown, labelled as another participant's, never as "yours"."""
    from mentis.web.dispatch import request_words
    asked = ((request_words(cv, expectation, limit=RESTORED_REQUEST_MAX + 1) or "").strip()
             if expectation else "")
    said, run, by, said_turn = "", None, None, None
    try:
        starts = [a for a in cv.history(caused_by=expectation)
                  if a.get("act") == _STARTED and a.get("id") != exclude]
        ordered = sorted(starts, key=lambda a: a.get("at") or 0, reverse=True)
        if participant and any(a.get("actor") == participant for a in ordered):
            ordered = [a for a in ordered if a.get("actor") == participant]
        for start in ordered:
            end = cv.run_end(start["id"])
            if end and end.get("act") == _RETURNED:
                run, by = start["id"], start.get("actor")
                words = _turn_words(cv, end.get("turn"))
                said = (str((end.get("detail") or {}).get("final_text") or "")
                        if words is None else words)
                said_turn = end.get("turn") if words is not None else None
                break
    except Exception:                                     # noqa: BLE001
        said = ""
    if not asked and not said:
        return ""
    theirs = bool(said) and participant is not None and by != participant
    lines = [RESTORATION_HEADING_OTHER if theirs else RESTORATION_HEADING, "",
             "This is a fresh session: it does not hold any earlier run of this work. "
             "What follows is restored from the record so you can continue it."]
    if asked:
        acut = asked[:RESTORED_REQUEST_MAX]
        try:
            asked_turn = (cv._act(expectation) or {}).get("turn")
        except Exception:                                 # noqa: BLE001
            asked_turn = None
        anote = ""
        if len(asked) > len(acut):
            anote = (f" (cut to the first {RESTORED_REQUEST_MAX} characters"
                     + (f"; read all of it with `resolve {asked_turn}`" if asked_turn else "") + ")")
        lines += ["", f"The request this work carries, as it now reads{anote}:", "", acut]
    if said:
        cut = said[:RESTORED_REPLY_MAX]
        cutnote = ((f", cut to the first {RESTORED_REPLY_MAX} characters"
                    + (f"; read all of it with `resolve {said_turn}`" if said_turn else ""))
                   if len(said) > len(cut) else "")
        if not theirs:
            head = f"What your previous run of it replied (run {run}{cutnote}):"
        else:
            try:
                who = cv.alias(by) if by else "another participant"
            except Exception:                             # noqa: BLE001
                who = by or "another participant"
            head = (f"What the latest earlier run of this work replied (run {run}, "
                    f"by {who}, not you{cutnote}):")
        lines += ["", head, "", cut]
    return "\n".join(lines)


def _turn_words(cv, turn) -> str | None:
    """A reply Turn's words as Mentis shows them now: the current version of
    an edited one, "" for a deleted one. None when there is no Turn to read
    (the caller may then fall back to the run's own text)."""
    if not turn:
        return None
    from mentis.conversation.versions import presented
    try:
        got = cv._c.read([turn])
    except Exception:                                     # noqa: BLE001
        return None
    if not got:
        return None
    try:
        entry = presented(cv._c, got[0])
    except Exception:                                     # noqa: BLE001
        return ""
    if entry.get("deleted"):
        return ""
    parts = (entry.get("body") or {}).get("parts") or ()
    return "\n".join(p.get("text") or "" for p in parts if isinstance(p, dict)).strip()
