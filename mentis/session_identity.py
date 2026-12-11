"""Who a hand-started session is, where it ran, and who authorized what it writes.

WS-I of `docs/modernization/CONTRACT.md`.

ONE PARTICIPANT PER RUNTIME AND HOST, NOT ONE FOR EVERY SESSION. Every session
used to be recorded as the one shared @ManualSession, so nothing in the record
could tell a Claude Code session on one machine from a Codex session on
another. A session is now bound to a Participant of its own: the one the
bridge names (`--participant`), or by default the one for its runtime and host,
created on first use as an ordinary Participant described as an independently
launched CLI agent. Which session did something is still the act's own
`execution`, and which runtime its `runtime`; the host is `detail.host`.

THE ALIAS. The contract's words are `<Runtime> CLI · <HOST>`, but a Participant
alias is ASCII letters, digits, `-` and `_` (owner decision opr-938e0fa58007,
`participant_names.alias_problem`), so the default alias is
`@<Runtime>-CLI-<HOST>`. The readable form is the Participant's `about`.

A PARTICIPANT IS AN AUTHOR; HOW IT WAS LAUNCHED IS PROVENANCE (owner brief
2026-12-11, D2). `@<Runtime>-CLI-<HOST>` is "the <Runtime> agent on <HOST>":
its native sessions and the runs Mentis dispatches as it ON ITS OWN RUNTIME are
the same author, told apart per act by the act's `execution` (a session's
`manual-session-started`, a run's `execution-started`; `provenance`). Work
addressed to it, a run of it on its own runtime, or a runtime default naming
its own runtime therefore never make its next session somebody else. What does:
being the owner, not having been created by the session route, a Persona or
the intake designation, a dispatched run on ANOTHER runtime, or an act in an
execution that is neither one of its sessions nor one of its runs.

WHO AUTHORIZED IT IS NOT WHO DID IT. `authorized_by` records where the
authority for a write came from -- the owner in the chat that started the
session, a recorded request, or nothing -- apart from the actor that executed
it. It is evidence, never authority: Mentis grants nothing because a session
says the owner asked.
"""

from __future__ import annotations

import re
import socket

#: How an independently launched CLI agent is described, so it is recognisable.
ABOUT = "an independently launched CLI agent"

#: Where the authority for a session's write came from.
AUTHORIZATION_SOURCES = ("owner-in-chat", "request", "none")

_HOST_OK = re.compile(r"[^A-Za-z0-9_-]+")


def host_label(host: str | None = None) -> str:
    """This machine's name, or `host`, as an alias may carry it."""
    raw = str(host or socket.gethostname() or "host").strip()
    label = _HOST_OK.sub("-", raw).strip("-_") or "host"
    return label[:40]


def runtime_label(runtime: str) -> str:
    """`claude` -> `Claude`, `codex-cli` -> `Codex-cli`: the runtime as named."""
    text = _HOST_OK.sub("-", str(runtime or "").strip()).strip("-_")
    return (text[:1].upper() + text[1:]) if text else "Session"


def default_alias(runtime: str, host: str | None = None) -> str:
    """The alias of the default Participant for this runtime on this host."""
    return f"@{runtime_label(runtime)}-CLI-{host_label(host)}"


def describe(runtime: str, host: str | None) -> str:
    return (f"{ABOUT}: {runtime_label(runtime)} CLI · {host_label(host)}. "
            f"Created on first use; each session is its own execution.")


#: Who wrote a session Participant's entry: the session route, and nothing else.
WRITTEN_BY = "mentis/manual-session"


def _refused(why: str, **kw):
    from mentis.worker import NotPermitted
    return NotPermitted(
        op="session", boundary="ownership", why=why,
        recovery=["start the session without --participant, to be this "
                  "runtime and host's own CLI participant",
                  "name a new participant that nobody else is or has been"],
        who="the owner", **kw)


def is_cli_participant(cv, pid: str | None) -> bool:
    """Whether `pid` names independently launched CLI sessions -- one created
    as such by the session route, or the shared @ManualSession from before
    WS-I. Mentis may run such a Participant only on ITS OWN runtime
    (`own_runtime`, `dispatch_refusal`): a run of it on another runtime would
    be a different author speaking as it."""
    if not pid:
        return False
    got = cv.corpus.read([pid])
    entry = got[0] if got else None
    if not entry:
        return False
    body = entry.get("body") or {}
    if str(body.get("about") or "").startswith(ABOUT) \
            and entry.get("written_by") == WRITTEN_BY:
        return True
    from mentis.worker import SESSION_PARTICIPANT
    return body.get("alias") == SESSION_PARTICIPANT


def own_runtime(cv, pid: str | None) -> str | None:
    """The runtime a CLI Participant is the agent of: the one runtime every
    session it started was recorded with (`manual-session-started`), or None
    -- no session yet, sessions on more than one runtime, or the shared
    @ManualSession, which names no runtime of its own."""
    if not pid:
        return None
    from mentis.worker import SESSION_PARTICIPANT
    got = cv.corpus.read([pid])
    if got and (got[0].get("body") or {}).get("alias") == SESSION_PARTICIPANT:
        return None                     # as stored, as `is_cli_participant` reads it
    runtimes = {a.get("runtime") for a in cv.corpus.operational(
        actor=pid, act="manual-session-started")}
    if len(runtimes) != 1:
        return None
    (runtime,) = runtimes
    return runtime or None


def not_dispatchable(cv, pid: str, *, runtime: str | None = None,
                     own: str | None = None):
    """The structured refusal for starting a CLI Participant on a runtime that
    is not its own (`runtime`), or when it has no runtime of its own."""
    from mentis.worker import NotPermitted
    name = cv.alias(pid) or pid
    if own and runtime and runtime != own:
        why = (f"{name} is the {own} agent its sessions are: running it on "
               f"{runtime} would record another runtime's work as its own")
        recovery = [f"run it on its own runtime, {own} (name no runtime, or "
                    f"name {own})",
                    "address, or delegate to, another participant for work "
                    f"on {runtime}"]
    else:
        why = (f"{name} names independently launched CLI sessions on no one "
               f"runtime of its own, so Mentis cannot run it as itself")
        recovery = ["address, or delegate to, an agent participant instead",
                    "say in the Conversation what the CLI session should do; "
                    "its next session reads it"]
    return NotPermitted(op="dispatch", boundary="ownership", why=why,
                        recovery=recovery,
                        who="the owner, by addressing another participant")


def dispatch_refusal(cv, pid: str, runtime: str | None = None):
    """For a CLI Participant: `(own runtime, None)` when Mentis may run it --
    on that runtime, and on no other -- else `(own, refusal)`. Not a CLI
    Participant: `(None, None)`, nothing here applies."""
    if not is_cli_participant(cv, pid):
        return None, None
    own = own_runtime(cv, pid)
    if not runtime:
        # A DEFAULT THE OWNER DECLARED FOR IT is the runtime it would run on.
        declared = cv.runtime_default_of(pid)
        runtime = (declared or {}).get("runtime") or None
    if own is None or (runtime and runtime != own):
        return own, not_dispatchable(cv, pid, runtime=runtime, own=own)
    return own, None


def bindable_problem(cv, pid: str, runtime: str | None = None) -> str | None:
    """Why a session (on `runtime`, when said) may not be bound to this
    existing Participant, or None.

    REVIEW FINDING (HIGH, impersonation): binding to any existing non-owner
    Participant let a session be @Caretaker -- write as it, withdraw its
    challenges, release its leases. A session may only be a Participant that
    was CREATED AS A SESSION PARTICIPANT (this route wrote its entry, described
    as an independently launched CLI agent) whose every act names one of its
    own sessions or one of its own runs ON ITS OWN RUNTIME (`own_runtime`).

    NOT A REASON (D2, 2026-12-11): work addressed to it by anybody, a run
    Mentis dispatched as it on its own runtime, or a runtime default naming
    its own runtime. Each is the same author working; refusing them sent its
    next session to a new `-2` identity."""
    got = cv.corpus.read([pid])
    entry = got[0] if got else None
    body = (entry or {}).get("body") or {}
    name = cv.alias(pid) or pid
    if (not entry or not str(body.get("about") or "").startswith(ABOUT)
            or entry.get("written_by") != WRITTEN_BY):
        return (f"{name} is not a participant created for "
                f"independently launched CLI sessions; a session may not act "
                f"as another participant")
    acts = cv.corpus.operational(actor=pid)
    sessions = {a.get("execution") for a in acts
                if a.get("act") in ("manual-session-started",
                                    "manual-session-renewed")}
    started = {a.get("runtime") for a in acts
               if a.get("act") == "manual-session-started"}
    own = next(iter(started)) if len(started) == 1 else None
    if not started:
        own = runtime          # created here, before its first session's act
    runs = {a.get("execution"): a.get("runtime") for a in acts
            if a.get("act") == "execution-started"}
    for ran_on in runs.values():
        if not own or ran_on != own:
            return (f"{name} was run by Mentis on "
                    f"{ran_on or 'an unnamed runtime'}, not as the "
                    f"{own or 'one'} agent its sessions are, so a session may "
                    f"not act as it")
    # ANOTHER RUNTIME IS ANOTHER AUTHOR (D2; release review A-1): once any
    # session or run has acted as it, a session on a different runtime may not,
    # whether or not Mentis has run it yet -- named or default alike.
    if runtime and (started or runs) and runtime != own:
        return (f"{name} is the {own or 'other'} agent its sessions and runs "
                f"are; a {runtime} session may not act as it")
    for a in acts:
        if a.get("execution") and a["execution"] not in sessions \
                and a["execution"] not in runs:
            return (f"{name} has acted outside its own sessions and runs "
                    f"(another execution), so a session may not act as it")
    # CONFIGURED AS ANOTHER AGENT BY THE OWNER (second review): a Persona
    # designated, the intake carrier, or a runtime default that is not its own
    # runtime -- each makes it an agent somebody relies on as something else.
    declared = cv.runtime_default_of(pid)
    if declared is not None and not (own and declared.get("runtime") == own):
        return (f"{name} has a default runtime declared that is not its own: "
                f"it is configured as another agent")
    if cv.persona_designations(pid):
        return f"{name} has a Persona designated: it is configured as an agent"
    carrier = cv.intake_carrier()
    if carrier.get("resolved") and carrier.get("participant") == pid:
        return f"{name} carries unaddressed requests: it is configured as an agent"
    return None


def resolve(cv, *, runtime: str, host: str | None,
            participant: str | None, explain: dict | None = None) -> str:
    """The Participant this session is bound to. Raises `NotPermitted`
    (boundary `ownership`) when it may not be bound to the one asked for, and
    `ValueError` for a name no Participant may take.

    NOT SILENT (D2): when the default could not be taken and the session is
    bound to a later one (`-2`, `-3`, ...), `explain` (a dict, when given) is
    filled with `not_default`: which default it is not, and why
    (`not_default_words` says it).

    Only (a) a Participant created as a CLI session participant that nothing
    but its own sessions and its own runs on its own runtime has acted as
    (`bindable_problem`), or (b) a new alias, created here as one. Never the owner, never an existing agent, Persona or runtime's
    Participant. `host` is the client's CLAIM, used for the default alias and
    recorded as `host_claimed`; it proves nothing.
    """
    from mentis.conversation.owner import _owner
    from mentis.conversation.versions import Refused
    asked = str(participant or "").strip()
    judged: dict = {}
    if asked.startswith("ent-"):
        if not cv._is_kind(asked, "participant"):
            raise ValueError(f"{asked!r} is not a Participant in this record")
        pid = asked
    else:
        alias = ("@" + asked.lstrip("@")) if asked else default_alias(runtime, host)
        # ONE READ OF THE PARTICIPANTS for every name below: `find_participant`
        # is the first whose alias is exactly this, and nothing is written
        # between these lookups.
        everyone = cv.all_participants()

        def named(a):
            return next((p["id"] for p in everyone
                         if p["body"]["alias"] == a), None)
        existing = named(alias) or next(
            (p["id"] for p in everyone
             if str(p["body"].get("alias") or "").lower() == alias.lower()),
            None)
        if existing and not asked:
            # THE DEFAULT IS NEVER REFUSED (second review): if this runtime
            # and host's default has become somebody else's agent, the session
            # takes the next free default (`-2`, `-3`, ...) instead of being
            # told to do what it just did -- and is told why (`explain`).
            pid = existing
            owner = _owner(cv)
            first = existing
            n = 1
            while (pid == owner or _problem(cv, pid, judged, runtime)) \
                    and n < 50:
                n += 1
                alias = f"{default_alias(runtime, host)}-{n}"
                pid = named(alias)
                if pid is None:
                    break
            existing = pid          # None: that next default is free
            if existing != first and explain is not None:
                explain["not_default"] = {
                    "default": default_alias(runtime, host),
                    "default_participant": first,
                    "why": ("it is the owner's own Participant"
                            if first == owner
                            else _problem(cv, first, judged, runtime))}
        if existing:
            pid = existing
        else:
            # WHAT THE ENTRY'S ATTRIBUTION MEANS HERE (D2 g). The record has no
            # system or service origin, so the entry keeps the shape every
            # directly created Participant has: `attributed_to` and `origin`
            # `human` say it was established on the owner's trusted session
            # route -- entry-establishment provenance -- NOT that the
            # Participant is a person. What it is, is said by `about` (an
            # independently launched CLI agent) and `written_by`
            # (`WRITTEN_BY`), which is what every check here reads. The Rust
            # twin (`session_grant::resolve`) writes the same.
            try:
                pid = cv.resolve_participant(alias, about=describe(runtime, host),
                                             written_by=WRITTEN_BY)
            except Refused as refused:
                raise ValueError(refused.refusal.get("error")
                                 or str(refused)) from None
            return pid
    if pid == _owner(cv):
        raise _refused(
            "a hand-started session is not bound to the owner's own "
            "Participant: what it writes would read as the owner's own act")
    problem = _problem(cv, pid, judged, runtime)
    if problem:
        raise _refused(problem)
    try:
        cv.refuse_reserved(pid)
    except Refused as refused:
        raise ValueError(refused.refusal.get("error") or str(refused)) from None
    return pid


def _problem(cv, pid: str, judged: dict, runtime: str | None = None
             ) -> str | None:
    """`bindable_problem`, once per Participant in one `resolve`: the default's
    walk has already judged the one it settles on."""
    if pid not in judged:
        judged[pid] = bindable_problem(cv, pid, runtime)
    return judged[pid]


def not_default_words(alias: str | None, not_default: dict | None
                      ) -> str | None:
    """The sentence a session is told when it is not its runtime and host's
    default Participant (`resolve`'s `explain`), or None when it is."""
    if not not_default:
        return None
    return (f"This session is {alias}, not this runtime and host's default "
            f"{not_default['default']}: {not_default['why']}. What each "
            f"recorded stays attributed as it was recorded.")


def lineage(cv, pid: str | None) -> tuple[str, str] | None:
    """`(runtime, host)` when `pid` is the DEFAULT Participant of one runtime on
    one host -- `@<Runtime>-CLI-<HOST>` or a later `-<n>` of it -- as every one of
    its session starts says; else None. Two such Participants with the same
    lineage are the same agent under an identity that drifted (`-2`)."""
    if not pid:
        return None
    pairs = {(a.get("runtime"), ((a.get("detail") or {}).get("host_claimed")))
             for a in cv.corpus.operational(actor=pid, act="manual-session-started")}
    if len(pairs) != 1:
        return None
    runtime, host = next(iter(pairs))
    if not runtime:
        return None
    base = default_alias(runtime, host)
    alias = cv.alias(pid) or ""
    if alias != base and not re.fullmatch(re.escape(base) + r"-\d+", alias):
        return None
    return runtime, host_label(host)


def is_session_participant(cv, pid: str | None) -> bool:
    """Whether `pid` has been a hand-started session: the shared participant
    from before WS-I, or any Participant the record shows starting a session."""
    if not pid:
        return False
    from mentis.worker import SESSION_PARTICIPANT
    if cv.alias(pid) == SESSION_PARTICIPANT:
        return True
    return any(True for _ in cv.corpus.operational(
        actor=pid, act="manual-session-started"))


def authorization(value, *, under: str | None = None) -> dict | None:
    """`authorized_by` as it is stored, checked; None when none was said.

    Absent but carried `under` a request, it is that request. A malformed
    value raises `ValueError` naming what is wrong.
    """
    if value is None or value == {}:
        if under:
            return {"source": "request", "note": "", "request": under}
        return None
    if isinstance(value, str):
        value = {"source": "owner-in-chat", "note": value}
    if not isinstance(value, dict):
        raise ValueError("authorized_by is {source, note, request}")
    source = str(value.get("source") or "").strip()
    if source not in AUTHORIZATION_SOURCES:
        raise ValueError(f"authorized_by.source is one of "
                         f"{', '.join(AUTHORIZATION_SOURCES)}")
    note = value.get("note")
    if note is not None and not isinstance(note, str):
        raise ValueError("authorized_by.note is text")
    request = value.get("request")
    if request is not None and not isinstance(request, str):
        raise ValueError("authorized_by.request is a request's reference")
    request = (request or "").strip() or (under if source == "request" else None)
    if source == "request" and not request:
        raise ValueError("authorized_by.source 'request' names the request in "
                         "authorized_by.request, or is carried `under` it")
    return {"source": source, "note": (note or "").strip()[:2000],
            "request": request or None}
