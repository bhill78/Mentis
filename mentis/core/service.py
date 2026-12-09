"""The implementation of the public seam.

There is exactly one of these. The CLI does not have its own path to a runtime,
and the HTTP ingress does not get one either -- they both call these methods.

AGENT EXECUTION IS MARS (`mentis.execution`). Mark IV's Foundation -- runtime
adapters, provisioned homes, private scratch, session adoption, capacity
probes -- is gone; this service reaches an agent only through an `Execution`:
its catalogue (`backends`), one blocking run (`perform`), `cancel` and
`running`. What a run may ask of the record is `mentis.authority`, moved here
from Foundation unchanged.

What is kept is the coordination around a run: an `Instance` per summoned
agent, recorded in the instance corpus; the selection and its `because`; the
grant minted for a run and revoked when it ends; and the mapping of what MARS
reported (`RunResult`) onto the `WorkOutcome` callers already read.
"""

from __future__ import annotations

import json
import math
import sys
import threading
import time
import uuid

from dataclasses import replace

from mentis.api.errors import (
    CorpusNotAttached,
    InstanceNotFound,
    RuntimeNotPresent,
    Unsupported,
)
from mentis.api.types import (
    Address,
    Capability,
    CapacityReading,
    DeliveryOpportunity,
    Instance,
    Liveness,
    ModelInfo,
    Observed,
    Provenance,
    ReleaseResult,
    RuntimeInfo,
    Selection,
    UsageWindow,
    WorkOutcome,
)
from mentis.authority import Authority
from mentis.corpus.store import Corpus, machine_id, require
from mentis.execution import Execution, RunEvent, RunResult, RunSpec
from mentis.execution import send as _send
from mentis.core import requirements as _req
from mentis.core import routing
from mentis.core import selection as _sel
from mentis.core.run_feed import RunFeed

#: What a run's terminal is when MARS reports the turn ended normally.
REPORTED_DONE = "reported_done"

#: Selection's word for a runtime whose capacity MARS did not report.
_NO_CAPACITY = "capacity not reported by MARS"

#: Whether a task's difficulty picks the run's effort (Mark IV's rule). Off:
#: unrequested effort stays the runtime's own default until the owner decides.
_EFFORT_FROM_DIFFICULTY = False

#: How long one `_mars/capacity` answer serves every runtime's `capacity_observe`
#: (the web layer asks runtime by runtime; MARS answers for all at once).
CAPACITY_REUSE_S = 30.0

#: How long a caller that asks to wait for a `_mars/capacity` read waits.
#: Selection never does (WS-P, `prefer_held`): it decides on what is held, or
#: with capacity unknown when nothing is, and a newer answer is read in the
#: background. Waiting here was the 5 s spike in selection -> execution-started,
#: and, with nothing held, the ~1.6 s of a server's first selection.
CAPACITY_WAIT_S = 5.0

#: How long a capacity answer MARS marked `pending` (or an empty one) is held
#: before the next caller asks again.
CAPACITY_PENDING_S = 5.0

#: From what age a held `mars/backends` answer has a newer one read in the
#: background (WS-P). The held one is used meanwhile, whatever its age.
BACKENDS_REFRESH_S = 45.0

#: How often `keep_current` refreshes the held catalogue, and for how long
#: after the last dispatch it goes on doing so. An idle server asks MARS
#: nothing: no probes, and never a capacity read (which starts `/usage`).
KEEP_BACKENDS_S = 50.0
ACTIVE_WINDOW_S = 600.0

#: How old a held answer the judge paths (`execution_usable`, the default
#: `capacity_view`) still use. They never ask MARS; past this they have none.
CAPACITY_STALE_S = 600.0

#: The cooldown a quota failure with no reported reset is held for (owner,
#: 2026-10-29; the holds are made in `mentis.web.quota`). Here only to say
#: when a refusal rests on it alone.
QUOTA_COOLDOWN_S = 3600.0

#: How far past its nominal length a reported reset may lie and the window still
#: be current (#1167): a window nobody has touched reports its reset as the time
#: of the call plus its length, and the reading is stamped before the call. The
#: lower edge only: a window in its last seconds is as live as it ever was.
RESET_WINDOW_SLOP_S = 300

#: The share of its budget left at which a runtime may not be passed over
#: indefinitely (#1167). A chosen number and an intended cliff: at 0.50 the
#: anti-starvation guard applies, just under it never does.
GUARD_SUBSTANTIAL = 0.50


def _number(value) -> bool:
    return (isinstance(value, (int, float)) and not isinstance(value, bool)
            and math.isfinite(value))


def _span(seconds: float) -> str:
    """A duration as a person reads it: `3d 4h`, `5h 12m`, `40m`."""
    seconds = max(0, int(seconds))
    d, rem = divmod(seconds, 86400)
    h, rem = divmod(rem, 3600)
    m = rem // 60
    if d:
        return f"{d}d {h}h"
    if h:
        return f"{h}h {m}m"
    return f"{m}m"


def _figure(w: UsageWindow, now: float) -> str:
    """One window as its runtime reported it: used, left, and when it
    resets. Never compared with another runtime's."""
    left = 1.0 - w.used_fraction
    out = (f"{w.group + ' ' if w.group else ''}{w.label} "
           f"{w.used_fraction:.0%} used, {left:.0%} left")
    if _number(w.resets_at):
        out += f", resets in {_span(float(w.resets_at) - now)}"
    return out


class MentisService:
    """Implements `mentis.api.MentisAPI` over an `Execution`."""

    def __init__(self, corpus_path: str | None = None, *,
                 execution: Execution | None = None) -> None:
        self._corpus: Corpus | None = None
        self.execution: Execution = execution or unavailable_execution(
            "no execution was configured for this service")
        #: WHAT A RUN MAY ASK, AND FOR HOW LONG (`mentis.authority`).
        self.authority = Authority()
        self._machine = machine_id()
        #: Per-call continuity notes. Dispatch runs on its own thread.
        self._thread = threading.local()
        self._lock = threading.RLock()
        # Live instances, this process, this machine. Never durable.
        self._live: dict[str, Instance] = {}
        #: The run each handle is inside now, and what this process observed
        #: of each run it holds -- keyed by the run (its `execution-started`
        #: act), never by the handle many runs pass through.
        self._runs: dict[str, dict] = {}
        #: (run, instance, request, observation) -> option id, None to
        #: refuse, or ... to leave it to the execution. Set by the web layer.
        self.permission_policy = None
        #: (run, workspace) -> the run's consent for MARS ({"mode",
        #: "workspaces"}) or None. Set by the web layer, beside the policy.
        self.run_consent = None
        #: (run, workspace, runtime) -> what the consent adds to the run's
        #: MARS options. Set by the web layer, beside the consent.
        self.run_options = None
        #: (run, instance, delivered, mcp_servers) -> the run's tooling
        #: function for MARS execution (`RunSpec.tooling`), or None. Set by
        #: the web layer, beside the consent (docs/tooling-context.md).
        self.run_tooling = None
        self._run_of: dict[str, str] = {}
        #: WHEN EACH RUNTIME WAS LAST SELECTED, as a sequence number, for the
        #: tie-break in `execution_select`. This process only.
        self._last_selected: dict[str, int] = {}
        self._selections = 0
        #: HOW MANY AUTOMATIC CHOICES PASSED EACH RUNTIME OVER while it was a
        #: known candidate, for the guard in `_by_capacity`. Named, continuity
        #: and narrowed-away traffic never touch it. This process only.
        self._guard_missed: dict[str, int] = {}
        #: The last `_mars/capacity` answer, when it was read (monotonic) and,
        #: when it is empty because the read failed, why. Failures are kept.
        self._capacity: tuple[float, dict, str | None] | None = None
        #: The `_mars/capacity` read in flight, if one is (single flight).
        self._capacity_flight: threading.Event | None = None
        #: MARS's catalogue as last read: (monotonic, MARS generation,
        #: backends), and whether a background refresh is in flight.
        self._backends_held: tuple[float, object, list[dict]] | None = None
        self._backends_flight = False
        #: `keep_current`'s stop signal, once it runs, and when a dispatch
        #: last began (monotonic; `note_activity`).
        self._keeper: threading.Event | None = None
        self._last_activity: float | None = None
        #: The record dispatched workers may query, and where this process
        #: answers about it (`workers_read`).
        self._record: str | None = None
        self._answers_at: str | None = None
        self._writable: tuple[str, ...] = ()
        #: () -> `Conversations.active_execution_rows()`, for the front's live state. Set by the
        #: web layer beside the policy.
        self.active_rows = None
        #: () -> `web.drain.peek`: whether this server drains, and the dispatches it has admitted
        #: and not finished, for the front's `/api/working`. Set by the web layer beside it.
        self.drain_state = None
        if corpus_path:
            self.corpus_attach(corpus_path)
        # M4's front owns production dispatch and its live projection. `live_dispatch` remains a
        # pure oracle for the retained parity tests, but no production callback publishes the
        # retired `_mentis/live` notification.

    #: What a held run's dispatch marks are, for the front (`live_dispatch`). Its events --
    #: `last_event`, `activity` -- and whether MARS runs it, the front observes itself.
    _DISPATCHED = ("run", "instance", "opened_at", "performing_since", "ended_at", "stop",
                   "outcome", "consent_applied", "tooling")

    def live_dispatch(self) -> str:
        """WHAT ONLY THE DISPATCHER KNOWS OF LIVE STATE, as one `json.dumps` (M1, interim
        until M4): its instance handles (`live_now`), each held run's dispatch marks with its
        waiting permissions, in `_runs`' order, and the live executions. Copied under the
        service's lock alone, as `run_observations` copies."""
        with self._lock:
            instances = sorted((i, inst.liveness.value) for i, inst in self._live.items())
            runs = []
            for o in self._runs.values():
                row = {k: o[k] for k in self._DISPATCHED if k in o}
                row["permissions"] = list(dict(o.get("permissions") or {}).values())
                runs.append(row)
        try:
            active = list(self.active_rows()) if self.active_rows is not None else []
        except Exception:                                 # noqa: BLE001
            active = []
        # NOT TAKING NEW WORK (`web.drain`), and what is admitted: `/api/working`'s two members
        # no record moves. Absent when they could not be read, so the front forwards rather than
        # say "not draining".
        drain = {}
        try:
            if self.drain_state is not None:
                got = self.drain_state()
                drain = {"draining": got["draining"], "dispatches_held": got["dispatches_held"]}
        except Exception:                                 # noqa: BLE001
            drain = {}
        return json.dumps({"instances": instances, "runs": runs, "active": active, **drain},
                          default=str, allow_nan=False)

    # -- corpus -------------------------------------------------------------

    def corpus_attach(self, path: str) -> dict:
        c = Corpus(path)
        if not c.is_corpus:
            c.create()
        self._corpus = c
        return {**c.identity(), "attached_path": c.path, "machine_id": self._machine}

    def workers_read(self, corpus_path: str | None,
                     *, answers_at: str | None = None,
                     writable: tuple[str, ...] = ()) -> None:
        """Name the record dispatched workers may query, and where.

        NOT the instance corpus this service attaches. The record a worker is
        asked questions ABOUT is the spine, and only the caller that opened
        the spine knows where it is, so it is said explicitly rather than
        inferred from what happens to be attached here.
        """
        self._record = corpus_path
        self._answers_at = answers_at
        self._writable = tuple(writable)

    def corpus_status(self) -> dict:
        if self._corpus is None:
            raise CorpusNotAttached("no corpus attached")
        return {
            **self._corpus.identity(),
            "attached_path": self._corpus.path,
            "machine_id": self._machine,
            "history_records": len(self._corpus.instance_history()),
        }

    # -- runtimes: MARS backends ---------------------------------------------

    def _backends(self, *, wait: bool = True) -> list[dict]:
        """MARS's catalogue (`mars/backends`), HELD (WS-P). One dispatch asks
        for it several times (binding judge, selection, eligibility, summon,
        provider), and each ask was a round trip to MARS -- which itself
        re-probes every backend, up to 10 s (a runtime whose initialize does
        not answer costs all of it), once its own 60 s cache lapses.

        NOTHING ON THE DISPATCH PATH WAITS FOR IT ONCE ANY ANSWER IS HELD: a
        held catalogue is used whatever its age, and one older than
        `BACKENDS_REFRESH_S`, or from a MARS process since replaced
        (`generation`), has a newer one read in the background. Only when
        nothing was ever held does the caller wait for MARS. `keep_current`
        primes it at server start and keeps it current while idle. Kept only
        for an execution that says which MARS process answered
        (`generation`); an empty answer (MARS unreachable) is never kept.

        A READ NEVER WAITS (`wait=False`, marsresp; m3walks finding A): with
        nothing held it is answered as MARS unreachable (`[]`) at once, and
        one read is started in the background (shared with any already in
        flight), so a MARS that is slow or hung since this server started
        cannot hold `/api/execution` for its 30 s timeout. Dispatch paths
        keep `wait=True`: they need a catalogue to decide on."""
        gen = getattr(self.execution, "generation", None)
        if gen is None:
            return self._backends_read()
        now = time.monotonic()
        with self._lock:
            held = self._backends_held
            start = (held is not None and (held[1] != gen
                                           or now - held[0] >= BACKENDS_REFRESH_S)
                     and not self._backends_flight)
            if start:
                self._backends_flight = True
        if held is not None:
            if start:
                threading.Thread(target=self._backends_refresh,
                                 name="mentis-backends", daemon=True).start()
            return [dict(b) for b in held[2]]
        if not wait:
            with self._lock:
                start = not self._backends_flight
                if start:
                    self._backends_flight = True
            if start:
                threading.Thread(target=self._backends_refresh,
                                 name="mentis-backends", daemon=True).start()
            return []
        got = self._backends_read()
        self._backends_keep(got)
        return got

    def _backends_read(self) -> list[dict]:
        try:
            return [b for b in (self.execution.backends() or [])
                    if isinstance(b, dict) and b.get("id")]
        except Exception:                                 # noqa: BLE001
            return []

    def _backends_keep(self, got: list[dict]) -> None:
        gen = getattr(self.execution, "generation", None)
        with self._lock:
            if got and gen is not None:
                self._backends_held = (time.monotonic(), gen,
                                       [dict(b) for b in got])

    def _backends_refresh(self) -> None:
        try:
            self._backends_keep(self._backends_read())
        finally:
            with self._lock:
                self._backends_flight = False

    def note_activity(self) -> None:
        """A dispatch is happening: `keep_current` keeps the catalogue current
        for `ACTIVE_WINDOW_S` after the latest one."""
        self._last_activity = time.monotonic()

    def keep_current(self) -> None:
        """Prime the held catalogue now, in the background, and keep it current
        every `KEEP_BACKENDS_S` while there has been a dispatch within
        `ACTIVE_WINDOW_S` (`note_activity`); an idle server asks MARS nothing.
        Capacity is never read to keep it warm: selection uses what is held,
        and dispatch starts a read when it begins (`capacity_prime`). Only for
        an execution that says which MARS process answers (`generation`). One
        keeper per service; it stops when the service closes. A refresh that
        fails keeps what is held."""
        if getattr(self.execution, "generation", None) is None:
            return
        with self._lock:
            if self._keeper is not None:
                return
            self._keeper = threading.Event()
            stop = self._keeper

        def keep() -> None:
            first = True
            while not stop.is_set():
                active = (self._last_activity is not None and time.monotonic()
                          - self._last_activity < ACTIVE_WINDOW_S)
                if first or active:
                    first = False
                    try:
                        with self._lock:
                            busy = self._backends_flight
                            if not busy:
                                self._backends_flight = True
                        if not busy:
                            self._backends_refresh()
                    except Exception:                     # noqa: BLE001
                        pass
                stop.wait(KEEP_BACKENDS_S)

        threading.Thread(target=keep, name="mentis-keep-current",
                         daemon=True).start()

    def backends_invalidate(self) -> None:
        """Forget the held catalogue: the next read asks MARS."""
        with self._lock:
            self._backends_held = None

    def _backend(self, runtime: str) -> dict | None:
        return next((b for b in self._backends() if b["id"] == runtime), None)

    def runtime_names(self) -> list[str]:
        """Every runtime MARS lists, available or not."""
        return sorted(b["id"] for b in self._backends())

    def runtimes_discover(self, *, wait: bool = True) -> list[RuntimeInfo]:
        """The runtimes MARS lists. `wait=False` is a read's (`_backends`):
        with no catalogue held yet it lists none rather than wait for MARS."""
        out = []
        for b in self._backends(wait=wait):
            catalogue = b.get("modelCatalogue") or {}
            caps = {Capability.DISCOVER, Capability.INVOKE_HEADLESS}
            if "stdio" in ((b.get("supports") or {}).get("mcp") or ()):
                caps.add(Capability.CALL_MENTIS_TOOLS)
            if self._listed_models(b):
                caps.update((Capability.LIST_MODELS, Capability.REQUEST_MODEL))
            if b.get("efforts"):
                caps.add(Capability.REQUEST_EFFORT)
            # WHAT MARS KNOWS OF IT: measured or declared capabilities, and
            # what it is known to lack, with the evidence. Nothing else is
            # claimed; a name in neither is unknown.
            names = {c.value for c in Capability}
            caps.update(Capability(c) for c in b.get("capabilities") or ()
                        if c in names)
            notes = [f"MARS backend ({b.get('kind') or 'unknown kind'})"]
            raw_lacks = b.get("lacks") or {}
            for name, why in (raw_lacks.items() if isinstance(raw_lacks, dict)
                              else ((x, "") for x in raw_lacks)):
                notes.append(f"lacks {name}" + (f": {why}" if why else ""))
            if not b.get("available"):
                notes.append(f"not available: {b.get('reason') or 'MARS gave no reason'}")
            out.append(RuntimeInfo(
                kind=b["id"],
                # PRESENT MEANS MARS CAN RUN IT NOW. Installed but unavailable
                # (signed out, missing a key) is not a runtime work can go to.
                present=bool(b.get("available")),
                version=(Observed(b.get("version"), Provenance.PROVIDER_REPORTED)
                         if b.get("version") else
                         Observed.unknown("MARS reported no version")),
                executable=Observed.unknown("run by MARS"),
                capabilities=frozenset(caps),
                machine_id=self._machine,
                notes=tuple(notes),
                models_partial_why=(catalogue.get("why")
                                    if catalogue.get("complete") is False else None)))
        return out

    @staticmethod
    def _listed_models(b: dict) -> dict[str, dict]:
        """Merge MARS's two lists by exact id; aliases remain metadata, not ids."""
        listed = {}
        for m in b.get("models") or ():
            slug = m.get("id") if isinstance(m, dict) else m
            if isinstance(slug, str) and slug:
                listed[slug] = dict(m) if isinstance(m, dict) else {"id": slug}
        cat = b.get("modelCatalogue") or {}
        for m in cat.get("models") or ():
            if isinstance(m, dict) and isinstance(m.get("id"), str) and m["id"]:
                listed[m["id"]] = {**listed.get(m["id"], {}), **m}
        return listed

    def models_list(self, runtime: str) -> list[ModelInfo]:
        b = self._backend(runtime)
        if b is None:
            raise RuntimeNotPresent(f"unknown runtime: {runtime}")
        listed = self._listed_models(b)
        cat = b.get("modelCatalogue") or {}
        if not listed:
            raise Unsupported(runtime, "list_models",
                              cat.get("why") or "MARS lists no models for this backend")
        efforts = tuple(str(e) for e in b.get("efforts") or ())
        names = b.get("modelNames") if isinstance(b.get("modelNames"), dict) else {}
        # WHO SERVES IT, as MARS's catalogue says (`modelProviders`), never guessed from
        # the slug here: absent means the runtime serves the model itself.
        providers = b.get("modelProviders") if isinstance(b.get("modelProviders"), dict) else {}
        out = []
        legacy = {m.get("id") if isinstance(m, dict) else m: m
                  for m in b.get("models") or ()}
        for slug, details in listed.items():
            # WHERE THE LIST CAME FROM, as MARS says it (`modelsFrom`): an
            # agent's own model option, or `agy models`.
            # Preserve established hosted picker fields for legacy-listed models.
            # Catalogue-only rows (and local metadata) use per-model facts, never
            # a runtime-wide effort vocabulary for a model whose efforts are unknown.
            old = slug in legacy and runtime != "local"
            m = legacy.get(slug)
            if old:
                prior = dict(m) if isinstance(m, dict) else {}
                details["aliases"] = prior.get("aliases") or []
                details["catalogue"] = prior.get("catalogue", b.get("modelsFrom"))
            else:
                details.setdefault("catalogue", b.get("modelsFrom") or cat.get("source"))
            out.append(ModelInfo(
                slug=slug, runtime=runtime,
                efforts=efforts if old or not cat else tuple(details.get("efforts") or ()),
                default_effort=None if old else details.get("defaultEffort"),
                context_window=None if old else details.get("contextWindow"),
                locality="unknown" if old else details.get("locality") or "unknown",
                display_name=((m.get("name") if isinstance(m, dict) else None)
                              or names.get(slug)
                              or (None if old else details.get("displayName")) or None),
                provider=providers.get(slug),
                details=details))
        return out

    def _capacity_read(self, flight: threading.Event) -> None:
        """One `_mars/capacity` read, on its own thread. Whatever it gives --
        an answer, an empty one, or a failure -- is kept for
        `CAPACITY_REUSE_S`, so a MARS that cannot answer is not asked again
        by every caller behind it."""
        read = getattr(self.execution, "capacity", None)
        why = None
        try:
            report = read() if callable(read) else {}
        except Exception as exc:                          # noqa: BLE001
            report, why = {}, f"MARS's capacity read failed ({exc})"
        if not isinstance(report, dict):
            report, why = {}, "MARS's capacity answer was not a report"
        # A PENDING OR EMPTY ANSWER IS NOT AN ANSWER TO KEEP: MARS was still
        # taking its reading (`pending: true`). It is held, so nothing waits,
        # but only for `CAPACITY_PENDING_S`, after which the next caller
        # starts another read; its runtimes read as unknown meanwhile.
        at = time.monotonic()
        if (not report and why is None) or any(
                isinstance(v, dict) and v.get("pending") is True
                for v in report.values()):
            at -= max(0.0, CAPACITY_REUSE_S - CAPACITY_PENDING_S)
        with self._lock:
            self._capacity = (at, report, why)
            self._capacity_flight = None
        flight.set()

    def capacity_prime(self) -> None:
        """Start a `_mars/capacity` read in the background if the held answer
        is missing or older than `CAPACITY_REUSE_S` and none is in flight.
        Never waits. Dispatch calls it as it begins, so the read overlaps the
        record reads that come before selection."""
        now = time.monotonic()
        with self._lock:
            held = self._capacity
            if self._capacity_flight is not None or (
                    held is not None and now - held[0] < CAPACITY_REUSE_S):
                return
            flight = self._capacity_flight = threading.Event()
        threading.Thread(target=self._capacity_read, args=(flight,),
                         name="mentis-capacity", daemon=True).start()

    def _capacity_answer(self, wait: float | None = None, *,
                         cached_only: bool = False,
                         prefer_held: bool = False) -> tuple[dict, str | None]:
        """MARS's `_mars/capacity` and, when it says nothing, why.

        SINGLE FLIGHT. `_mars/capacity` can start runtime processes and take
        over a minute, so one read is in flight at a time, on its own
        thread, and every caller shares it. `wait` bounds how long THIS
        caller waits for it (None: until it answers); a caller that stops
        waiting gets the last answer already held, and the read goes on.

        `cached_only` never asks MARS: the answer already held, up to
        `CAPACITY_STALE_S` old, or nothing. What the judge paths use.

        `prefer_held` is selection's (WS-P): any answer already held is used
        AT ONCE, whatever its age, and one older than `CAPACITY_REUSE_S` has a
        newer one read in the background for the next decision. Only when
        nothing is held at all does the caller wait, at most `wait`. Quota
        holds come from the record, not from this, so a runtime that just
        failed for quota is held whatever the capacity answer's age.
        """
        now = time.monotonic()
        with self._lock:
            held = self._capacity
            if cached_only:
                if held is not None and now - held[0] < CAPACITY_STALE_S:
                    return held[1], held[2]
                return {}, ("no capacity report is held yet, and this judgement "
                            "does not ask MARS for one")
            if held is not None and now - held[0] < CAPACITY_REUSE_S:
                return held[1], held[2]
            if prefer_held:
                # NOTHING HELD YET (a server's first dispatch, before its
                # start-up read has landed) is not waited for either: the
                # runtimes read as unknown, as MARS's own first answer for a
                # `/usage` runtime would say anyway (`pending`), and the
                # record's quota holds still apply.
                answer = ((held[1], held[2]) if held is not None else
                          ({}, "no capacity answer is held yet; MARS is being "
                               "asked in the background"))
                start = self._capacity_flight is None
                if start:
                    flight = self._capacity_flight = threading.Event()
                if start:
                    threading.Thread(target=self._capacity_read, args=(flight,),
                                     name="mentis-capacity", daemon=True).start()
                return answer
            flight = self._capacity_flight
            start = flight is None
            if start:
                flight = self._capacity_flight = threading.Event()
        if start:
            threading.Thread(target=self._capacity_read, args=(flight,),
                             name="mentis-capacity", daemon=True).start()
        if flight.wait(wait):
            with self._lock:
                held = self._capacity
            if held is not None:
                return held[1], held[2]
        got, _ = self._capacity_answer(cached_only=True)
        return got, (None if got else
                     f"MARS's capacity answer did not arrive within {wait:g} s")

    def _capacity_report(self) -> dict:
        """MARS's `_mars/capacity`, reused for `CAPACITY_REUSE_S`. An
        Execution without it, or a failed read, is an empty answer."""
        return self._capacity_answer()[0]

    def capacity_observe(self, runtime: str) -> CapacityReading:
        """What MARS says is left of this runtime's quota (`_mars/capacity`),
        windows kept separate and in the runtime's own labels. A runtime MARS
        reports nothing for is an empty reading saying why -- never zero."""
        return self._reading(runtime, *self._capacity_answer())

    def _reading(self, runtime: str, report: dict,
                 why_none: str | None = None) -> CapacityReading:
        """One runtime's reading out of a `_mars/capacity` answer."""
        r = report.get(runtime)
        now = time.time()
        if isinstance(r, dict) and r.get("pending") is True:
            # MARS HAS NO READING YET: unknown, never "no quota" or "plenty",
            # whatever an in-band figure beside it says. Quota holds from the
            # record still apply.
            return CapacityReading(runtime=runtime, machine_id=self._machine,
                                   observed_at=now, notes=(
                                       f"MARS is still taking {runtime}'s capacity "
                                       f"reading (pending)",))
        if not isinstance(r, dict):
            return CapacityReading(runtime=runtime, machine_id=self._machine,
                                   observed_at=now, notes=(
                                       why_none or f"{_NO_CAPACITY} for {runtime}",))
        windows = []
        for w in r.get("windows") or ():
            if not isinstance(w, dict) or not w.get("label"):
                continue
            used = w.get("usedFraction")
            windows.append(UsageWindow(
                label=str(w["label"]),
                used_fraction=float(used) if isinstance(used, (int, float))
                and not isinstance(used, bool) else None,
                window_seconds=w.get("windowSeconds")
                if isinstance(w.get("windowSeconds"), int) else None,
                resets_at=w.get("resetsAt")
                if isinstance(w.get("resetsAt"), (int, float)) else None,
                provenance=Provenance.PROVIDER_REPORTED,
                raw=dict(w.get("raw") or {}),
                # `modelGroup`: a model-scoped window MARS keeps out of `group` so
                # readers before model-selection judge it as before (Claude Fable).
                group=next((g for g in (w.get("group"), w.get("modelGroup"))
                            if isinstance(g, str) and g), None)))
        groups = r.get("modelGroups") if isinstance(r.get("modelGroups"), dict) else {}
        observed = r.get("observedAt")
        return CapacityReading(
            runtime=runtime, machine_id=self._machine,
            observed_at=float(observed) if isinstance(observed, (int, float)) else now,
            windows=tuple(windows),
            plan=(Observed(r["plan"], Provenance.PROVIDER_REPORTED)
                  if isinstance(r.get("plan"), str) and r["plan"] else None),
            notes=tuple(str(n) for n in r.get("notes") or ()),
            model_groups=tuple((str(k), str(v)) for k, v in groups.items()),
            local=dict(r["local"]) if isinstance(r.get("local"), dict) else None)

    def delivery_opportunities(self, runtime: str) -> list[DeliveryOpportunity]:
        return []

    # -- capacity, as selection reads it (lifted from Mark IV) ----------------

    def capacity_view(self, runtime: str, model: str | None = None,
                      holds=None, fresh: bool = False) -> dict:
        """What this runtime's OWN report, and any quota hold on it, say about
        taking work now (Mark IV `Foundation.capacity_view`).

        `state` is `exhausted`, `available` or `unknown`, and `why` says it
        with the figures. Never a fraction compared with another runtime's.

        EXHAUSTED means a live, provider-reported window at 100% used. Where
        windows belong to model groups (Antigravity), the group serving
        `model` decides; with no model placed, the runtime is exhausted only
        if every group is. An ACTIVE QUOTA HOLD (`holds[runtime]`, made from
        the record's own quota failures by `mentis.web.quota`, `until` still
        ahead) also makes it exhausted, with the hold's own why: a hold naming
        no model matches every model, and one naming a model matches a run of
        exactly that model (`_hold_on`).

        `expires_at`: for an AVAILABLE runtime, the reset instant of its
        budget window (the longest stated window: what is lost at reset);
        for an EXHAUSTED one, when the exhaustion is known to end (the
        exhausted windows' reset, the hold's `until`). None when not known.

        `fresh` reads MARS (single flight, bounded wait) -- only selection on
        dispatch's own thread does. Otherwise only an answer already held is
        used and MARS is never asked: the judge paths must not stall.
        """
        report, why_none = (self._capacity_answer(CAPACITY_WAIT_S, prefer_held=True) if fresh
                            else self._capacity_answer(cached_only=True))
        # ASKED OF MARS ONLY WHERE A HOLD IS THERE TO BE MATCHED.
        default = (routing.default_model_of(self._backend(runtime))
                   if not model and isinstance(holds, dict) and holds.get(runtime)
                   else None)
        return self._view(self._reading(runtime, report, why_none), model,
                          holds, time.time(), default)

    @staticmethod
    def _hold_on(runtime: str, model: str | None, holds, now: float,
                 default: str | None = None):
        """The quota hold that applies to this run, or None: the
        longest-standing of the runtime's scopes that match.

        A runtime-wide hold matches every model, and a model's hold matches a
        run of exactly that model. The run's model is what was asked, else the
        runtime's advertised default. WITH NEITHER, THE MODEL THAT WOULD RUN IS
        NOT KNOWN, so a model's hold matches conservatively: it may well be the
        one that just ran out."""
        h = (holds or {}).get(runtime) if isinstance(holds, dict) else None
        if not isinstance(h, dict):
            return None
        running = model or default
        scopes = h.get("scopes") if isinstance(h.get("scopes"), list) else [h]
        live = [s for s in scopes if isinstance(s, dict)
                and _number(s.get("until")) and s["until"] > now
                and (s.get("model") is None or running is None
                     or s["model"] == running)]
        return max(live, key=lambda s: s["until"]) if live else None

    @staticmethod
    def _cooldown(hold: dict) -> bool:
        """Whether a hold rests only on the cooldown, not a reported reset."""
        if isinstance(hold.get("cooldown"), bool):
            return hold["cooldown"]
        since = hold.get("since")
        return _number(since) and abs(hold["until"] - since - QUOTA_COOLDOWN_S) < 1

    def _view(self, reading: CapacityReading, model: str | None, holds,
              now: float, default: str | None = None) -> dict:
        kind = reading.runtime
        v = self._report_view(reading, model, now)
        hold = self._hold_on(kind, model, holds, now, default)
        v["cooldown"] = False
        if hold is None:
            return v
        why = str(hold.get("why") or f"{kind}: held after a quota failure")
        if hold.get("model"):
            why += f" (model {hold['model']})"
        why += f", held until {_span(hold['until'] - now)} from now"
        if v["state"] == "exhausted":
            ends = (None if v["expires_at"] is None
                    else max(v["expires_at"], hold["until"]))
            return {**v, "why": f"{v['why']}; {why}", "expires_at": ends,
                    "held": True}
        return {**v, "state": "exhausted", "why": why,
                "expires_at": hold["until"], "budget_left": None,
                "held": True, "cooldown": self._cooldown(hold)}

    def _report_view(self, reading: CapacityReading, model: str | None,
                     now: float) -> dict:
        """Mark IV's `capacity_view` over one reading, adapted: no machine,
        the no-report why from the reading's own note, and the exhausted
        state carrying when it ends."""
        kind = reading.runtime

        def out(state, why, expires_at=None, budget_left=None, figures=()):
            return {"state": state, "why": why, "expires_at": expires_at,
                    "budget_left": budget_left, "figures": list(figures)}

        if not reading.windows:
            note = reading.notes[0] if reading.notes else (
                f"{_NO_CAPACITY} for {kind}")
            return out("unknown", f"{kind}: capacity unknown ({note})")
        valid = [w for w in reading.windows
                 if w.provenance == Provenance.PROVIDER_REPORTED
                 and _number(w.used_fraction)
                 and 0 <= w.used_fraction <= 1
                 and (w.resets_at is None or
                      (_number(w.resets_at)
                       and (not w.window_seconds or
                            w.resets_at - w.window_seconds - RESET_WINDOW_SLOP_S
                            <= reading.observed_at < w.resets_at)))]
        windows = [w for w in valid if w.resets_at is None or w.resets_at > now]
        if not windows:
            return out("unknown", f"{kind}: capacity unknown (no verified "
                                  f"figures in the current reset period)")
        groups = sorted({w.group for w in reading.windows if w.group})
        # A WINDOW WITH NO GROUP IS THE ACCOUNT'S, shared by every model (Claude's
        # `seven_day` beside its Fable-only `seven_day_fable`); a grouped window
        # serves only the models placed in its group. A model outside every
        # group is judged on the shared windows alone, never on another
        # group's (model-selection integration, 2026-11-12).
        shared = any(w.group is None for w in reading.windows)
        if groups:
            placed = dict(reading.model_groups).get(model) if model else None
            if model and model in dict(reading.model_groups) and placed not in groups:
                return out("unknown", f"{kind}: model has no verified quota group")
            # No group placed (or no model): with shared windows, some model
            # draws on no group, so only the shared windows judge it; without
            # them (Antigravity), every group is judged, as before.
            judged = ([placed] if placed in groups
                      else [] if shared else groups)
            if shared:
                judged = [None] + judged
        else:
            judged = [None]
        pools = {g: [w for w in windows if w.group == g] for g in judged}
        full = [g for g, ws in pools.items()
                if any(w.used_fraction >= 1.0 for w in ws)]
        grouped = [g for g in judged if g is not None]
        figures = [_figure(w, now) for ws in pools.values() for w in ws]

        def freed(g):
            resets = [w.resets_at for w in pools[g] if w.used_fraction >= 1.0]
            return None if None in resets else max(resets)

        # EXHAUSTED: a full shared window stops every model; otherwise every
        # group judged is full (a model's own group, or all of them when the
        # model is not placed).
        if (None in full) or (grouped and all(g in full for g in grouped)):
            ends = [e for e in (freed(g) for g in full) if e is not None]
            what = (f"group {', '.join(g or 'shared' for g in full)}" if groups else ", ".join(
                w.label for w in windows if w.used_fraction >= 1.0))
            return out("exhausted",
                       f"{kind}: exhausted by its own report ({what} at 100%"
                       + (f", resets in {_span(min(ends) - now)}" if ends else "")
                       + ")", min(ends) if ends else None, None, figures)
        if not any(ws for g, ws in pools.items() if g not in full):
            return out("unknown", f"{kind}: no live figures for the applicable pool",
                       figures=figures)
        expiries, lefts = [], []
        for g, ws in pools.items():
            if g in full and groups:
                continue
            # An expired long window leaves the budget unknown; a still-live
            # short pacing window is not promoted to the budget window.
            sized = [w for w in reading.windows if w.group == g
                     and _number(w.window_seconds) and w.window_seconds > 0]
            longest = max(sized, key=lambda w: w.window_seconds) if sized else None
            live = longest in ws and longest.resets_at is not None
            expiries.append(longest.resets_at if live else None)
            lefts.append(1.0 - longest.used_fraction if live else None)
        expires_at = None if not expiries or None in expiries else max(expiries)
        budget_left = None if not lefts or None in lefts else min(lefts)
        if groups:
            why = (f"{kind}: available by its own report ("
                   + "; ".join(figures) + ")"
                   + (f" (group {', '.join(full)} exhausted, others not)"
                      if full else ""))
        else:
            why = (f"{kind}: available by its own report ("
                   + ", ".join(f"{w.label} {w.used_fraction:.0%}"
                               for w in windows) + ")")
        return out("available", why, expires_at, budget_left, figures)

    @staticmethod
    def _compact(v: dict) -> dict:
        """What `selection_inputs` keeps of a view: never the reading."""
        return {k: v.get(k) for k in ("state", "why", "expires_at", "budget_left")}

    def _by_capacity(self, open_: list[dict], backends: list[dict],
                     views: dict) -> tuple[dict, list[str], list[dict], bool, bool]:
        """Which of the eligible, unexhausted runtimes takes unbound work, and
        the account of why (Mark IV `Foundation._by_capacity`, owner ruling
        ent-809e30307e4c): by actual capacity and reset time, preferring
        capacity that would otherwise expire unused; no invented score;
        unknown stays unknown. In this order, nothing weighted or summed:

          1. AVAILABLE with a known budget reset and budget left: the most
             of its budget that would go unused per hour left to its reset.
          2. UNKNOWN -- no figures, or no reset for its budget window. Kept
             and said; never treated as full or as empty.
        Within a tier, equal (or no) figures fall back to the runtime
        selected least recently by this process, then MARS's catalogue
        order -- the old rule, kept as the last tie-break.

        ONE GUARD AGAINST BEING PASSED OVER FOR GOOD (#1167). A known runtime
        with `GUARD_SUBSTANTIAL` of its budget left is overdue once it has
        missed max(2, known candidates here) automatic choices it was a known
        candidate for. An overdue runtime goes first: the most missed, then
        selected longest ago here, most budget left, the pace above, catalogue.
        Being chosen automatically clears its count; only a choice made here
        changes any count, so named, continuity and narrowed-away traffic age
        nothing. `ranking` is the order applied, guard picks first;
        `normal_order` is where the pace alone would have put each.

        Returns the chosen backend, the account, the ranking, whether the
        last tie-break decided it, and whether the guard did.
        """
        order = {b["id"]: n for n, b in enumerate(backends)}
        with self._lock:
            last_selected = dict(self._last_selected)
            missed = dict(self._guard_missed)
        now = time.time()
        rows = []
        for b in open_:
            v = views[b["id"]]
            known = (v["state"] == "available" and _number(v["expires_at"])
                     and _number(v.get("budget_left")))
            pace = None
            if known:
                hours = max((v["expires_at"] - now) / 3600.0, 1.0 / 60)
                pace = v["budget_left"] / hours
            rows.append((0 if known else 1, -pace if known else 0.0,
                         last_selected.get(b["id"], -1), order[b["id"]],
                         b, v, pace))
        rows.sort(key=lambda r: r[:4])
        normal_order = {r[4]["id"]: n for n, r in enumerate(rows)}
        leader = rows[0][4]["id"]
        known_rows = [r for r in rows if r[0] == 0]
        overdue_at = max(2, len(known_rows))

        def missed_by(r):
            return missed.get(r[4]["id"], 0)

        def substantial(r):
            return r[0] == 0 and r[5]["budget_left"] >= GUARD_SUBSTANTIAL

        overdue = sorted(
            (r for r in known_rows
             if substantial(r) and missed_by(r) >= overdue_at),
            key=lambda r: (-missed_by(r), r[2], -r[5]["budget_left"], r[1], r[3]))
        late = {r[4]["id"] for r in overdue}
        rows = overdue + [r for r in rows if r[4]["id"] not in late]
        names = {0: "available", 1: "capacity or budget reset unknown"}
        account = []
        for r in rows:
            tier, b, v, pace = r[0], r[4], r[5], r[6]
            line = f"{b['id']}: {names[tier]}"
            if v["figures"]:
                line += " (" + "; ".join(v["figures"]) + ")"
            if tier == 0:
                # The exact share beside the rounded one: 49.6% reads as 50%.
                line += (f"; {v['budget_left']:.0%} of its budget window "
                         f"unused with {_span(v['expires_at'] - now)} to its "
                         f"reset: {pace * 100:.2f}% of it per hour would go "
                         f"unused; {v['budget_left']:.6g} left is "
                         f"{'' if substantial(r) else 'not '}substantial "
                         f"(>= {GUARD_SUBSTANTIAL}), {missed_by(r)} automatic "
                         f"choices missed, overdue at {overdue_at}")
            account.append(line)
        guarded = bool(overdue)
        first = rows[0]
        tier, neg, chosen = first[0], first[1], first[4]
        if guarded:
            even = [r for r in overdue[1:] if missed_by(r) == missed_by(first)]
            tied = [r[4]["id"] for r in even]
            lru_decided = any(r[2] != first[2] for r in even)
            reason = (f"anti-starvation guard: {first[5]['budget_left']:.6g} of "
                      f"its budget left is substantial (>= {GUARD_SUBSTANTIAL}) "
                      f"and it missed {missed_by(first)} automatic choices it "
                      f"was a known candidate for (overdue at {overdue_at}); "
                      f"by pace alone it would have been {leader}")
            if tied:
                reason += (f"; tied with {tied} on those, so by the older last "
                           f"selection here, more budget left, pace, then "
                           f"MARS's catalogue order")
        else:
            tied = [r[4]["id"] for r in rows[1:] if r[0] == tier and r[1] == neg]
            lru_decided = bool(tied)
            reason = {0: ("the largest share of its budget would otherwise expire "
                          "unused per hour left to its reset (owner, 2026-10-26: "
                          "time left and amount left, together)"),
                      1: "no eligible runtime has a verified live budget reset"}[tier]
            if tied:
                reason += (f"; tied with {tied} on that, so of those it is the "
                           f"least recently selected here, then by MARS's "
                           f"catalogue order")
        ranking = [{"runtime": r[4]["id"], "tier": r[0],
                    "expires_at": r[5]["expires_at"],
                    "budget_left": r[5].get("budget_left"),
                    "unused_per_hour": r[6],
                    "last_selected": r[2], "catalogue_order": r[3],
                    "normal_order": normal_order[r[4]["id"]],
                    "substantial": substantial(r),
                    "missed_opportunities": missed_by(r),
                    "overdue_at": overdue_at,
                    # Below zero: how many more misses until it is overdue.
                    "overdue_distance": missed_by(r) - overdue_at,
                    "overdue": r[4]["id"] in late,
                    "guard_selected": guarded and r is first} for r in rows]
        with self._lock:
            for r in known_rows:
                self._guard_missed[r[4]["id"]] = (
                    self._guard_missed.get(r[4]["id"], 0) + 1)
            self._guard_missed[chosen["id"]] = 0
        return chosen, [
            "capacity ranking, each by its own report, no score; expected "
            "task consumption unknown, only exhaustion is judged: "
            + " | ".join(account),
            f"runtime {chosen['id']} chosen: {reason}"], ranking, lru_decided, guarded

    # -- selection ----------------------------------------------------------

    def _models_of(self, b: dict) -> set[str]:
        """Every id that selects a model on this backend: its `models`, and,
        where MARS gives a `modelCatalogue`, each listed id and every alias
        the runtime reports for one."""
        out = {str(m.get("id") if isinstance(m, dict) else m)
               for m in b.get("models") or () if m}
        cat = _sel.catalogue_of(b)
        for m in (cat or {}).get("models") or ():
            if isinstance(m, dict) and isinstance(m.get("id"), str) and m["id"]:
                out.add(m["id"])
                out.update(a for a in m.get("aliases") or ()
                           if isinstance(a, str) and a)
        return out

    @staticmethod
    def _refused_words(b: dict, model: str | None) -> str | None:
        """What MARS saw when the runtime refused this model, if it did."""
        if not model:
            return None
        for m in (_sel.catalogue_of(b) or {}).get("models") or ():
            if not isinstance(m, dict):
                continue
            if model == m.get("id") or model in (m.get("aliases") or ()):
                if m.get("status") == "refused":
                    return (f"MARS saw {b.get('id')} refuse model {model!r}"
                            + (f" ({m['statusWhy']})" if m.get("statusWhy")
                               else ""))
        return None

    #: THE CAPABILITIES WORK MAY BE TRIED WITHOUT, when nobody has established
    #: them either way (#1268). Trying is harmless and visible for these: a run
    #: that cannot build the UI or drive a browser fails the attempt and says
    #: so (`record_verdict` `lacks`). For every other capability an unknown
    #: still excludes, as it always has: work kept on local compute
    #: (`reach_local_models`) must not reach a hosted runtime because nothing
    #: said otherwise. Widening this is the owner's decision.
    TRIABLE = frozenset({Capability.BUILD_UI.value, Capability.DRIVE_BROWSER.value})

    #: THE RUNTIMES THAT RUN ONLY WHEN NAMED (#1167: Antigravity is used in
    #: gemini's place). Never a candidate for automatic selection, continuity
    #: included; naming one runs it as any other.
    NAMED_ONLY = frozenset({"gemini"})

    def runtime_contract(self, runtime: str, holds=None) -> dict:
        """The runtime capability contract MARS declares for `runtime`
        (`mentis.core.runtime_contract`), with what Mentis knows of its quota
        laid over it: a capacity view that is exhausted -- the runtime's own
        report at 100%, or a quota hold from the record (`holds`, as
        `quota.quota_holds` gives them) -- makes it temporarily unavailable.
        Only capacity already held is read: this never waits on MARS.

        THE STATES DECIDE, NOT THE NAME. New code asks this, never which
        runtime it is (program §12)."""
        from mentis.core import runtime_contract as RC
        contract = RC.of_backend(self._backend(runtime))
        try:
            view = self.capacity_view(runtime, holds=holds)
        except Exception:                                 # noqa: BLE001
            view = {}
        if view.get("state") == "exhausted":
            return RC.with_quota(contract,
                                 held=view.get("why") if view.get("held") else None,
                                 exhausted=view.get("why") or "exhausted by its own report")
        return contract

    def _blocks(self, name: str, verdict: str) -> bool:
        """Whether this verdict keeps work requiring `name` off a runtime."""
        return verdict == "unsupported" or (verdict == "unknown"
                                            and name not in self.TRIABLE)

    def eligibility(self, runtime: str, requires, model: str | None = None) -> dict:
        """Can this backend meet each named requirement -- and is that KNOWN.

        THREE ANSWERS, NEVER TWO. SUPPORTED when MARS's catalogue says so
        (`call_mentis_tools`: the backend takes stdio MCP servers; anything
        else: named in the `capabilities` it reports). UNSUPPORTED when MARS
        reports the backend LACKS it (`lacks`, with its evidence; or, for
        `call_mentis_tools`, an MCP list without stdio). UNKNOWN otherwise:
        nothing measured either way. Unknown is not inability -- treating it
        as one refused every browser review because no runtime had declared
        anything (#1268) -- and it is not ability either: for the capabilities
        work may be tried without (`TRIABLE`) selection prefers what is
        confirmed and says when it chose without it; for the rest an unknown
        still excludes.
        """
        b = self._backend(runtime) or {}
        declared = {str(c) for c in b.get("capabilities") or ()}
        raw_lacks = b.get("lacks") or {}
        lacks = ({str(k): str(v or "") for k, v in raw_lacks.items()}
                 if isinstance(raw_lacks, dict)
                 else {str(k): "" for k in raw_lacks})
        mcp = (b.get("supports") or {}).get("mcp")
        if "stdio" in (mcp or ()):
            declared.add(Capability.CALL_MENTIS_TOOLS.value)
        elif isinstance(mcp, list):
            lacks.setdefault(Capability.CALL_MENTIS_TOOLS.value,
                             f"MARS lists {runtime}'s MCP transports as {mcp}, "
                             f"without stdio")
        known = {c.value for c in Capability}
        out = {}
        for name in requires or ():
            if name in declared:
                out[name] = {"verdict": "supported", "scope": runtime,
                             "evidence": f"MARS lists {runtime} with {name}"}
            elif name in lacks:
                out[name] = {"verdict": "unsupported", "scope": runtime,
                             "evidence": (f"MARS reports {runtime} lacks {name}"
                                          + (f": {lacks[name]}" if lacks[name]
                                             else ""))}
            elif name not in known:
                # NOTHING CAN HAVE A NAME NO RUNTIME CAN DECLARE: known not to
                # be met, everywhere -- not unknown.
                out[name] = {"verdict": "unsupported", "scope": runtime,
                             "evidence": (f"{name!r} is not a capability any "
                                          f"runtime can declare, so nothing "
                                          f"here can judge it")}
            else:
                out[name] = {"verdict": "unknown", "scope": runtime,
                             "evidence": (f"MARS does not say whether {runtime} "
                                          f"has {name}")}
        return out

    def eligible(self, runtime: str, requires, model: str | None = None) -> bool:
        """Whether nothing it requires keeps the work off this runtime: none
        is known missing, and any unknown is one work may be tried without
        (`TRIABLE`). What is confirmed is preferred where a choice is made
        (`execution_select`)."""
        return not any(self._blocks(n, r["verdict"]) for n, r in
                       self.eligibility(runtime, requires, model).items())

    def execution_select(
        self,
        *,
        difficulty: str = "ordinary",
        runtime: str | None = None,
        model: str | None = None,
        effort: str | None = None,
        requires=(),
        avoid: str | None = None,
        considered=(),
        prefer: str | None = None,
        holds=None,
        tier: str | None = None,
        tier_sources=(),
        need: dict | None = None,
        requirements: dict | None = None,
        standing=None,
        evidence=None,
    ) -> Selection:
        """Resolve a runtime/model/effort, and say what informed the choice.

        Runtimes are MARS backends; one is usable when MARS reports it
        available. `requires` NARROWS who is eligible and nothing else. An
        explicit runtime or model is a constraint: refused, never substituted.

        CAPACITY (Mark IV `Foundation.select`, owner approval 2026-10-29).
        Automatic selection reads each eligible runtime's capacity view --
        its own reported windows, and `holds`, the quota holds the record's
        failures put on it -- and, right after the requirement and model
        filters and BEFORE review avoidance, drops the `NAMED_ONLY` ones (if
        that leaves none, it refuses, saying so) and then the exhausted ones.
        If that leaves none, it refuses, naming the soonest expiry. Then review
        avoidance, then continuity (`prefer`), then `_by_capacity`, whose
        last tie-break is the runtime selected least recently here, then
        MARS's catalogue order. A NAMED runtime is never substituted: its
        exhaustion is said in `because` and `inputs["disclosed"]`.

        It never waits on MARS once any capacity answer is held (WS-P): it
        decides on the newest held one, and a newer one is read in the
        background. Only a process's first selection, with nothing held,
        waits for the read, at most `CAPACITY_WAIT_S`.

        `prefer` is CONTINUITY, not a constraint: the runtime of a handle this
        Participant already holds for this binding. Among the eligible it wins
        before the rotation, so a Participant's next request in a Conversation
        stays where its last one ran instead of being rotated onto a runtime
        nothing here has tried (2026-10-27: the Caretaker's search went from
        Codex to Gemini that way, and Gemini's web search hung for 900 s). It
        is ignored when that runtime is not eligible, not available, or is the
        one a review must avoid.

        `tier` IS WHAT THE WORK NEEDS (`mentis.core.routing`), and it fills only
        what nobody named. Among runtimes that advertise tuples:

          * nothing fixed: the least sufficient tuple that survives the gates
            above. None surviving is refused, naming what was considered; it
            is never lowered. No tuple anywhere is the legacy path, recorded
            as `tier_unfulfilled` = `no_catalogue_metadata`.
          * a fixed runtime, model or effort: the tier fills the rest inside
            it. Where it cannot, the fixed fields run with the remainder left
            to the runtime, recorded as `tier_unfulfilled` = `fixed_binding`.
            A fixed field is never replaced.

        Holds are judged per tuple, so a held model yields to its sibling. A
        named model all of whose offering runtimes are held or exhausted still
        runs on the best of them, disclosed. A named effort alone places
        nothing: selection is as it was, and the effort is passed exactly.
        Review independence is a preference among what is adequate, and its
        loss is disclosed. All of it is said in `inputs["routing"]`.

        THE DEFAULT TIER IS SOFT (`"default"` in `tier_sources`): where no
        adequate tuple survives it is not refused but falls through to the
        legacy path, recorded as `tier_unfulfilled` = `no_adequate_tuple`.

        A MODEL AND EFFORT THAT CONFLICT ARE NEVER SENT (`routing.effort_conflicts`):
        such a runtime is dropped before anything judges it, and refused when it
        was named or nothing else is left. Neither field is ever changed to fit.
        """
        # WHERE SELECTION'S OWN TIME GOES (WS-P), in ms: the catalogue, the
        # capacity answer, and the whole decision.
        t0 = time.perf_counter()
        backends = self._backends()
        spent = {"backends_ms": round((time.perf_counter() - t0) * 1000, 1)}
        inputs = {"difficulty": difficulty, "runtime": runtime, "model": model,
                  "effort": effort, "requires": list(requires or ()),
                  "avoid": avoid, "considered": list(considered or ()),
                  "prefer": prefer,
                  "evaluated_at": time.time(),
                  "backends": [{k: b.get(k) for k in ("id", "available", "reason")}
                               for b in backends],
                  "last_selected": dict(self._last_selected)}
        because: list[str] = list(considered or ())
        dims: list[str] = []
        route = {"required_tier": tier,
                 "target_effort": routing.TARGET_EFFORT.get(tier),
                 "tier_sources": list(tier_sources or ()),
                 "tier_unfulfilled": None, "tier_unfulfilled_because": None,
                 "selected_tier": None, "considered": []}
        filled_model = filled_effort = picked_row = None
        # WHAT THE WORK NEEDS OF A MODEL (`mentis.core.requirements`): given,
        # or read from the tier for a caller that names only a tier.
        need_ = dict(need) if need else (_req.need_of_tier(tier) if tier else None)
        if need_ and not tier:
            tier = _req.tier_of(need_)
            route.update(required_tier=tier,
                         target_effort=routing.TARGET_EFFORT[tier])
        statements = (list(standing) if standing is not None
                      else _sel.standing(None))
        explore, explore_not = (_req.exploratory_allowed(requirements, need_)
                                if need_ and requirements else (False, None))
        if explore_not:
            because.append(explore_not)
        # EVERY CANDIDATE JUDGED, WHATEVER HAPPENS TO IT: recorded as
        # `selection.candidates`, so nothing is dropped without a reason.
        listed: dict = {}
        unlisted: list = []
        # WHY A RUNTIME'S STILL-ELIGIBLE CANDIDATES WERE NOT CHOSEN, when it
        # was a reason about the runtime (review independence, confirmed
        # capability, least sufficient, capacity ranking, continuity).
        passed_over: dict = {}
        present = [b for b in backends if b.get("available")]
        unlisted += [{"runtime": b["id"], "model": None, "outcome": "excluded",
                      "why": f"not available: {b.get('reason') or 'MARS lists it unavailable'}"}
                     for b in backends if not b.get("available")]
        if not present:
            raise RuntimeNotPresent(
                "MARS reports no available runtime"
                + ("" if backends else " (MARS could not be reached, or "
                   "lists no backends)"))
        requires = tuple(requires or ())
        if requires:
            judged = {b["id"]: self.eligibility(b["id"], requires) for b in present}
            inputs["eligibility"] = judged
            # WHAT KEEPS THE WORK OFF A RUNTIME: a requirement it is known to
            # lack (with MARS's evidence), or one nobody has established that
            # work may not be tried without (`TRIABLE`).
            blocked = {k: [n for n, r in rs.items() if self._blocks(n, r["verdict"])]
                       for k, rs in judged.items()}
            possible = [b for b in present if not blocked[b["id"]]]
            if not possible:
                raise Unsupported(
                    ", ".join(b["id"] for b in present), "execution_select",
                    "no available runtime can be given this work: "
                    + "; ".join(f"{k}: " + "; ".join(
                        rs[n]["evidence"] for n in sorted(blocked[k]))
                        for k, rs in sorted(judged.items())))
            # Which of them are CONFIRMED for every requirement, kept for the
            # choice below: preferred only among runtimes that still have
            # capacity and, for a review, are not the author's (found by
            # independent review: preferring them first refused browser work
            # whenever the one confirmed runtime was out of quota, and turned
            # reviews into self-reviews).
            confirmed_ids = {b["id"] for b in possible
                             if all(r["verdict"] == "supported"
                                    for r in judged[b["id"]].values())}
            unconfirmed = {b["id"]: sorted(n for n, r in judged[b["id"]].items()
                                           if r["verdict"] == "unknown")
                           for b in possible if b["id"] not in confirmed_ids}
            out_blocked = {k: v for k, v in blocked.items() if v}
            if out_blocked:
                because.append("cannot be given this work: "
                               + "; ".join(f"{k} ({', '.join(v)})"
                                           for k, v in sorted(out_blocked.items())))
                unlisted += [{"runtime": k, "model": None, "outcome": "excluded",
                              "why": f"capability gate: lacks or is not known to "
                                     f"have {', '.join(v)}"}
                             for k, v in sorted(out_blocked.items())]
            present = possible
            dims.append("required_capabilities")
        # TUPLES ANYWHERE THIS WORK COULD GO, asked before a named model narrows
        # the field: whether a fixed binding can be filled is a different
        # question from whether automatic routing has anything to read.
        # SUITABILITY ANYWHERE: some model on some eligible runtime that a
        # standing statement speaks of (the legacy table included), or, for
        # exploratory work, a model to explore. With none, nothing can be
        # judged and the runtime's own defaults are used, as before.
        eligible_all = list(present)
        active = bool(tier) and any(
            self._informed(b, need_, statements, explore) for b in present
            if b["id"] not in self.NAMED_ONLY)
        # CRITICAL AND AUTHORITY-SENSITIVE WORK IS NEVER RUN AUTOMATICALLY ON A
        # MODEL WHOSE SUITABILITY IS NOT ESTABLISHED (owner). Naming a runtime
        # or a model still runs it exactly as named.
        forced = [x for x in (need_ or {}).get("sources") or ()
                  if x in ("review", "authority_sensitive")]
        forced_auto = bool(forced) and not runtime and not model
        # REFUSED ONLY WHERE THERE IS SOMETHING TO JUDGE (review, round 2):
        # a runtime lists models and nothing is established for any. Where no
        # eligible runtime lists any model at all (an older MARS, a backend
        # with no catalogue or tags), nothing can be judged, and the runtime's
        # own default runs as the serving release ran it -- tiers not applied,
        # said, and the author's runtime still avoided.
        offers_models = bool(need_) and forced_auto and not active and any(
            r["model"] for b in present if b["id"] not in self.NAMED_ONLY
            for r in self._judged(b, need_, statements))
        if forced_auto and not active and offers_models:
            raise Unsupported(
                ", ".join(b["id"] for b in present), "execution_select",
                _forced_words(forced, "no standing suitability statement "
                                      "speaks of any model a capability-"
                                      "eligible runtime offers"))
        if tier and not active:
            route["tier_unfulfilled"] = "no_catalogue_metadata"
            route["tier_unfulfilled_because"] = (
                "no standing suitability statement speaks of any model a "
                "capability-eligible runtime offers, so the runtime's own "
                "defaults are used")
            because.append(f"tier {tier} not applied: "
                           + route["tier_unfulfilled_because"])
            dims.append("tier_no_metadata")
        if model and not runtime:
            offered = [b for b in present if model in self._models_of(b)]
            if not offered:
                raise Unsupported(
                    ", ".join(b["id"] for b in present), "execution_select",
                    f"model {model!r} was requested explicitly and no eligible "
                    f"runtime's catalogue offers it; refusing rather than "
                    f"running a different model")
            because.append(f"model {model!r} is offered by "
                           f"{[b['id'] for b in offered]}")
            dims.append("requested_model_placement")
            present = offered
        excluded: tuple[str, ...] = ()
        # ONE CAPACITY ANSWER FOR THE WHOLE DECISION, refreshed here only.
        t1 = time.perf_counter()
        report, why_none = self._capacity_answer(CAPACITY_WAIT_S, prefer_held=True)
        spent["capacity_ms"] = round((time.perf_counter() - t1) * 1000, 1)
        inputs["timing"] = spent
        now = time.time()
        # HOW OLD WHAT SELECTION DECIDED ON WAS: MARS's own `ageSeconds` per
        # runtime (None: pending or not said) and how long Mentis has held it.
        with self._lock:
            held_at = self._capacity[0] if self._capacity else None
        inputs["capacity_age"] = {
            "held_s": (round(time.monotonic() - held_at, 1)
                       if held_at is not None else None),
            "mars_age_s": {k: v.get("ageSeconds") for k, v in report.items()
                           if isinstance(v, dict)},
            "pending": sorted(k for k, v in report.items()
                              if isinstance(v, dict) and v.get("pending") is True)}
        inputs["holds"] = {k: dict(v) for k, v in (holds or {}).items()
                           if isinstance(v, dict)}
        if runtime:
            chosen = next((b for b in present if b["id"] == runtime), None)
            if chosen is None:
                known = self._backend(runtime)
                if known is not None and known.get("available"):
                    raise Unsupported(
                        runtime, "execution_select",
                        "it is available but cannot be given this work: "
                        + ", ".join(f"{n} ({r['evidence']})"
                                    for n, r in sorted(self.eligibility(
                                        runtime, requires).items())
                                    if self._blocks(n, r["verdict"])))
                raise RuntimeNotPresent(
                    f"{runtime} is not available: "
                    + ((known or {}).get("reason") or
                       ("MARS lists it unavailable" if known else
                        "MARS does not list it")))
            because.append(f"runtime {runtime} was requested explicitly")
            if routing.effort_conflicts(chosen, model, effort):
                raise Unsupported(
                    runtime, "execution_select",
                    _conflict_words(runtime, model, effort)
                    + "; refused, and nothing was substituted")
            if requires:
                unsure = sorted(n for n, r in self.eligibility(
                    runtime, requires).items() if r["verdict"] == "unknown")
                if unsure:
                    said = (f"{runtime} was named; whether it has {unsure} is "
                            f"NOT established (MARS reports neither)")
                    because.append(said)
                    inputs["unconfirmed"] = {runtime: unsure}
                    inputs.setdefault("disclosed", []).append(said)
                    dims.append("unconfirmed_capabilities")
            if active:
                got, rows, judged = self._candidate_on(
                    chosen, need_, model, effort, report, why_none, holds, now,
                    statements, explore)
                route["considered"] = rows
                listed[runtime] = judged
                if got:
                    picked_row = got["row"]
                    filled_model = None if model else got["model"]
                    filled_effort = None if effort else got["effort"]
                    route["selected_tier"] = got["tier"]
                    because.append(
                        f"tier {tier} filled inside {runtime}: "
                        f"{got['model']} ({got['tier']}) at {got['effort']}")
                    dims.append("tier_within_binding")
                self._unfulfilled_within(route, got, tier, effort, because,
                                         f"runtime {runtime}")
                if got is None and not model:
                    row = self._fallback_for(chosen, judged)
                    if row is not None:
                        picked_row = row
                        filled_model = row["model"]
                        filled_effort = None if effort else row.get("send_effort")
                        # NOT EXPLORATORY WORK: an unverified attempt, said so
                        # (live check, round 2).
                        row["attempt"] = "unverified"
                        row["selected_why"] = (
                            f"unverified attempt: runtime {runtime} was named "
                            f"and kept; it offers no model with established "
                            f"suitability for this need, and this one's "
                            f"suitability is not established")
                        route["attempt"] = "unverified"
                        said = (f"runtime {runtime} was named and offers no "
                                f"established model for this need; "
                                + self._fallback_said(row, "named runtime")
                                + "; recorded as an unverified attempt")
                        because.append(said)
                        inputs.setdefault("disclosed", []).append(said)
            # SAID, NEVER ACTED ON: a named runtime is not substituted.
            view = self._view(self._reading(runtime, report, why_none),
                              model or filled_model, holds, now,
                              routing.default_model_of(chosen))
            inputs["capacity"] = {runtime: self._compact(view)}
            if view["state"] == "exhausted":
                said = f"{view['why']}; run as named, not substituted"
                because.append(said)
                inputs.setdefault("disclosed", []).append(said)
                dims.append("capacity_disclosed")
        else:
            # NAMED ONLY, BEFORE THE GATE: what is left is what the gate, a
            # review and continuity then judge, so none of them can land here.
            named_only = [b["id"] for b in present if b["id"] in self.NAMED_ONLY]
            if named_only:
                present = [b for b in present if b["id"] not in self.NAMED_ONLY]
                if not present:
                    raise RuntimeNotPresent(
                        f"of the available runtimes only {named_only} could "
                        f"take this work, and automatic selection does not use "
                        f"{named_only}: it runs only when named")
                because.append(f"{named_only} not considered: it runs only "
                               f"when named")
                unlisted += [{"runtime": k, "model": None, "outcome": "excluded",
                              "why": "named-only: automatic selection does not "
                                     "use it; it runs only when named"}
                             for k in named_only]
                inputs["named_only"] = named_only
                dims.append("named_only")
            # A CONFLICT DIES AT LAUNCH, SO IT IS NOT A CANDIDATE: dropped before
            # the gate, a review or continuity can land on it.
            clashing = [b["id"] for b in present
                        if routing.effort_conflicts(b, model, effort)]
            if clashing:
                said = _conflict_words(", ".join(clashing), model, effort)
                present = [b for b in present if b["id"] not in clashing]
                if not present:
                    raise Unsupported(
                        ", ".join(clashing), "execution_select",
                        said + "; nothing else can take this work, so it is "
                               "refused, and nothing was substituted")
                said += "; not considered"
                unlisted += [{"runtime": k, "model": model, "outcome": "excluded",
                              "why": "the named model and effort conflict on "
                                     "it (they would fail at launch)"}
                             for k in clashing]
                because.append(said)
                inputs.setdefault("disclosed", []).append(said)
                dims.append("effort_conflict")
            # THE TUPLE EACH RUNTIME WOULD RUN, BEFORE ANYTHING IS JUDGED ON IT:
            # a held model yields to its sibling, so holds are asked per tuple.
            routes: dict = {}
            if active:
                for b in present:
                    got, rows, judged = self._candidate_on(
                        b, need_, model, effort, report, why_none, holds, now,
                        statements, explore)
                    route["considered"].extend(rows)
                    listed[b["id"]] = judged
                    if got:
                        routes[b["id"]] = got
                if routes:
                    # NOT DROPPED IN SILENCE: a runtime with nothing suitable
                    # for this need is said, with why, and its candidates are
                    # recorded (`selection.candidates`).
                    unsuited = [b["id"] for b in present if b["id"] not in routes]
                    if unsuited:
                        because.append(
                            "no suitable model for this need on "
                            + "; ".join(f"{k} ({_sel.unsuited_words(listed[k])})"
                                        for k in unsuited))
                        inputs["unsuited"] = unsuited
                    present = [b for b in present if b["id"] in routes]
                    dims.append("tier_tuples")
                    if any(g.get("exploratory") for g in routes.values()):
                        because.append(
                            "exploratory work with a stated done_when: a model "
                            "whose suitability is not established is preferred "
                            "where one can take it (owner, D2)")
                        dims.append("exploratory")
                elif forced_auto:
                    raise Unsupported(
                        ", ".join(b["id"] for b in present), "execution_select",
                        _forced_words(forced, "no candidate whose suitability is "
                                              "established survives: "
                                      + _considered_words(route["considered"],
                                                          present)))
                elif model or effort:
                    self._unfulfilled_within(
                        route, None, tier, effort, because,
                        "the named " + ("model" if model else "effort"))
                elif ("default" in route["tier_sources"]
                      or (need_ or {}).get("soft")
                      or ((need_ or {}).get("level") == "light"
                          and not (need_ or {}).get("open"))):
                    # NOBODY ASKED FOR THIS TIER, so missing it refuses nothing:
                    # the work still goes wherever it could go without one. LIGHT
                    # WORK TOO (contract section 4 (b)): with nothing established
                    # left, the runtime's own default -- a model whose
                    # suitability is not established -- takes it, disclosed.
                    soft = bool("default" in route["tier_sources"]
                                or (need_ or {}).get("soft"))
                    word = "soft" if soft else "light"
                    # AN EXPLICIT CANDIDATE, NOT THE RUNTIME'S DEFAULT: an
                    # eligible model whose suitability is not established --
                    # never one the owner states insufficient, MARS saw
                    # refused, short of the effort floor, or held/exhausted on
                    # its own window -- least sufficient, then MARS's order.
                    # Only a backend offering no model at all keeps its default.
                    for b in present:
                        row = self._fallback_row(listed.get(b["id"]) or ())
                        if row is not None:
                            routes[b["id"]] = {**_sel.route_of(row),
                                               "fallback": word}
                            routes[b["id"]].pop("exploratory", None)
                            row["selected_why"] = (
                                f"suitability not established (fallback for "
                                f"{word} work)")
                    bare = [b for b in present
                            if not any(r["model"] for r in listed.get(b["id"]) or ())]
                    if routes:
                        present = [b for b in present if b["id"] in routes]
                    elif bare:
                        present = bare
                    else:
                        raise Unsupported(
                            ", ".join(b["id"] for b in present), "execution_select",
                            f"no adequate model and effort for the {word} need "
                            f"(tier {tier}) survives, and no model whose "
                            f"suitability is not established can take it either "
                            f"(each is insufficient by the owner's statement, "
                            f"refused, short of the effort floor, or held or "
                            f"exhausted): "
                            + _considered_words(route["considered"], present))
                    why = (f"no adequate model and effort for the "
                           f"{'default tier' if soft else 'light need, tier'} "
                           f"{tier} survives: "
                           + _considered_words(route["considered"], present)
                           + ("; a model whose suitability is not established "
                              f"is used (fallback for {word} work): "
                              + ", ".join(f"{k} {g['model']}"
                                          for k, g in routes.items())
                              if routes else
                              "; the runtime's own defaults are used, as the "
                              "runtime offers no model to choose"))
                    if routes or not soft:
                        inputs.setdefault("disclosed", []).append(why)
                    route["tier_unfulfilled"] = "no_adequate_tuple"
                    route["tier_unfulfilled_because"] = why
                    because.append(why)
                    dims.append("tier_default_yielded")
                else:
                    # DEMANDING, NONCRITICAL WORK WITH NOTHING ESTABLISHED LEFT
                    # (owner, round 2; replaces interpretation I8): an explicit
                    # discovered model, sent as an UNVERIFIED ATTEMPT -- never
                    # one a statement speaks of, refused, exhausted, held or
                    # tools-unsupported -- where the required capabilities are
                    # confirmed. Otherwise refused, as before.
                    tried = self._unverified_routes(
                        present, listed, requires,
                        confirmed_ids if requires else None)
                    if not tried:
                        raise Unsupported(
                            ", ".join(b["id"] for b in present), "execution_select",
                            f"no adequate model and effort for tier {tier} "
                            f"(at least {routing.TARGET_EFFORT[tier]}) survives: "
                            + _considered_words(route["considered"], present)
                            + "; no discovered model nothing is established for "
                              "could be tried either (none usable, or the "
                              "required capabilities are not confirmed); the "
                              "tier is not lowered, and a coordinator may "
                              "authorize a new execution")
                    routes.update(tried)
                    present = [b for b in present if b["id"] in routes]
                    why = (f"no model with established suitability for this "
                           f"need (tier {tier}) is available: "
                           + _considered_words(route["considered"], present)
                           + "; an UNVERIFIED ATTEMPT is made on "
                           + ", ".join(f"{k} {g['model']}" for k, g in
                                       tried.items())
                           + ", whose suitability for this need is not "
                             "established")
                    inputs.setdefault("disclosed", []).append(why)
                    route["tier_unfulfilled"] = "no_adequate_tuple"
                    route["tier_unfulfilled_because"] = why
                    route["attempt"] = "unverified"
                    because.append(why)
                    dims.append("unverified_attempt")
            elif (need_ is not None and not model and not forced
                  and _demanding(need_, route)):
                # NOTHING STANDS ANYWHERE AND THE WORK IS DEMANDING (owner,
                # round 2; replaces I8): every model each runtime lists is
                # judged ON ITS OWN -- usability and its own window, so a held
                # default never exhausts a runtime whose sibling is usable --
                # and an explicit discovered one is attempted, unverified. Only
                # a runtime that lists no model at all keeps its own default;
                # otherwise, with nothing usable, it is refused, never run on
                # an excluded model or an implicit default.
                for b in present:
                    _, _, rows = self._candidate_on(
                        b, need_, None, effort, report, why_none, holds, now,
                        statements)
                    listed[b["id"]] = [r for r in rows if r["model"] is not None]
                tried = self._unverified_routes(
                    present, listed, requires,
                    confirmed_ids if requires else None)
                bare = [b for b in present if not listed.get(b["id"])]
                if tried:
                    routes.update(tried)
                    present = [b for b in present if b["id"] in routes]
                    why = ("nothing stands for any model an eligible runtime "
                           "offers; an UNVERIFIED ATTEMPT is made on "
                           + ", ".join(f"{k} {g['model']}"
                                       for k, g in tried.items())
                           + ", sent explicitly, whose suitability for this "
                             "need is not established")
                    inputs.setdefault("disclosed", []).append(why)
                    route["attempt"] = "unverified"
                    because.append(why)
                    dims.append("unverified_attempt")
                elif bare:
                    present = bare
                    because.append(
                        f"{[b['id'] for b in bare]} list no model to choose, "
                        f"so the runtime's own default is used")
                else:
                    raise Unsupported(
                        ", ".join(b["id"] for b in present), "execution_select",
                        f"nothing stands for any model an eligible runtime "
                        f"offers, and no discovered model can be tried for "
                        f"this {need_['level']}"
                        f"{' open' if need_.get('open') else ''} work (tier "
                        f"{tier}): "
                        + _unusable_words(present, listed,
                                          confirmed_ids if requires else None)
                        + "; it is not run on an excluded model or an "
                          "implicit runtime default. Name a runtime and model, "
                          "or a coordinator may authorize a new execution")
            # EXHAUSTION FIRST, BEFORE REVIEW AVOIDANCE (Mark IV's order): a
            # review whose only unexhausted runtime is the author's runs
            # there, saying independence was not achievable.
            views = {b["id"]: self._view(self._reading(b["id"], report,
                                                       why_none),
                                         routes[b["id"]]["model"]
                                         if b["id"] in routes else model,
                                         holds, now,
                                         routing.default_model_of(b))
                     for b in present}
            inputs["capacity"] = {k: self._compact(v) for k, v in views.items()}
            because.append("capacity, each by its own report and the quota "
                           "holds: " + "; ".join(v["why"] for v in views.values()))
            dims.append("capacity_gate")
            open_ = [b for b in present if views[b["id"]]["state"] != "exhausted"]
            out = [b["id"] for b in present if views[b["id"]]["state"] == "exhausted"]
            if not open_ and not model:
                raise RuntimeNotPresent(_all_exhausted(views, now))
            if not open_:
                # A NAMED MODEL IS NOT SUBSTITUTED AND NOT REFUSED FOR CAPACITY:
                # every runtime offering it is held or exhausted, so the best
                # of them runs it, and that is said.
                said = (f"model {model!r} was named and every runtime offering "
                        f"it is held or exhausted: "
                        + "; ".join(v["why"] for v in views.values())
                        + "; run as named, not substituted")
                because.append(said)
                inputs.setdefault("disclosed", []).append(said)
                dims.append("capacity_disclosed")
                open_, out = list(present), []
            if out:
                because.append(f"excluded as exhausted: {out}")
            if avoid:
                others = [b for b in open_ if b["id"] != avoid]
                if others:
                    because.append(
                        f"review: the reviewed work ran on {avoid}; it is "
                        f"avoided so the review runs on a different runtime")
                    out = out + [avoid]
                    open_ = others
                    passed_over[avoid] = ("review independence: the reviewed "
                                          "work ran on this runtime")
                else:
                    because.append(
                        f"review: the reviewed work ran on {avoid} and no "
                        f"other runtime is available and unexhausted"
                        + (f" ({named_only} run only when named)"
                           if named_only else "")
                        + "; independence by runtime was not achievable")
                    inputs.setdefault("disclosed", []).append(
                        f"this review runs on {avoid}, the runtime the reviewed "
                        f"work ran on: nothing else could take it, so it is not "
                        f"independent by runtime")
                dims.append("review_independence")
            excluded = tuple(dict.fromkeys(named_only + out))
            # CONFIRMED BEFORE UNCONFIRMED, among what is left: a runtime known
            # to have every requirement is preferred to one nobody has
            # established it for; with none left, the work goes where it is not
            # known to fail and the record says so.
            if requires:
                sure = [b for b in open_ if b["id"] in confirmed_ids]
                if sure:
                    if len(sure) < len(open_):
                        because.append(
                            f"required {list(requires)}: confirmed on "
                            f"{[b['id'] for b in sure]}, preferred over "
                            f"{sorted(b['id'] for b in open_ if b not in sure)}, "
                            f"where it is not established")
                    for b in open_:
                        if b not in sure:
                            passed_over[b["id"]] = (
                                f"not confirmed for {list(requires)}; a "
                                f"runtime confirmed for them was preferred")
                    open_ = sure
                else:
                    left = {b["id"]: unconfirmed.get(b["id"], []) for b in open_}
                    said = (f"no runtime left to choose from is known to have "
                            f"{list(requires)}; chosen among {sorted(left)}, so "
                            f"whether the chosen one can do it is NOT established")
                    because.append(said)
                    inputs["unconfirmed"] = left
                    inputs.setdefault("disclosed", []).append(said)
                    dims.append("unconfirmed_capabilities")
            # THE LEAST SUFFICIENT, AFTER EVERY GATE AND PREFERENCE ABOVE: an
            # efficient model for work it can do, not always the strongest.
            adequate_open = list(open_)
            if routes:
                least = min(_sel.rank(routes[b["id"]]["row"]) for b in open_)
                because.append(
                    f"tier {tier}: least sufficient of "
                    + ", ".join(f"{b['id']} {routes[b['id']]['model']} at "
                                f"{routes[b['id']]['row'].get('effort')}"
                                for b in open_))
                for b in open_:
                    if _sel.rank(routes[b["id"]]["row"]) != least:
                        passed_over[b["id"]] = (
                            "a less strong sufficient candidate elsewhere was "
                            "preferred (least sufficient first)")
                open_ = [b for b in open_
                         if _sel.rank(routes[b["id"]]["row"]) == least]
            inputs["candidates"] = [b["id"] for b in open_]
            continuing = next((b for b in open_ if b["id"] == prefer), None)
            # EXPIRING CAPACITY MAY FAVOUR A STRONGER SUITABLE MODEL (owner, D3),
            # only on the contract's conditions (`_stronger`); never for a named
            # model, never over continuity, never trading suitability for quota.
            stronger = (self._stronger(adequate_open, open_, routes, listed,
                                       backends, now)
                        if routes and not model and continuing is None
                        and not any(g.get("exploratory") or g.get("unverified")
                                    for g in routes.values())
                        else (None, None))
            if stronger[1]:
                because.append(stronger[1])
            if continuing is not None:
                chosen = continuing
                because.append(f"continuing on {chosen['id']}: the runtime this "
                               f"participant's handle here already runs on")
                dims.append("continuity")
            elif stronger[0] is not None:
                row = stronger[0]
                chosen = next(b for b in adequate_open if b["id"] == row["runtime"])
                routes[chosen["id"]] = _sel.route_of(row)
                dims.append("capacity_stronger")
            else:
                if prefer in named_only:
                    because.append(f"the handle here runs on {prefer}, which "
                                   f"runs only when named; not continued")
                elif prefer:
                    because.append(f"the handle here runs on {prefer}, which "
                                   f"cannot take this work now; not continued")
                # COMPARABLE RECORDED WORK MAY PASS OVER AN ELIGIBLE PLACE IT
                # SHOWS TO BE EVIDENTLY WORSE for work like this (owner,
                # 2026-12-03: operational selection within standing policy),
                # before capacity paces the rest. Only among what is already
                # eligible; too little evidence is no preference
                # (`evidence.prefer`). Never over continuity or D3.
                if evidence is not None and len(open_) > 1:
                    from mentis import evidence as _evidence
                    pref = _evidence.prefer(
                        [(b["id"], b["id"], (routes.get(b["id"]) or {}).get("model"))
                         for b in open_], evidence.get("tallies") or [])
                    # NO COMPARABLE ATTEMPT ON ANY PLACE: nothing was
                    # learned, and selection is recorded exactly as before.
                    consulted = any(v is not None for v in pref["places"].values())
                    if consulted:
                        inputs["evidence"] = {"basis": pref["basis"],
                                              "comparable": evidence.get("profile"),
                                              "places": pref["places"],
                                              "deferred": pref["deferred"]}
                        because.append(pref["said"])
                    if pref["deferred"]:
                        passed_over.update(pref["deferred"])
                        open_ = [b for b in open_ if b["id"] not in pref["deferred"]]
                        dims.append("comparable_evidence")
                chosen, account, ranking, tied, guarded = self._by_capacity(
                    open_, backends, views)
                inputs["ranking"] = ranking
                because.extend(account)
                dims.append("anti_starvation_guard" if guarded
                            else "capacity_expiry")
                if tied:
                    dims.append("least_recently_selected")
            if routes:
                got = routes[chosen["id"]]
                picked_row = got["row"]
                filled_model = None if model else got["model"]
                filled_effort = None if effort else got["effort"]
                route["selected_tier"] = got["tier"]
                self._unfulfilled_within(route, got, tier, effort, because,
                                         "the named effort")
        if need_ is not None and not active and not model and picked_row is None:
            # NOTHING IS INFORMED, so the runtime's own default runs, as before
            # -- unless it has none (MARS refuses a session with no model), in
            # which case an eligible model it offers is sent explicitly.
            _, _, rows = self._candidate_on(chosen, need_, None, effort, report,
                                            why_none, holds, now, statements)
            listed[chosen["id"]] = [r for r in rows if r["model"] is not None]
            # DEMANDING WORK, NOTHING STANDING ANYWHERE (owner, round 2;
            # replaces I8): an explicit discovered model as an unverified
            # attempt, not the runtime's default run in silence. Only when
            # selection chose the runtime, and its capabilities are confirmed.
            # A NAMED RUNTIME, demanding work: the runtime was chosen, the model
            # was not -- an explicit discovered model, unverified, as above
            # (capacity disclosed, not refused, as for any named runtime).
            # Automatic selection decided this before the capacity gate.
            demanding_here = bool(runtime) and _demanding(need_, route)
            tried = (self._unverified_routes([chosen], listed, requires, None,
                                             capacity=False)
                     if demanding_here else {})
            if demanding_here and not tried and listed[chosen["id"]]:
                raise Unsupported(
                    runtime, "execution_select",
                    f"runtime {runtime} was named and nothing stands for any "
                    f"model it offers; none can be tried for this demanding "
                    f"work (tier {tier}): "
                    + _unusable_words([chosen], listed, None)
                    + "; it is not run on an excluded model or an implicit "
                      "default. Name the model too")
            if tried:
                row = tried[chosen["id"]]["row"]
                picked_row = row
                filled_model = row["model"]
                filled_effort = None if effort else row.get("send_effort")
                said = (f"no model with established suitability for this need "
                        f"(tier {tier}) is available on the named runtime; an "
                        f"UNVERIFIED ATTEMPT is made on {chosen['id']} "
                        f"{row['model']}, sent explicitly, whose suitability "
                        f"for this need is not established")
                because.append(said)
                inputs.setdefault("disclosed", []).append(said)
                route["attempt"] = "unverified"
                dims.append("unverified_attempt")
                row = None
            else:
                row = self._fallback_for(chosen, rows)
            if row is not None:
                picked_row = row
                filled_model = row["model"]
                filled_effort = None if effort else row.get("send_effort")
                row["selected_why"] = (
                    f"unverified attempt: no model with established "
                    f"suitability for this need is available on "
                    f"{chosen['id']}, and its own default cannot be used (it "
                    f"names none, or the owner states it insufficient); this "
                    f"one's suitability is not established")
                said = (f"{chosen['id']} names no default model; "
                        + self._fallback_said(row, "work with nothing established")
                        + "; recorded as an unverified attempt")
                because.append(said)
                inputs.setdefault("disclosed", []).append(said)
        for b in (present if not runtime else ()):
            if b["id"] != chosen["id"]:
                passed_over.setdefault(
                    b["id"], f"{chosen['id']} was chosen over it by "
                             f"continuity, capacity ranking, rotation or "
                             f"catalogue order (see because)")
        inputs["eligible"] = [b["id"] for b in present]
        inputs["excluded"] = list(excluded)
        dims.append("runtime_presence")
        with self._lock:
            self._selections += 1
            self._last_selected[chosen["id"]] = self._selections
        req_effort = effort or filled_effort
        running = model or filled_model
        if effort:
            because.append(f"effort {effort!r} was requested explicitly")
            dims.append("requested_effort")
            support = _effort_support(chosen, running, effort)
            inputs["effort_support"] = support
            if support != "supported":
                said = (f"effort {effort!r} is {support} on {chosen['id']}"
                        + (f" for {running}" if running else "")
                        + "; passed exactly as named")
                because.append(said)
                inputs.setdefault("disclosed", []).append(said)
        elif filled_effort:
            because.append(f"effort {filled_effort!r} from tier {tier}")
            dims.append("tier_effort")
        else:
            # DIFFICULTY DOES NOT SET EFFORT unless that is turned on. MARS now
            # lists ACP agents' efforts, so this Mark IV rule would start
            # running ordinary work at `medium` instead of each runtime's own
            # default -- a change the owner has not decided (2026-10-27).
            word = {"trivial": "low", "ordinary": "medium",
                    "hard": "high"}.get(difficulty, "medium")
            if (_EFFORT_FROM_DIFFICULTY
                    and word in {str(e) for e in chosen.get("efforts") or ()}
                    and not routing.effort_conflicts(chosen, running, word)):
                req_effort = word
                because.append(f"effort {word!r} from difficulty {difficulty!r}"
                               f" using {chosen['id']}'s own effort vocabulary")
                dims.append("difficulty")
        if model:
            because.append(f"model {model!r} was requested explicitly")
            dims.append("requested_model")
            refused = self._refused_words(chosen, model)
            if refused:
                # A NAMED MODEL IS NEVER SUBSTITUTED: what MARS saw is said, and
                # the model is sent as named.
                said = f"{refused}; run exactly as named, not substituted"
                because.append(said)
                inputs.setdefault("disclosed", []).append(said)
            if any(c.get("tools") == "unsupported" for c in _sel.candidates_of(chosen)
                   if c["model"] == model or model in c.get("aliases", ())):
                said = (f"MARS reports model {model!r} cannot use tools; "
                        "run exactly as named, not substituted")
                because.append(said)
                inputs.setdefault("disclosed", []).append(said)
            if runtime and model not in self._models_of(chosen):
                said = (f"model {model!r} is not in {runtime}'s catalogue; run "
                        f"exactly as named")
                because.append(said)
                inputs.setdefault("disclosed", []).append(said)
        elif filled_model:
            because.append(f"model {filled_model!r} from tier {tier}")
            dims.append("tier_model")
        else:
            because.append("no model chosen: the runtime's own default is used")
        # WHAT WILL RUN, AS FAR AS IS KNOWN BEFORE IT DOES: read back by the
        # quota holds and by handle reuse.
        inputs["effective_model"] = running or routing.default_model_of(chosen)
        if picked_row is not None and picked_row.get("effort_floor_unverified") \
                and not effort:
            # NOTHING SAYS WHICH EFFORTS THIS MODEL TAKES: none is sent, so the
            # runtime's own default applies, and that is said.
            route["effort_floor_unverified"] = True
            because.append(
                f"effort not sent: which efforts {picked_row['model']} takes is "
                f"not known, so the floor {_req.effort_floor(need_['level'])} "
                f"is not verified (effort_floor_unverified)")
        if need_ is not None and not active:
            # NOTHING STANDS FOR ANY MODEL HERE, so the runtime's own default
            # runs, as before -- and every model offered is still recorded,
            # deferred with why, so a newly listed one is never dropped in
            # silence.
            for b in eligible_all:
                if b["id"] not in listed:
                    listed[b["id"]] = [r for r in self._judged(b, need_, statements)
                                       if r["model"] is not None]
        if (picked_row is not None and picked_row.get("verdict") != "established"
                and not (explore and not picked_row.get("selected_why"))):
            # EVERY MODEL WHOSE SUITABILITY IS NOT ESTABLISHED, CHOSEN FOR WORK
            # THAT IS NOT EXPLORATORY, IS AN UNVERIFIED ATTEMPT (live check,
            # round 2): recorded so, never in the exploratory (D2) words. Only
            # the exploratory pick itself carries no `selected_why`.
            picked_row["attempt"] = "unverified"
            if not picked_row.get("selected_why"):
                picked_row["selected_why"] = self.UNVERIFIED_WHY
            route["attempt"] = "unverified"
        if need_ is not None:
            inputs["selection"] = {
                "need": {k: need_[k] for k in ("level", "open", "soft", "sources")
                         if k in need_},
                **({"exploratory": True} if explore else {}),
                **({"attempt": "unverified"}
                   if route.get("attempt") == "unverified" else {}),
                "candidates": _sel.account(listed, unlisted, picked_row,
                                           chosen["id"], route,
                                           passed_over=passed_over)}
            because.append(_sel.summary(inputs["selection"]["candidates"]))
            if (runtime or model or effort) and active:
                rec = self._recommend(
                    eligible_all, need_, statements, report, why_none, holds,
                    now, chosen=chosen["id"], model=running, effort=req_effort,
                    named={"runtime": runtime, "model": model, "effort": effort})
                if rec:
                    inputs["selection"]["recommendation"] = rec
                    because.append(rec["why"])
        inputs["routing"] = route
        spent["total_ms"] = round((time.perf_counter() - t0) * 1000, 1)
        return Selection(runtime=chosen["id"], model=running,
                         requested_effort=req_effort, because=tuple(because),
                         dimensions_used=tuple(dims), excluded=excluded,
                         inputs=inputs)

    #: What the record says of an unverified attempt (owner, round 2).
    UNVERIFIED_WHY = ("unverified attempt: no model with established "
                      "suitability for this need was available, and this "
                      "one's suitability is not established")

    def _unverified_routes(self, present, listed, requires, confirmed, *,
                           capacity=True) -> dict:
        """{runtime: route} for an UNVERIFIED ATTEMPT on each runtime in
        `present` that can take one (owner, round 2; replaces I8): demanding,
        noncritical work with no established model available anywhere
        eligible. Only where every required capability is CONFIRMED
        (`confirmed`, None when nothing is required). The model is explicit:
        the runtime's own reported default where it is a candidate, else the
        first in MARS's order -- a model MARS's catalogue lists (discovered)
        and nothing stands for (no statement
        speaks of it at all), usable at the effort floor, not refused, not
        tools-unsupported, not held or exhausted on its own window. It is
        recorded `attempt: unverified`, its verdict `unknown`."""
        out = {}
        for b in present:
            if confirmed is not None and b["id"] not in confirmed:
                continue
            if b["id"] in self.NAMED_ONLY:
                continue
            # DISCOVERED: listed in MARS's `modelCatalogue`, not a value from
            # an older backend's bare `models` list (which holds aliases and
            # explicit-only selectors as well as models).
            rows = [r for r in listed.get(b["id"]) or ()
                    if r.get("verdict") == "unknown" and r.get("by") is None
                    and r.get("source") == "catalogue"
                    and r.get("model") and r.get("usable")
                    and (not capacity or r.get("capacity") != "exhausted")]
            if not rows:
                continue
            default = routing.default_model_of(b)
            rows.sort(key=lambda r: (0 if default and (
                r["model"] == default or default in (r.get("aliases") or ()))
                else 1, r["order"]))
            row = rows[0]
            row["attempt"] = "unverified"
            row["selected_why"] = self.UNVERIFIED_WHY + (
                " (the runtime's own default model, sent explicitly)"
                if default and (row["model"] == default
                                or default in (row.get("aliases") or ()))
                else " (the first usable model in MARS's order)")
            got = {**_sel.route_of(row), "unverified": True}
            got.pop("exploratory", None)
            out[b["id"]] = got
        return out

    @staticmethod
    def _fallback_row(rows):
        """The first eligible candidate whose suitability is not established:
        unknown (never insufficient), a model, usable at the effort floor or a
        named effort (refused models are not), not held or exhausted on its
        own window. `rows` are least sufficient first, then MARS's order."""
        return next((r for r in rows if r.get("verdict") == "unknown"
                     and r.get("model") and r.get("usable")
                     and r.get("capacity") != "exhausted"), None)

    def _fallback_for(self, b, rows):
        """`_fallback_row` for a backend whose own default cannot be relied on:
        it names none, or the owner states it insufficient. None where its
        default stands (today's behaviour) or nothing else fits."""
        default = routing.default_model_of(b)
        if default:
            row = next((r for r in rows if r.get("model") == default
                        or default in (r.get("aliases") or ())), None)
            if row is None or row.get("verdict") != "insufficient":
                return None
        return self._fallback_row(rows)

    @staticmethod
    def _fallback_said(row, what) -> str:
        return (f"{row['model']} is sent explicitly, whose suitability is not "
                f"established (fallback for {what})"
                + (", its effort floor unverified" if row.get(
                    "effort_floor_unverified") else ""))

    @staticmethod
    def _unfulfilled_within(route, got, tier, effort, because, fixed) -> None:
        """Say that a fixed binding could not meet the tier; it runs anyway.
        Either no tuple fits inside it, or the named effort is below the target."""
        if got and not (effort and routing.effort_short(effort, tier)):
            return
        why = (f"{fixed} has no adequate model and effort for tier {tier}, so "
               f"it runs with the rest left to the runtime" if not got else
               f"the named effort {effort!r} is below tier {tier}'s target "
               f"{routing.TARGET_EFFORT[tier]}, and it is kept as named")
        route["tier_unfulfilled"] = "fixed_binding"
        route["tier_unfulfilled_because"] = why
        because.append(why)

    def _judged(self, b, need, statements, model=None, effort=None) -> list:
        """Every candidate of this backend judged for `need`
        (`selection.judge`), least sufficient first. A named `model` narrows to
        it (by id or an alias MARS reports), kept exactly as named."""
        # MARS'S TIER TAGS ARE READ ONLY WHERE IT OFFERS NO CATALOGUE: the
        # rollback pair, as the legacy table it always was. With a catalogue,
        # what is suitable is the owner's standing alone (the legacy table
        # included), and a model nobody has spoken of is unknown, not dropped.
        stmts = list(statements) + (_sel.mars_tags(b, statements)
                                    if _sel.catalogue_of(b) is None else [])
        cands = _sel.candidates_of(b)
        if model:
            # KEPT EXACTLY AS NAMED, and judged as the model it selects: an
            # alias carries the id it resolves to among its aliases.
            cands = [{**c, "model": model,
                      "aliases": list(dict.fromkeys(
                          [c["model"], *c["aliases"]] if c["model"] != model
                          else c["aliases"]))}
                     for c in cands
                     if c["model"] == model or model in c["aliases"]]
        return _sel.order(b, [_sel.judge(b, c, need, stmts, effort=effort)
                              for c in cands])

    def _informed(self, b, need, statements, explore=False) -> bool:
        """Whether anything stands for a model this backend offers (any
        statement matches, whatever it says), or, for exploratory work, whether
        it lists a model to explore."""
        if not need:
            return False
        rows = self._judged(b, need, statements)
        return any(r["by"] is not None for r in rows) or (
            explore and any(r["model"] for r in rows))

    def _candidate_on(self, b, need, model, effort, report, why_none, holds,
                      now, statements, explore=False) -> tuple:
        """(the candidate this backend would run for `need` as a route
        `{"model", "tier", "effort", "row"}`, or None; the established ones
        considered, in the old `considered` shape; every candidate judged, with
        what capacity said of it).

        ESTABLISHED FIRST, least sufficient first. A model nobody named is
        passed over when it is held or exhausted; a named one is judged later.
        Exploratory work (D2) prefers a model whose suitability is unknown and
        not refused, where one can take it."""
        reading = self._reading(b["id"], report, why_none)
        default = routing.default_model_of(b)
        rows, considered = self._judged(b, need, statements, model, effort), []
        # THE WINDOW THAT SERVES EACH MODEL: the capacity reading's own
        # `model_groups`, and, for a model it does not place, the `quotaGroup`
        # MARS's catalogue gives it -- only where one is given.
        placed = dict(reading.model_groups)
        extra = tuple((r["model"], r["group"]) for r in rows
                      if r["model"] and r.get("group") and r["model"] not in placed)
        if extra:
            from dataclasses import replace as _replace
            reading = _replace(reading, model_groups=tuple(reading.model_groups)
                               + extra)
        for r in rows:
            view = self._view(reading, r["model"], holds, now,
                              default if r["model"] is None else None)
            r["capacity"], r["capacity_why"], r["_view"] = (
                view["state"], view["why"], view)
            if r["verdict"] == "established" and r["usable"]:
                considered.append({"runtime": b["id"], "model": r["model"],
                                   "tier": _sel.tier_of_row(r),
                                   "effort": r["send_effort"] or r["effort"],
                                   "capacity": view["state"], "why": view["why"]})

        def ok(r):
            return r["usable"] and (model or r["capacity"] != "exhausted")
        got = None
        if explore:
            # A MODEL NOTHING HAS BEEN SAID OF is what exploration is for; one
            # whose standing covers only less than this need comes after it.
            unknown = [r for r in rows if r["verdict"] == "unknown"
                       and r["model"] and ok(r)]
            got = next(iter(sorted(unknown, key=lambda r: r["by"] is not None)),
                       None)
        if got is None:
            got = next((r for r in rows if r["verdict"] == "established"
                        and ok(r)), None)
        return (_sel.route_of(got) if got else None), considered, rows

    def _stronger(self, adequate_open, least_open, routes, listed, backends,
                  now) -> tuple:
        """(a stronger established candidate expiring capacity favours, or None;
        why, or None) -- owner, D3.

        ONLY ON THE CONTRACT'S CONDITIONS: the least sufficient candidates'
        paces are all known; the stronger one's window pace is known, its budget
        left is at least `GUARD_SUBSTANTIAL`, and its pace (budget that would
        expire unused per hour to its reset, judged on the window that serves
        its model) exceeds every least sufficient candidate's. Among several,
        the fastest pace, then the less strong, then MARS's catalogue order.
        Otherwise the least sufficient wins, as it always has."""
        def pace(view):
            if not (view and view.get("state") == "available"
                    and _number(view.get("expires_at"))
                    and _number(view.get("budget_left"))):
                return None
            return view["budget_left"] / max((view["expires_at"] - now) / 3600.0,
                                             1.0 / 60)
        least = [routes[b["id"]]["row"] for b in least_open]
        paces = [pace(r.get("_view")) for r in least]
        if not least or None in paces:
            return None, None
        best_least = max(paces)
        floor = min(_sel.rank(r) for r in least)
        order = {b["id"]: n for n, b in enumerate(backends)}
        found = []
        for b in adequate_open:
            for r in listed.get(b["id"]) or ():
                if (r["verdict"] != "established" or not r["usable"]
                        or r.get("capacity") == "exhausted"
                        or not r.get("effort_verified")
                        or r["strength"] <= floor[1]):
                    continue
                p = pace(r.get("_view"))
                if p is None or r["_view"]["budget_left"] < GUARD_SUBSTANTIAL \
                        or p <= best_least:
                    continue
                found.append((-p, _sel.rank(r), order.get(b["id"], 0),
                              r["order"], r))
        if not found:
            return None, None
        found.sort(key=lambda x: x[:4])
        row = found[0][4]
        return row, (
            f"expiring capacity favours a stronger suitable model (owner, D3): "
            f"{row['runtime']} {row['model']} at {row['effort']} has "
            f"{row['_view']['budget_left']:.6g} of its window left (>= "
            f"{GUARD_SUBSTANTIAL}) and {-found[0][0] * 100:.2f}% of it per hour "
            f"would go unused, more than the least sufficient "
            f"({best_least * 100:.2f}% per hour)")

    def _recommend(self, eligible, need, statements, report, why_none, holds,
                   now, *, chosen, model, effort, named) -> dict | None:
        """What automatic selection would have chosen where a field was named,
        when it differs from what runs: the least sufficient established
        candidate that capacity allows, without the rotation (which changes
        state). Said, never acted on."""
        best = None
        for b in eligible:
            if b["id"] in self.NAMED_ONLY:
                continue
            got, _, _ = self._candidate_on(b, need, None, None, report,
                                           why_none, holds, now, statements)
            if got and (best is None
                        or _sel.rank(got["row"]) < _sel.rank(best["row"])):
                best = got
        if best is None:
            return None
        row = best["row"]
        differs = [f for f, v in (("runtime", row["runtime"]),
                                  ("model", row["model"]),
                                  ("effort", best["effort"]))
                   if named.get(f) and named[f] != v]
        if not differs:
            return None
        return {"runtime": row["runtime"], "model": row["model"],
                "effort": best["effort"], "verdict": row["verdict"],
                "by": row["by"], "statement": row["statement"],
                "differs": differs,
                "why": (f"recommendation, not acted on: for this need automatic "
                        f"selection would run {row['runtime']} {row['model']} at "
                        f"{best['effort'] or 'its default effort'}; the named "
                        f"{', '.join(differs)} is kept")}

    def _tier_declines(self, runtime, tier, requires, model, holds) -> str | None:
        """Why a preferred runtime has no usable tuple for this tier, or None:
        always None when no runtime advertises any, since then nothing is
        routed by tier at all. Capacity here is only what is already held."""
        backends = [b for b in self._backends() if b.get("available")
                    and b["id"] not in self.NAMED_ONLY
                    and self.eligible(b["id"], requires, model)]
        need = _req.need_of_tier(tier)
        statements = _sel.standing(None)
        if not any(self._informed(b, need, statements) for b in backends):
            return None
        rows = [r for r in self._judged(self._backend(runtime), need, statements,
                                        model)
                if r["verdict"] == "established" and r["usable"]]
        if any(self.capacity_view(runtime, r["model"], holds)["state"]
               != "exhausted" for r in rows):
            return None
        return (f"{runtime} has no available model and effort adequate for "
                f"tier {tier}")

    def execution_usable(self, runtime: str, requires=(),
                         model: str | None = None, holds=None,
                         tier: str | None = None) -> str | None:
        """None when `runtime` could take this work now, else why not:
        unlisted, unavailable, ineligible, exhausted by its own report or
        a quota hold (Mark IV `Foundation.usable`), or, given a `tier`, with no
        tuple adequate for it where tuples are advertised. What a PREFERENCE -- a
        Participant's declared default -- is judged by before it binds.
        Capacity here is only what is already held: this never asks MARS."""
        b = self._backend(runtime)
        if b is None:
            return f"{runtime} is not a runtime MARS lists"
        if not b.get("available"):
            return f"{runtime} is not available: {b.get('reason') or 'MARS gave no reason'}"
        requires = tuple(requires or ())
        if requires and not self.eligible(runtime, requires, model):
            unmet = [n for n, r in self.eligibility(runtime, requires, model).items()
                     if self._blocks(n, r["verdict"])]
            return f"{runtime} cannot be given work requiring {unmet}"
        # A PREFERENCE DOES NOT OUTRANK WHAT IS CONFIRMED: a default nobody has
        # established can do this work yields to an available runtime that is
        # confirmed for all of it, as automatic selection prefers it. With
        # nothing confirmed anywhere, the default binds.
        if requires:
            unsure = sorted(n for n, r in self.eligibility(
                runtime, requires, model).items() if r["verdict"] == "unknown")
            if unsure:
                # ...and that could take it now: one out of quota is no
                # alternative (found by independent review), and neither is one
                # automatic selection would not choose.
                sure = [x["id"] for x in self._backends()
                        if x["id"] != runtime and x.get("available")
                        and x["id"] not in self.NAMED_ONLY
                        and all(r["verdict"] == "supported" for r in
                                self.eligibility(x["id"], requires, model).values())
                        and self.capacity_view(x["id"], model, holds)["state"]
                        != "exhausted"]
                if sure:
                    return (f"whether {runtime} has {unsure} is not established, "
                            f"and {sure} are confirmed for it")
        view = self.capacity_view(runtime, model, holds)
        if view["state"] == "exhausted":
            return view["why"]
        # A PREFERENCE MUST ALSO BE ABLE TO DO THE WORK AT THE TIER IT NEEDS.
        return self._tier_declines(runtime, tier, requires, model, holds) if tier else None

    def execution_eligibility(self, runtime: str, requires,
                              model: str | None = None) -> dict:
        return self.eligibility(runtime, requires, model)

    def provider_of(self, runtime: str, model: str | None) -> str | None:
        """Who serves this model under that harness, as the catalogue says (never
        guessed from the slug here): `None` where the model is unknown, or the
        catalogue has no provider for it -- which is also what a runtime that only
        ever serves its own models looks like, correctly."""
        if not model:
            return None
        try:
            models = self.models_list(runtime)
        except (RuntimeNotPresent, Unsupported):
            return None
        return next((m.provider for m in models if m.slug == model), None)

    # -- agents -------------------------------------------------------------

    def _notes(self) -> list:
        """The continuity notes for the call running on this thread."""
        if not hasattr(self._thread, "notes"):
            self._thread.notes = []
        return self._thread.notes

    def summon_notes_here(self) -> list[str]:
        """What the summon on THIS thread decided, and why."""
        return list(self._notes())

    def known(self, instance_id: str) -> Instance | None:
        """The instance this process holds under that id, if any."""
        return self._live.get(instance_id)

    def agents_resolve(self, address: Address, *,
                       participant: str | None = None) -> dict:
        """What summoning this address would do, without doing it: the
        instances this process holds whose binding matches.

        WHEN THE CALLER KNOWS WHICH PARTICIPANT IT MEANS, THAT DECIDES: two
        Participants may share an alias, and the reference is the identity.
        """
        with self._lock:
            held = list(self._live.values())
        verified = [i for i in held
                    if (i.participant == participant if participant
                        else i.address.name == address.name)
                    and i.liveness in (Liveness.STARTING, Liveness.FINISHED)]
        exact = [i for i in verified
                 if i.participant == participant
                 and i.address.binding_key(i.participant)
                 == address.binding_key(participant)]
        return {
            "address": str(address),
            "binding_key": address.binding_key(participant),
            "live_same_name": [i.instance_id for i in verified],
            "live_same_binding": [i.instance_id for i in exact],
            "would_reuse": exact[0].instance_id if exact else None,
            "would_reuse_runtime": exact[0].runtime if exact else None,
            "dormant": [i.instance_id for i in exact
                        if i.liveness is Liveness.FINISHED],
            "note": ("a live instance under the same name but a different "
                     "binding is legitimate concurrency, not a duplicate"),
        }

    def agents_summon(
        self,
        address: Address,
        selection: Selection,
        *,
        workspace: str,
        deliver: str | None = None,
        reuse: bool = True,
        participant: str | None = None,
        requires=(),
        open_runs: dict[str, dict] | None = None,
    ) -> Instance:
        """Reuse a handle this process holds for the same binding, or make one.

        A HANDLE, NOT A SESSION. MARS opens a session per run, so continuing
        an instance continues its identity in the record -- the same
        execution id on every act -- and nothing about a provider session.
        The constraints that made reuse safe still apply: the runtime the
        selection chose (an excluded one is never brought back), the same
        model and effort as this selection, the requirements, and the
        workspace. A run takes its model and effort from the handle, so a
        handle holding anything else would run the wrong thing; two unset
        values are equal, and a model is compared as what would actually run.
        """
        corpus = require(self._corpus)
        self._thread.notes = []
        default = routing.default_model_of(self._backend(selection.runtime))
        if reuse:
            res = self.agents_resolve(address, participant=participant)
            for candidate in res["live_same_binding"]:
                with self._lock:
                    got = self._live.get(candidate)
                    if got is None or got.liveness not in (Liveness.STARTING,
                                                           Liveness.FINISHED):
                        self._notes().append(f"{candidate}: in use or gone, not claimed")
                        continue
                    why = None
                    if got.runtime != selection.runtime:
                        why = (f"runs on {got.runtime}, and this selection chose "
                               f"{selection.runtime}")
                    elif (got.requested_model or default) != (selection.model or default):
                        why = (f"holds model {got.requested_model!r}, and this "
                               f"selection chose {selection.model!r}")
                    elif got.requested_effort != selection.requested_effort:
                        why = (f"holds effort {got.requested_effort!r}, and this "
                               f"selection chose {selection.requested_effort!r}")
                    elif got.workspace != workspace:
                        why = f"working in {got.workspace!r}, not {workspace!r}"
                    elif requires and not self.eligible(got.runtime, requires,
                                                        got.requested_model):
                        why = (f"runs on {got.runtime}, which cannot be given "
                               f"work requiring {list(requires)}")
                    if why:
                        self._notes().append(f"{candidate}: {why}; not eligible "
                                             f"for this work")
                        continue
                    claimed = replace(got, liveness=Liveness.BUSY)
                    self._live[candidate] = claimed
                    _live_changed()
                self._notes().append("continued: the same execution handle; "
                                     "MARS opens a session for each run")
                return claimed
        inst = Instance(
            instance_id=str(uuid.uuid4()),
            address=address,
            participant=participant,
            runtime=selection.runtime,
            machine_id=self._machine,
            session_ref=None,
            requested_model=selection.model,
            actual_model=Observed.unknown("not invoked yet"),
            requested_effort=selection.requested_effort,
            actual_effort=Observed.unknown("not invoked yet"),
            liveness=Liveness.BUSY,
            started_at=time.time(),
            workspace=workspace,
            notes=(f"deliver={'yes' if deliver else 'no'}",),
        )
        with self._lock:
            self._live[inst.instance_id] = inst
        _live_changed()
        try:
            corpus.record_instance(inst)
        except Exception:
            with self._lock:
                self._live.pop(inst.instance_id, None)
            _live_changed()
            raise
        self._notes().append("started fresh")
        return inst

    # -- runs, as this process holds them -------------------------------------

    def agents_open_run(self, instance_id: str, run: str) -> None:
        """This process has recorded `run` as started on that handle."""
        with self._lock:
            self._runs[run] = {"run": run, "instance": instance_id,
                               "opened_at": time.time(),
                               "performing_since": None, "last_event": None,
                               "ended_at": None, "feed": RunFeed(),
                               "stop": None, "outcome": None,
                               "permissions": {}}
            self._run_of[instance_id] = run
            self._prune_runs()
        _live_changed()

    def agents_end_run(self, run: str) -> None:
        """This process no longer holds `run`, however it ended."""
        with self._lock:
            obs = self._runs.get(run)
            if obs is not None:
                obs["ended_at"] = obs.get("ended_at") or time.time()
                if self._run_of.get(obs["instance"]) == run:
                    self._run_of.pop(obs["instance"], None)
            self._prune_runs()
        _live_changed()

    #: How many ENDED run observations are kept.
    _ENDED_KEPT = 32

    def _prune_runs(self) -> None:
        ended = [r for r, o in self._runs.items() if o.get("ended_at")]
        for r in ended[:max(0, len(ended) - self._ENDED_KEPT)]:
            self._runs.pop(r, None)

    def agents_runs(self) -> dict[str, dict]:
        """What this process observes of each run it holds, by run, with
        whether MARS reports it running now (`Execution.running`)."""
        try:
            running = set(self.execution.running())
        except Exception:                                 # noqa: BLE001
            running = set()
        with self._lock:
            return {run: {**{k: v for k, v in o.items()
                             if k not in ("feed", "permissions")},
                          "permission": next(iter(dict(o.get("permissions") or {}).values()), None),
                          "permissions": list(dict(o.get("permissions") or {}).values()),
                          "activity": o["feed"].activity if o.get("feed") else None,
                          "activity_at": o["feed"].activity_at if o.get("feed") else None,
                          # the run's runtime-native workers, as its feed holds them
                          "workers": o["feed"].workers() if o.get("feed") else [],
                          "running": o["instance"] in running}
                    for run, o in self._runs.items()}

    #: The members of a held run `run_observations` copies, in the order
    #: `agents_runs` gives them. A member a run hasn't reached stays absent.
    _OBSERVED = ("run", "instance", "opened_at", "performing_since",
                 "last_event", "ended_at", "stop", "outcome",
                 "consent_applied", "tooling")

    def run_observations(self) -> dict[str, dict]:
        """`agents_runs`, as the rows a front's reads join (`run_observations`,
        `docs/rust/R4-R6-live-fields.md`): the same answer, holding one lock
        at a time. A front holding MARS (M1) builds these rows itself; this is
        Python's own, which the seam tests hold the front's to.

        MARS's `running()` is read first, under MARS's lock alone. The named
        members are then copied under the service's lock alone, with the
        waiting permissions copied by `dict(...)`, and the lock is let go
        before anything is encoded. Whoever changes a member copied here
        replaces it whole and never changes it in place, so what was copied
        can't move under the encoder. Nothing here reads the record or calls
        MARS beyond that one local set."""
        try:
            running = set(self.execution.running())
        except Exception:                                 # noqa: BLE001
            running = set()
        with self._lock:
            copied = []
            for run, o in self._runs.items():
                feed = o.get("feed")
                copied.append((run, {k: o[k] for k in self._OBSERVED if k in o},
                               dict(o.get("permissions") or {}),
                               feed.activity if feed else None,
                               feed.activity_at if feed else None))
        rows = {}
        for run, row, permissions, activity, activity_at in copied:
            waiting = list(permissions.values())
            rows[run] = {**row, "permission": next(iter(waiting), None),
                         "permissions": waiting, "activity": activity,
                         "activity_at": activity_at,
                         "running": row["instance"] in running}
        return rows

    def agents_run_feed(self, run: str, after: int = 0) -> dict | None:
        """What MARS has reported of one run held here, since `after`
        (`mentis.core.run_feed`). None when this process does not hold it."""
        with self._lock:
            obs = self._runs.get(run)
        if obs is None:
            return None
        try:
            running = obs["instance"] in set(self.execution.running())
        except Exception:                                 # noqa: BLE001
            running = False
        feed = obs.get("feed")
        events, seq, activity, activity_at = (feed.read(after) if feed
                                              else ([], after, None, None))
        waiting = list((obs.get("permissions") or {}).values())
        return {"run": run, "held_here": True, "running": running,
                "performing_since": obs.get("performing_since"),
                "ended_at": obs.get("ended_at"),
                "activity": activity, "activity_at": activity_at,
                "stop": obs.get("stop"), "outcome": obs.get("outcome"),
                "permission": waiting[0] if waiting else None,
                "permissions": waiting,
                "events": events, "next": seq}

    def live_now(self) -> list[tuple[str, str]]:
        """What this process holds, as (instance, liveness) pairs. Cheap."""
        with self._lock:
            return sorted((i, inst.liveness.value)
                          for i, inst in self._live.items())

    def run_marks(self) -> list[tuple]:
        """Something that changes whenever a held run's observation does, for
        the pulse to compare. Not a status."""
        with self._lock:
            return sorted((run, o.get("performing_since"),
                           (o.get("last_event") or {}).get("at"),
                           o.get("ended_at"), bool(o.get("stop")),
                           len(o.get("permissions") or ()),
                           o["feed"].activity if o.get("feed") else None)
                          for run, o in self._runs.items())

    def agents_halt_run(self, run: str, *, by: str, why: str) -> bool:
        """Ask MARS to cancel a run this process holds.

        STOPPING A SESSION IS NOT FINISHING THE WORK. MARS ends the turn
        (`cancelled`, or the session is killed when the agent does not stop
        within its grace); the run then ends as cancelled and whatever it was
        asked to do stays open in the record, to be addressed again."""
        # ONE DECISION POINT (found by review). Whether a run has BEGUN is
        # decided in `agents_perform` under this lock, where it also marks
        # `performing`. Read here under the same lock: a run that has not begun
        # is stopped by HOLDING the stop on it, which it reads at that point
        # and then sends nothing; a run that has begun is cancelled as any
        # running run is. No interleaving lets a run begin after its stop.
        with self._lock:
            obs = self._runs.get(run)
            if obs is None or obs.get("ended_at"):
                return False
            if not obs.get("performing"):
                obs["stop"] = obs.get("stop") or {"by": by, "why": why,
                                                  "at": time.time(),
                                                  "held": True}
                _live_changed()
                return True
        # A RUN THAT HAS BEGUN: cancelled where the execution can -- before its
        # prompt while it is still about to perform (`MarsExecution.precancel`),
        # or its session.
        precancel = getattr(self.execution, "precancel", None)
        asked = bool(precancel(obs["instance"]) if precancel is not None
                     else self.execution.cancel(obs["instance"]))
        if asked:
            with self._lock:
                obs["stop"] = obs.get("stop") or {"by": by, "why": why,
                                                  "at": time.time()}
            _live_changed()
        return asked

    def mcp_servers_for(self, instance_id: str, workspace: str | None) -> tuple:
        """The ONE MCP server a run is given: the Mentis bridge, under this
        run's grant, asking this server over `/api/worker` (`via`). Empty with
        no record attached: then a run has no Mentis surface, honestly."""
        token = self.authority.grant_of(instance_id)
        if not (self._record and token):
            return ()
        permits = self.authority.permits_for(instance_id)
        execution = run_identity(instance_id, token)
        rust = rust_bridge()
        if rust:
            # THE RUST BRIDGE (M3, `crates/mentis-mcp`): the same tools, the same door, the
            # same write keys and outbox, the same words -- byte for byte with the Python
            # bridge below (`crates/mentis-server/tests/mcp_bridge.rs`) -- and no Python
            # process per run. It decides nothing: `/api/worker` admits or refuses each call.
            args = ["--record", self._record, "--via", self._answers_at,
                    "--capability", token]
            if permits:
                args += ["--permits", ",".join(permits)]
            if workspace:
                args += ["--project", workspace]
            args += ["--execution", execution]
            return ({"name": "mentis", "command": rust, "args": args, "env": []},)
        from mentis.worker import boot_command
        return ({"name": "mentis", "command": sys.executable,
                 "args": ["-I", "-c", boot_command(
                     self._record, via=self._answers_at, capability=token,
                     permits=permits, project=workspace, execution=execution)],
                 "env": []},)

    def mcp_statement_for(self, instance_id: str) -> dict:
        """THE RUN'S MCP CONFIGURATION, STATED to MARS (O8,
        `execution.mcp_policy`): the Brain, server and execution its bridge is
        for, and the owner's policy for the runtime's user-level servers."""
        from mentis.execution.mcp_policy import statement
        return statement(brain=self._record, server=self._answers_at,
                         execution=instance_id)

    def agents_perform(self, instance_id: str, work: str, *,
                       deadline_s: int | None = ...,
                       run: str | None = None,
                       resume: dict | None = None,
                       continuation: str | None = None,
                       timing: dict | None = None,
                       begin_gate=None,
                       send_gate=None,
                       on_delivery=None,
                       on_acknowledged=None,
                       fit=None) -> WorkOutcome:
        """Run the work through MARS, then record what the instance became.

        The grant is minted as the run begins and revoked when it ends: it
        lasts as long as the work it authorises and no longer.

        SESSION CONTINUITY (WS-P): `resume` is the runtime session an earlier
        run of the same work left (`{"token"}`), and `continuation` what to
        send instead of `work` if MARS resumes it. `timing`, when given, is
        filled with `perform_called` (when the execution was asked). `fit`
        judges the payload actually sent against the model's window
        (`RunSpec.fit`).

        THE SEND BOUNDARY (`execution.send`) is two things the caller may
        ask for, and neither changes a run that asks for neither:

        - `send_gate` is entered by the execution at the send itself, with
          nothing but the hand-over after it, so what the caller checked when
          it decided to run -- that the work it accepted has not been edited
          since -- is still true of the bytes that go. `begin_gate` cannot do
          this: it answers before the connection, the session and the
          tooling. A refusal at the gate ends the run as a cancel does, with
          nothing sent.
        - `on_delivery` is told `sent` when the bytes are handed over and then
          exactly one of `supplied` (the runtime acknowledged THOSE bytes),
          `failed`, `unconfirmed`, `refused` or `prepared`. A run that never
          reached its boundary -- held by a stop, a boundary that never
          opened a session -- is `prepared` here, never `supplied`.
        """
        corpus = require(self._corpus)
        with self._lock:
            inst = self._live.get(instance_id)
            if inst is None:
                raise RuntimeNotPresent(f"instance {instance_id} is not live here")
            inst = replace(inst, liveness=Liveness.BUSY)
            self._live[instance_id] = inst
        _live_changed()
        if self._record:
            self.authority._grant(instance_id, self._record)
        obs = self._runs.get(run) if run else None
        if obs is not None:
            obs["performing_since"] = time.time()
        _live_changed()
        # A DEADLINE IS MARS's `hard_s` (MARS contract §3.4: `startup_s`, `idle_s`,
        # `hard_s`, `permission_s`, `cancel_grace_s`, `session_ttl_s`; any other key is
        # refused -32602). It was sent as `timeout_s`, which MARS refused, so every run
        # with a deadline failed to open (found by Builder M, round 2).
        limits = ({"hard_s": float(deadline_s)}
                  if isinstance(deadline_s, (int, float)) and deadline_s > 0 else {})
        consent = None
        if self.run_consent is not None and run:
            try:
                consent = self.run_consent(run, inst.workspace)
            except Exception:                             # noqa: BLE001
                consent = None      # consent is the client's to answer with; MARS is told nothing
        consent_options = {}
        if self.run_options is not None and run:
            try:
                consent_options = self.run_options(run, inst.workspace, inst.runtime) or {}
            except Exception:                             # noqa: BLE001
                consent_options = {}    # as above: nothing is allowed that was not read
        mcp_servers = self.mcp_servers_for(instance_id, inst.workspace)
        mcp = self.mcp_statement_for(instance_id)
        tooling = None
        if self.run_tooling is not None and run:
            try:
                tooling = self.run_tooling(run, inst,
                                           self.authority.delivered_for(instance_id),
                                           mcp_servers)
            except Exception:                             # noqa: BLE001
                tooling = None      # the run is told nothing it could rely on
        # WHAT THE CALLER IS TOLD OF ITS SEND, and what it was actually told:
        # the boundary lives in the execution, so the one terminal report a
        # caller is owed is finished here where the run ends (below).
        watch = _send.DeliveryWatch(on_delivery) if on_delivery is not None else None
        spec = RunSpec(run_id=instance_id, backend=inst.runtime,
                       workspace=inst.workspace or ".", prompt=work,
                       send_gate=send_gate, on_delivery=watch,
                       on_acknowledged=on_acknowledged,
                       mcp_servers=mcp_servers, mcp=mcp,
                       options={**{k: v for k, v in (
                           ("model", inst.requested_model),
                           ("effort", inst.requested_effort)) if v},
                           **consent_options},
                       limits=limits, consent=consent, tooling=tooling,
                       resume=dict(resume) if resume else None,
                       continuation=continuation if resume else None,
                       fit=fit,
                       on_open=_opened_into(obs))

        def on_event(ev: RunEvent) -> None:
            if obs is not None:
                obs["last_event"] = {"kind": ev.kind, "at": ev.at,
                                     "what": _event_words(ev)}
                if obs.get("feed") is not None:
                    obs["feed"].add(ev.kind, ev.data, ev.at)
            # WHAT A RUN UNDER COMPILED RULES DID, recorded as it goes
            # (`web.permissions`, WS-A). Never fails the event.
            tap = getattr(self.permission_policy, "observe_event", None)
            if tap is not None and run:
                try:
                    tap(run, ev.kind, ev.data, ev.at)
                except Exception:                         # noqa: BLE001
                    pass

        def on_permission(request: dict) -> str | None:
            # WHO ANSWERS AN AGENT'S PERMISSION REQUEST is the web layer's
            # policy (`permission_policy`, set where the record is): the
            # run's authority, or the owner through a decision form. Without
            # one, MARS's request is answered as MarsExecution always did.
            policy = self.permission_policy
            if policy is None or not run:
                return ...
            return policy(run, instance_id, request, obs)
        if timing is not None:
            timing["perform_called"] = time.time()
        # THE CONSENT AS IT STANDS NOW, as the session opens: a narrowing
        # since it was first read reaches the runtime's rules (`web.permissions`).
        # FROM HERE A CANCEL IS HELD FOR THE RUN until its perform begins
        # (`MarsExecution.expect`/`precancel`); after it returns, none is.
        expect = getattr(self.execution, "expect", None)
        if expect is not None:
            expect(inst.instance_id)
        # THE RUN BEGINS HERE OR NOT AT ALL (found by review). `begin_gate` is
        # the caller's (dispatch: a record transaction that reads whether the
        # owner has stopped the work, so no stop commits while it is open); it
        # is entered FIRST, then this lock -- the order the dispatch start
        # already takes (record, then service), so no lock is ever taken the
        # other way round. Under both, a stop held on the run or the gate's
        # answer means nothing is sent; otherwise the run is marked
        # `performing`, and from then a halt cancels it as a running run.
        gate, not_now = None, None
        if begin_gate is not None:
            try:
                gate = begin_gate()
                not_now = gate.__enter__()
            except Exception as exc:                      # noqa: BLE001
                # FAILS CLOSED: a check that cannot answer does not begin it
                gate = None
                not_now = ("whether it may begin could not be confirmed "
                           f"({type(exc).__name__})")
        try:
            with self._lock:
                held_stop = obs.get("stop") if obs is not None else None
                if not held_stop and not_now:
                    held_stop = {"why": not_now, "at": time.time(),
                                 "held": True}
                    if obs is not None:
                        obs["stop"] = held_stop
                if obs is not None and not held_stop:
                    obs["performing"] = True
        finally:
            if gate is not None:
                gate.__exit__(None, None, None)
        _live_changed()
        if held_stop:
            # NOTHING WAS SENT: what `expect` armed for this run is let go, so
            # nothing is held for its handle's next run (found by review).
            forget = getattr(self.execution, "unexpect", None)
            if forget is not None:
                forget(inst.instance_id)
        before_open = getattr(self.permission_policy, "before_open", None)
        if (not held_stop and before_open is not None and run
                and isinstance(consent, dict)):
            try:
                before_open(run, inst.workspace, consent)
            except Exception:                             # noqa: BLE001
                consent.pop("runtime_rules", None)        # fail closed: no compiled rules
        try:
            if held_stop:
                # NOTHING IS SENT: the run ends as cancelled, as any stop does.
                now = time.time()
                res = RunResult(run_id=instance_id, backend=inst.runtime,
                                started=False, error_kind="cancelled",
                                stop_reason="cancelled",
                                error="stopped before it began: "
                                      + str(held_stop.get("why") or ""),
                                started_at=now, finished_at=now)
            else:
                res = self.execution.perform(spec, on_event, on_permission)
        except Exception as exc:                          # noqa: BLE001
            # `perform` never raises for an agent failure; anything here is
            # the boundary itself failing, and is said as a run that did not
            # start rather than raised into the dispatch thread.
            res = RunResult(run_id=instance_id, backend=inst.runtime,
                            started=False, error_kind="execution_error",
                            error=f"{type(exc).__name__}: {exc}",
                            started_at=time.time(), finished_at=time.time())
        finally:
            self.authority.revoke(instance_id)
            if obs is not None:
                obs["ended_at"] = time.time()
            _live_changed()
        # EXACTLY ONE TERMINAL DELIVERY REPORT, AND NEVER A FALSE ONE
        # (`execution.send`). The execution reports what became of bytes it
        # handed over; a run that never got that far -- a stop held on it, a
        # boundary that failed before any session, an execution that honours
        # no gate -- is `prepared`, and bytes handed over that nothing
        # accounted for are `unconfirmed`. Neither is `supplied`.
        if watch is not None and watch.terminal() is None:
            sent_at = res.timing.get("prompt_sent")
            if sent_at is None:
                watch.otherwise(_send.PREPARED, run=instance_id,
                                backend=inst.runtime,
                                why=(str(held_stop.get("why") or "stopped before it began")
                                     if held_stop else
                                     (res.error or "nothing was sent")))
            else:
                watch.otherwise(_send.UNCONFIRMED, run=instance_id,
                                backend=inst.runtime, sent_at=sent_at,
                                why=(res.error
                                     or "nothing said what became of the send"))
        if obs is not None:
            obs["consent_applied"] = res.consent_applied
            obs["tooling"] = res.tooling
            obs["outcome"] = {"stop_reason": res.stop_reason,
                              "error_kind": res.error_kind,
                              "error": res.error,
                              "stopped": bool(obs.get("stop")),
                              "session_ended": res.error_kind in (
                                  "cancel_forced", "cleanup_failed")}
            _live_changed()
        outcome, updated = _outcome_of(inst, res)
        # PERMISSION ANSWERS WRITTEN BEFORE THE RUN'S END, and what compiled
        # rules let it do without asking (`web.permissions.end_of_run`).
        end_of_run = getattr(self.permission_policy, "end_of_run", None)
        if end_of_run is not None and run:
            try:
                end_of_run(run, consent, res.tool_calls, outcome.evidence)
            except Exception:                             # noqa: BLE001
                pass        # an audit summary never fails the run's end
        with self._lock:
            held = self._live.get(instance_id) is not None
            if held:
                self._live[instance_id] = updated
        _live_changed()
        # RELEASE IS FINAL: a run that ends after its handle was let go is
        # still reported -- the work happened -- but what is recorded says
        # GONE, so the latest observation never contradicts the release.
        if not held:
            updated = replace(updated, liveness=Liveness.GONE)
        corpus.record_instance(updated)
        return outcome

    def agents_observe(self, instance_id: str) -> Instance:
        corpus = require(self._corpus)
        live = self._live.get(instance_id)
        if live is not None:
            return live
        for rec in reversed(corpus.instance_history()):
            if rec.get("instance_id") == instance_id:
                return _from_record(rec, self._machine)
        raise InstanceNotFound(instance_id)

    def agents_list(self, *, include_finished: bool = False) -> list[Instance]:
        """What this process holds that is live, unless history is asked for.

        A record nothing here holds is not live: nothing outlives a run.

        SO THE LIVE ONES ARE READ FROM WHAT IS HELD, NOT THE HISTORY: every
        held handle was recorded when it was taken, and `_from_record` never
        reads a record as live. The history file only grows (6.6 MB on the
        2026-10-31 Brain, ~120 ms to parse), and the server observes runs
        on every work read (`web._runtime_observation`).
        """
        corpus = require(self._corpus)
        if not include_finished:
            with self._lock:
                held = list(self._live.values())
            return [i for i in held if i.liveness in (
                Liveness.ALIVE, Liveness.STARTING, Liveness.BUSY)]
        seen: dict[str, Instance] = {}
        for rec in corpus.instance_history():
            inst = _from_record(rec, self._machine)
            seen[inst.instance_id] = self._live.get(inst.instance_id) or inst
        out = list(seen.values())
        if not include_finished:
            out = [i for i in out if i.liveness in (
                Liveness.ALIVE, Liveness.STARTING, Liveness.BUSY)]
        return out

    def agents_release(self, instance_id: str) -> ReleaseResult:
        """Let go of the handle, and RECORD that we did (`GONE`), so no later
        run continues it. A run still inside it is cancelled through MARS."""
        corpus = require(self._corpus)
        with self._lock:
            inst = self._live.pop(instance_id, None)
        _live_changed()
        self.authority.revoke(instance_id)
        if inst is None:
            return ReleaseResult(instance_id=instance_id, released=True,
                                 verified_against_machine=False,
                                 notes=("nothing live here under that id",))
        notes = []
        try:
            if instance_id in set(self.execution.running()):
                self.execution.cancel(instance_id)
                notes.append("a run was inside it; MARS was asked to cancel it")
        except Exception as exc:                          # noqa: BLE001
            notes.append(f"whether a run was inside it could not be asked: {exc}")
        corpus.record_instance(replace(inst, liveness=Liveness.GONE,
                                       finished_at=inst.finished_at or time.time()))
        return ReleaseResult(instance_id=instance_id, released=True,
                             verified_against_machine=False, notes=tuple(notes))

    def close(self) -> None:
        with self._lock:
            keeper, self._keeper = self._keeper, None
        if keeper is not None:
            keeper.set()
        try:
            self.execution.close()
        except Exception:                                 # noqa: BLE001
            pass


def _all_exhausted(views: dict, now: float) -> str:
    """The refusal when every eligible runtime is exhausted: each one's why,
    the soonest known expiry, and whether that rests only on the cooldown
    held after a quota failure that reported no reset."""
    words = ("every eligible runtime is exhausted: "
             + "; ".join(v["why"] for v in views.values()))
    ends = [(v["expires_at"], k) for k, v in views.items()
            if _number(v.get("expires_at"))]
    if not ends:
        return words + "; when any of them comes back is not known"
    at, first = min(ends)
    words += (f"; the soonest back is {first}, in {_span(at - now)} "
              f"({time.strftime('%Y-%m-%d %H:%M', time.localtime(at))})")
    if views[first].get("cooldown"):
        words += (f" -- and that rests only on the "
                  f"{int(QUOTA_COOLDOWN_S // 60)}-minute cooldown after a "
                  f"quota failure that reported no reset time, not on a "
                  f"reported reset")
    return words


def _unusable_words(present, listed, confirmed) -> str:
    """Why no runtime here has a model an unverified attempt may use."""
    out = []
    for b in present:
        rows = listed.get(b["id"]) or []
        if confirmed is not None and b["id"] not in confirmed:
            out.append(f"{b['id']}: the required capabilities are not "
                       f"confirmed")
            continue
        kinds: dict = {}
        for r in rows:
            if not r.get("usable"):
                why = r.get("why")
            elif r.get("capacity") == "exhausted":
                why = r.get("capacity_why") or "held or exhausted"
            elif r.get("by"):
                why = "a statement speaks of it"
            elif r.get("source") != "catalogue":
                why = "not in MARS's model catalogue"
            else:
                why = None
            if why:
                kinds[why] = kinds.get(why, 0) + 1
        out.append(f"{b['id']}: " + ("; ".join(
            f"{n} model{'s' if n > 1 else ''}: {k}" for k, n in kinds.items())
            or "it offers no model"))
    return "; ".join(out)


def _demanding(need, route) -> bool:
    """Whether this need is DEMANDING: stated or inherited beyond the soft
    default and beyond light, specified work -- what the soft/light fallback
    does not cover (contract section 4 (c))."""
    if not need or need.get("soft") or "default" in (route or {}).get(
            "tier_sources", ()):
        return False
    return not (need.get("level") == "light" and not need.get("open"))


def _forced_words(forced, why) -> str:
    """Why critical or authority-sensitive work is refused automatically."""
    what = " and ".join("review" if f == "review" else "authority-sensitive"
                        for f in forced)
    return (f"{what} work is not run automatically on a model whose suitability "
            f"is not established (owner): {why}. Name a runtime and model to run "
            f"it explicitly; it then runs exactly as named, disclosed")


def _effort_support(backend: dict, model: str | None, effort: str) -> str:
    """What the catalogue says of a named effort: `supported`, `unadvertised`
    (it lists efforts, and not this one), or `unknown` (it says nothing). A
    model MARS walked is judged by its own efforts, never the backend's list."""
    running = model or routing.default_model_of(backend)
    walked = next((r for r in routing.tuples_of(backend)
                   if r["model"] == running), None)
    if walked is not None:
        return "supported" if effort in walked["efforts"] else "unadvertised"
    listed = [str(e) for e in backend.get("efforts") or ()]
    if not listed:
        return "unknown"
    return "supported" if effort in listed else "unadvertised"


def _conflict_words(runtime: str, model: str | None, effort: str) -> str:
    """Why this model and effort cannot go to a runtime that names efforts in its
    models, in words."""
    return (f"effort {effort!r} "
            + (f"with model {model!r}" if model else "with no model")
            + f" is a hard error on {runtime}, whose models carry their effort "
              f"in their id")


def _considered_words(rows: list, present: list) -> str:
    """What was considered for a tier nothing could meet, in words."""
    said = [f"{r['runtime']} {r['model']} ({r['tier']}, {r['effort']}): {r['why']}"
            for r in rows]
    bare = sorted({b["id"] for b in present} - {r["runtime"] for r in rows})
    if bare:
        said.append(f"nothing adequate is advertised by {bare}")
    return "; ".join(said) or "nothing adequate is advertised"


def _opened_into(obs):
    """`RunSpec.on_open` for a held run: MARS's `mars/consent` report kept on
    the run's observation the moment its session opens (`consent_applied`,
    replaced whole), so `GET /api/runs/<run>/consent` can say how the run's
    Permission Mode is enforced while it works. The run's end sets it again
    from its result. None for a run nobody observes."""
    if obs is None:
        return None

    def opened(applied):
        obs["consent_applied"] = applied
        obs["session_opened_at"] = time.time()
        _live_changed()
    return opened


def _event_words(ev: RunEvent) -> str:
    d = ev.data or {}
    if ev.kind in ("tool_call", "tool_call_update"):
        return f"{ev.kind}: {d.get('title') or d.get('kind') or 'a tool'}" + (
            f" ({d['status']})" if d.get("status") else "")
    if ev.kind == "agent_message_chunk":
        return "the agent is writing"
    return ev.kind


def _outcome_of(inst: Instance, res: RunResult) -> tuple[WorkOutcome, Instance]:
    """What MARS reported, as the `WorkOutcome` callers already read.

    `terminal` is `reported_done` only when the turn ended normally
    (stop_reason `end_turn`). A cancelled turn is `cancelled`, any other stop
    reason is named as itself, and an error is `failed` (`stopped_at_deadline`
    where MARS says a limit stopped it). None of these says the work is done:
    that is decided by the record, not by how a turn ended.
    """
    timed_out = bool(res.error_kind and "timeout" in res.error_kind)
    if res.error_kind == "interrupted":
        # CUT OFF WITH THE PROCESS THAT RAN IT (the front holding MARS stopped): the run is
        # over and its work stays open, as `Conversations.interrupt_run` says of one.
        terminal = "interrupted"
    elif res.error_kind or res.error:
        terminal = "stopped_at_deadline" if timed_out else "failed"
    elif res.stop_reason == "end_turn":
        terminal = REPORTED_DONE
    else:
        terminal = res.stop_reason or "failed"
    error = None
    if res.error_kind or res.error:
        error = f"{res.error_kind or 'error'}: {res.error or 'MARS gave no detail'}"
    elif terminal != REPORTED_DONE:
        error = f"the turn ended with stop reason {res.stop_reason!r}"
    usage = dict(res.usage or {})
    model = usage.get("model") if isinstance(usage.get("model"), str) else None
    # WHAT THE RUNTIME SAID THE TURN CONSUMED, beside the context reading and
    # never merged into it (`RunResult.turn_usage`).
    if res.turn_usage:
        usage["turn"] = dict(res.turn_usage)
    notes = [f"MARS backend {res.backend}"
             + (f", session {res.session_id}" if res.session_id else "")]
    if not res.started:
        notes.append("no agent session opened")
    notes.append("`reported` is the agent's own claim and is not evidence that "
                 "the work happened; verify the artifact")
    outcome = WorkOutcome(
        instance_id=inst.instance_id, terminal=terminal,
        reported=res.text or None, exit_code=res.backend_exit_code, started=bool(res.started),
        timed_out=timed_out, error=error,
        tool_calls=tuple(res.tool_calls or ()),
        # MARS reports tool calls (ACP tool_call updates), so their absence
        # is an observation too.
        tool_calls_observable=bool(res.started),
        usage=usage, notes=tuple(notes),
        evidence={k: v for k, v in (("stop_reason", res.stop_reason),
                                    ("error_kind", res.error_kind),
                                    ("error", res.error),
                                    # THE RUNTIME PROCESS'S EXIT AND ITS LAST STDERR
                                    # (MARS `backend_exited`), kept as evidence.
                                    ("backend_exit_code", res.backend_exit_code),
                                    ("stderr_tail", res.stderr_tail),
                                    ("session_id", res.session_id),
                                    # HOW MARS SAID THE RUN'S CONSENT WAS
                                    # ENFORCED (`none`: it could not be).
                                    ("consent_applied", res.consent_applied),
                                    # WHAT THE RUN WAS TOLD IT COULD REACH
                                    # (docs/tooling-context.md).
                                    ("tooling", res.tooling),
                                    # WHAT THE TURN LEFT BEHIND, as MARS read
                                    # it: background work (stopped with the
                                    # session) and the git trees it edited.
                                    ("background", getattr(res, "background", None)),
                                    ("workspace", getattr(res, "workspace", None)),
                                    ("started_at", res.started_at),
                                    ("finished_at", res.finished_at),
                                    # THE QUOTA RESET MARS REPORTED: seconds
                                    # from the failure, and the absolute time.
                                    ("retry_after_s", res.retry_after_s),
                                    ("resets_at", _resets_at(res)),
                                    # WHICH REQUESTED OPTION MARS SAID IS NOT
                                    # OFFERED, and what it does offer. Kept as
                                    # reported; dispatch says what it means.
                                    ("option", res.option),
                                    ("offered", res.offered),
                                    # SESSION CONTINUITY (WS-P): the runtime
                                    # session a later run may continue, and
                                    # whether this one continued one.
                                    ("runtime_session",
                                     getattr(res, "runtime_session", None)),
                                    ("resumed", getattr(res, "resumed", None)),
                                    # WHICH MCP SERVERS IT WAS GIVEN (O8): given,
                                    # excluded with reason, unavailable.
                                    ("mcp", getattr(res, "mcp", None)),
                                    # WHAT THE RUNTIME'S OWN RULES REFUSED (N1),
                                    # as MARS reported it (`deniedActions`).
                                    ("denied", getattr(res, "denied", None)),
                                    # WHY MARS REFUSED THE SESSION'S MCP
                                    # ASSEMBLY (`mcp_conflict`): reason, file,
                                    # server, field, as reported.
                                    ("mcp_conflict", getattr(res, "mcp_conflict", None)),
                                    # WHERE THE TIME WENT inside the boundary.
                                    ("timing", getattr(res, "timing", None) or None))
                  if v is not None})
    updated = replace(
        inst, session_ref=res.session_id or inst.session_ref,
        actual_model=_actual_model_of(model, res),
        actual_effort=Observed.unknown("MARS does not report the effort that ran"),
        liveness=(Liveness.FINISHED if res.started and not res.error_kind
                  else Liveness.FAILED),
        finished_at=res.finished_at or time.time())
    return outcome, updated


DECLARED_BY_MARS = "declared by MARS"


def _actual_model_of(model: str | None, res) -> Observed:
    """The model that ran: the provider's usage report first; otherwise the model
    MARS declares in its tooling report, marked as declared (not provider-reported)."""
    if model:
        return Observed(model, Provenance.PROVIDER_REPORTED)
    declared = (getattr(res, "tooling", None) or {}).get("model")
    # `by: mentis` is the request echoed back by Mentis's own tooling record,
    # not something MARS said ran.
    if not isinstance(declared, dict) or declared.get("by") == "mentis":
        declared = None
    else:
        declared = declared.get("id")
    if isinstance(declared, str) and declared:
        return Observed(declared, Provenance.LOCALLY_INFERRED, note=DECLARED_BY_MARS)
    return Observed.unknown("MARS reported no model for this run")


def _resets_at(res) -> float | None:
    """When the runtime said its quota resets: the run's end plus MARS's reported
    `retryAfterSeconds`; None when no reset was reported."""
    retry = getattr(res, "retry_after_s", None)
    if retry is None:
        return None
    return (res.finished_at or time.time()) + retry


def _observed_from(raw) -> Observed:
    if isinstance(raw, dict):
        try:
            prov = Provenance(raw.get("provenance", "unknown"))
        except ValueError:
            prov = Provenance.UNKNOWN
        return Observed(value=raw.get("value"), provenance=prov,
                        observed_at=raw.get("observed_at", 0.0),
                        note=raw.get("note"))
    return Observed.unknown("not recorded")


def _from_record(rec: dict, machine: str) -> Instance:
    """A corpus record back as an Instance. Nothing outlives a run, so a
    record this process does not hold is never live: GONE unless it ended."""
    addr = rec.get("address") or {}
    recorded = rec.get("liveness", "unknown")
    liveness = (Liveness(recorded) if recorded in ("finished", "failed", "gone")
                else Liveness.GONE)
    return Instance(
        instance_id=rec.get("instance_id", ""),
        address=Address(name=addr.get("name", "?"), runtime=addr.get("runtime"),
                        persona=addr.get("persona"), context=addr.get("context")),
        participant=rec.get("participant"),
        runtime=rec.get("runtime", "?"),
        machine_id=rec.get("machine_id", "?"),
        session_ref=rec.get("session_ref"),
        requested_model=rec.get("requested_model"),
        actual_model=_observed_from(rec.get("actual_model")),
        requested_effort=rec.get("requested_effort"),
        actual_effort=_observed_from(rec.get("actual_effort")),
        liveness=liveness,
        started_at=rec.get("started_at", 0.0),
        workspace=rec.get("workspace"),
        finished_at=rec.get("finished_at"),
        notes=("recorded; not held by this process",))


class _Unavailable:
    """An `Execution` with nothing behind it: no backends, and every run
    refused with `backend_unavailable` and the reason, so a server without
    MARS still serves the record and says why no agent answers."""

    def __init__(self, why: str) -> None:
        self.why = why

    def backends(self) -> list[dict]:
        return []

    def perform(self, spec: RunSpec, on_event=None, on_permission=None) -> RunResult:
        now = time.time()
        return RunResult(run_id=spec.run_id, backend=spec.backend,
                         started=False, error_kind="backend_unavailable",
                         error=self.why, started_at=now, finished_at=now)

    def cancel(self, run_id: str) -> bool:
        return False

    def running(self) -> set[str]:
        return set()

    def close(self) -> None:
        pass


def unavailable_execution(why: str) -> Execution:
    return _Unavailable(why)


def mars_argv(command: str | list[str] | None) -> list[str]:
    """The MARS command line as an argument list. A string is split the way this
    platform's shell would: on Windows backslashes are path separators, not escapes
    (`C:\\Work\\MARS-venv\\Scripts\\mars.exe stdio`), and quotes group a path with
    spaces."""
    import os
    import shlex
    if not command:
        return []
    if not isinstance(command, str):
        return list(command)
    if os.name == "nt":
        return [p[1:-1] if len(p) > 1 and p[0] == p[-1] == '"' else p
                for p in shlex.split(command, posix=False)]
    return shlex.split(command)


def _live_changed() -> None:
    from mentis.execution import live_changed
    live_changed()


def mars_execution(command: str | None, *,
                   relay: tuple[str, str] | None = None) -> Execution:
    """`mentis.execution.mars.MarsExecution(command)`, imported BY NAME and
    lazily, so this package works before that module exists. Without it, or
    if it cannot start, an Execution that says why no agent can run."""
    import importlib
    try:
        mod = importlib.import_module("mentis.execution.mars")
    except ImportError as exc:
        return unavailable_execution(
            f"MARS is not available: mentis.execution.mars cannot be imported "
            f"({exc})")
    try:
        return mod.MarsExecution(mars_argv(command), relay=relay)
    except Exception as exc:                              # noqa: BLE001
        return unavailable_execution(
            f"MARS could not be started with {command!r}: "
            f"{type(exc).__name__}: {exc}")



#: WHICH BRIDGE A DISPATCHED RUN IS GIVEN. `MENTIS_MCP_BRIDGE` names the Rust bridge's
#: executable, or says `python` for the Python one; unset, the release's own
#: `bin/mentis-mcp[.exe]` beside `code/` is used when it is there, else Python. A checkout
#: (no `bin/`) keeps the Python bridge. Removal point of the Python bridge: end of M3.
MCP_BRIDGE_ENV = "MENTIS_MCP_BRIDGE"


def rust_bridge() -> str | None:
    """The Rust MCP bridge's executable for this release, or None for the Python one."""
    import os
    named = os.environ.get(MCP_BRIDGE_ENV, "").strip()
    if named.lower() == "python":
        return None
    if named:
        return named if os.path.isfile(named) else None
    from mentis.worker import package_root
    exe = "mentis-mcp.exe" if os.name == "nt" else "mentis-mcp"
    found = os.path.join(os.path.dirname(package_root()), "bin", exe)
    return found if os.path.isfile(found) else None


def run_identity(instance_id: str, grant: str) -> str:
    """THE ONE RUN a dispatched bridge serves, as its derived write keys name it
    (`worker.write_key`, round 4 C2). An instance handle is REUSED across runs (the same
    `instance_id`, a new MARS session and a new grant per run), so the handle alone would
    make a later run's identical `delegate`/`respond` replay an earlier run's answer and
    silently drop the new work (round-4 review, critical). The grant is minted per run,
    so the handle plus a digest of it names exactly one run: stable across that run's own
    retries, distinct between runs. The grant itself never leaves this process."""
    import hashlib
    return f"{instance_id}:{hashlib.sha256(grant.encode('utf-8')).hexdigest()[:16]}"
