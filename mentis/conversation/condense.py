"""Governance condensation: how much of what governs a run the run reads.

WHY THIS EXISTS. Everything placed at a Conversation or on the whole Brain
reaches every execution there in full, because placement is how material comes
to govern and what governs must be read. That is right for the rule that
always binds and wrong for the Discipline that applies only to releases: every
run pays for text that does not bear on its work, and enough such text buries
the text that does. The owner already says, at placement, where material
applies; the placement can now also say HOW MUCH of it a run is handed when
nothing says its condition holds -- the condition in one line, or a reference
to where the full text stands.

WHAT THIS NEVER DOES. The authoritative text is never rewritten, abbreviated
or summarised. A conditional delivery states the condition, complete, that
its applicability to this work is not established, and where the material is
read in full (`resolve`); a reference delivery states that the material stands
and where it is read. A placement whose declaration cannot be read (no
condition, a level nothing recognises, a level or condition that is not text)
goes by reference with that reason stated on its line -- never full, because
an unreadable declaration is not a declaration of full delivery.
Condensation only ever says less WITH A POINTER; it never says something
different.

AND IT DECIDES NOTHING NEW. Standing and supersession are resolved by
`compose` before a component reaches this module, so a superseded or
non-standing item is never condensed -- it is never here. Nothing here establishes
that a condition applies: the knowledge channel's term overlap
(`knowledge.meets`), asked of the condition, is kept as evidence (`met_by`)
and never upgrades a conditional entry to full. What the owner declared is read
from the placement link's body, where `Conversations.place` wrote it. Pure:
no I/O beyond the corpus reads it is given.
"""

from __future__ import annotations

import re
from dataclasses import dataclass

from . import Component, Composition, placement_delivery
from .knowledge import meets

FULL, CONDITIONAL, REFERENCE = "full", "conditional", "reference"

#: THE LONGEST CONDITION THE OWNER'S PLACE DOOR STORES for a new placement. A
#: legacy condition over it is still delivered complete -- never cut, because
#: a cut condition is a summary, the one thing this module never produces.
CONDITION_LIMIT = 240

#: WHY A CONDITIONAL ENTRY STAYS CONDITIONAL.
NOT_ESTABLISHED = "applicability not established"

#: A CALLER THAT SAYS NOTHING OF THE WORK'S REPOSITORY. `projects` is then not
#: asked at all, exactly as before; `None` is a stated answer -- the request
#: declares no repository.
UNSTATED = object()


@dataclass(frozen=True)
class Delivery:
    """One composed component and how much of it a run is handed.

    The component is the composition's own, unchanged: condensation decides a
    level and states why, and the record of what governs (`sources()`) is
    untouched by it.
    """

    component: Component        # the composed component, unchanged
    level: str                  # FULL | CONDITIONAL | REFERENCE
    condition: str | None       # the applicability text used, verbatim
    why: str                    # why this level (stated, for the record)
    met_by: tuple = ()          # the work's words that met the condition
    projects: tuple = ()        # the projects it is written for, when that
                                # is why it is delivered by reference
    stated: str | None = None   # why it goes by reference, said on its line,
                                # when its placement cannot be read


#: The most `met_by` words a record keeps, and the most characters of each
#: (A-8; `compose::MET_BY_WORDS` / `MET_BY_CHARS`).
MET_BY_WORDS = 10
MET_BY_CHARS = 32


def bounded_met_by(words) -> list:
    """`met_by` as a record keeps it: its first MET_BY_WORDS words, each cut
    to MET_BY_CHARS characters. Evidence of overlap, never the condition."""
    return [w[:MET_BY_CHARS] for w in list(words)[:MET_BY_WORDS]]


def recorded(delivery) -> dict:
    """What the delivery record keeps of one condensation: the level, why,
    and -- where a condition decided it -- the condition and the words that
    met it (bounded, `bounded_met_by`). Merged into that component's
    `behavioural_sources` row."""
    return {"level": delivery.level, "level_why": delivery.why,
            **({"condition": delivery.condition}
               if delivery.condition else {}),
            **({"met_by": bounded_met_by(delivery.met_by)}
               if delivery.met_by else {}),
            **({"projects": list(delivery.projects)}
               if delivery.projects else {})}


def condense(corp, composition, *, known=(), question=None,
             repository=UNSTATED) -> tuple[Delivery, ...]:
    """One Delivery per component, in the composition's own order.

    THE RULES, IN ORDER, the first that decides wins (operating model §3):
    standing and supersession are resolved before this (a component here
    stands); what does not govern passes through FULL; the Persona being worn
    is always FULL; material named for the work or listed in `known` is FULL;
    otherwise the placement's declared delivery decides, absent meaning FULL;
    a conditional stays CONDITIONAL whatever words `question` shares with its
    condition (kept as `met_by`, evidence only); an unreadable declaration is
    a REFERENCE with its reason stated; a plain reference renders only in the
    closing index line.

    `repository` is the request's declared repository (None: it declares
    none). Given, governing material whose own `projects` field does not
    cover the work -- the repository is not one of them, or, with none
    declared, the work's words name none of them -- is delivered by reference
    (its name and one line), after the Persona and before anything else
    (`_out_of_projects`). Not given, `projects` is not asked.
    """
    known = frozenset(known or ())
    governing = set(composition.governing())
    # A RUN THAT CARRIES ONE STEP OF A WORKFLOW is given that step, not the
    # whole procedure again through its placement: a delegated child's own
    # words would otherwise meet the Workflow's condition and deliver the
    # carrier's instructions to it (found by the independent review).
    steps = {c.source_id for c in composition.components if getattr(c, "activity", None)}
    return tuple(
        Delivery(c, REFERENCE, None,
                 "this run carries one step of it, which is delivered; the whole "
                 "Workflow is where to read the rest")
        if c.source_id in steps and not getattr(c, "activity", None) and c in governing
        else _delivery(corp, c, c in governing, known, question, repository)
        for c in composition.components)


#: The group a reference-level component is listed in: the one closing line
#: "Also standing, by reference: ..." that names several ids.
REFERENCE_GROUP = "also-standing-by-reference"


def rendered_pieces(deliveries) -> list[tuple[str, str | None]]:
    """Per delivery, in order, what `render` puts in the run's prompt for it:
    `(text, group)` -- its own block (`group` None) or its entry in the
    closing reference line (`group` REFERENCE_GROUP). `render` is built from
    these, so the record of what each component rendered as cannot drift from
    what the run read (delivery observability)."""
    deliveries = tuple(deliveries)
    composed = Composition(tuple(d.component for d in deliveries), (), ())
    pieces = []
    for d in deliveries:
        if d.level == REFERENCE and d.stated:
            pieces.append((_stated_line(d), None))
        elif d.level == REFERENCE and d.projects:
            pieces.append((_projects_line(d), None))
        elif d.level == REFERENCE:
            pieces.append((_index_entry(d), REFERENCE_GROUP))
        elif d.level == CONDITIONAL:
            pieces.append((_conditional_line(d), None))
        else:
            pieces.append((composed._rendered(d.component), None))
    return pieces


def render(deliveries) -> str:
    """What the run reads.

    FULL components render EXACTLY as `Composition._rendered` renders them --
    the method is called, not copied, so a full delivery cannot drift from
    what an execution has always read. A conditional component is one line
    naming its condition and where the full text stands; references close the
    payload in a single index line. The authoritative text of anything not
    FULL never appears.
    """
    blocks, referenced = [], []
    for text, group in rendered_pieces(deliveries):
        (referenced if group else blocks).append(text)
    if referenced:
        blocks.append("Also standing, by reference: " + ", ".join(referenced))
    return "\n\n".join(blocks)


def rendered_record(deliveries) -> dict:
    """`(source_id, scope)` -> what the delivery record keeps of what that
    component rendered as: `rendered_chars` (characters) and `rendered_sha256`
    (of its UTF-8), and `group` where it is one entry of the grouped reference
    line. Digests and sizes only, never the text (retention)."""
    import hashlib
    out = {}
    for d, (text, group) in zip(tuple(deliveries), rendered_pieces(deliveries)):
        row = {"rendered_chars": len(text),
               "rendered_sha256": hashlib.sha256(text.encode("utf-8")).hexdigest()}
        if group:
            row["group"] = group
        out[(d.component.source_id, d.component.scope)] = row
    return out


def _delivery(corp, c, governs, known, question, repository=UNSTATED) -> Delivery:
    """The first rule that decides, in the order `condense` states them."""
    # 2. WHAT DOES NOT GOVERN IS NEVER CONDENSED: the orientation, the
    # request, invocation strings and the knowledge channel's material.
    if not governs:
        return Delivery(c, FULL, None,
                        "not governing material, so it is delivered exactly "
                        "as composed")
    # 3. THE PERSONA BEING WORN.
    if c.scope == "invocation:persona":
        return Delivery(c, FULL, None,
                        "the Persona this run operates as is always delivered "
                        "in full")
    # 3a. WRITTEN FOR OTHER PROJECTS (C-responsibilities, correction 3): a
    # Workflow or Discipline whose `projects` clearly do not cover the
    # repository PATH this request declares (no folder of it is, or is named
    # after, one of them) is not this work's procedure, however it came to be
    # composed for it. It is still said to stand, with where to read it.
    # Never applied where no repository path is declared: an unknown
    # repository is not evidence of another project.
    if repository is not UNSTATED:
        out = _out_of_projects(corp, c, repository, question)
        if out is not None:
            return out
    # 4. NAMED FOR THIS WORK (however it also arrived -- `also` keeps that it
    # was named when another scope supplied it first), OR KNOWN TO IT.
    if c.scope == "invocation:named" or "invocation:named" in c.also:
        return Delivery(c, FULL, None,
                        "named for this work: a condition known to apply")
    if c.source_id in known:
        return Delivery(c, FULL, None,
                        "listed as known to this work: a condition known to "
                        "apply")
    # 5. WHAT THE PLACEMENT DECLARES. The component's scope says where it was
    # placed; absent a declared delivery, placed material is delivered in
    # full, as it always was.
    declared = placement_delivery(corp, c.source_id, c.scope)
    if declared is None:
        return Delivery(c, FULL, None,
                        "its placement declares no delivery, so it is "
                        "delivered in full, as before")
    level = declared["delivery"]
    if level == FULL:
        return Delivery(c, FULL, None, "placed with delivery full")
    if level == REFERENCE:
        return Delivery(c, REFERENCE, None,
                        "placed by reference: it stands, and the run is given "
                        "where to read it rather than the text")
    if level == CONDITIONAL:
        # The condition is the link's `when`, else the entry's own
        # applicability field (Discipline/Workflow `about`, "When it
        # applies"), which the component already carries.
        when = declared.get("when")
        if when and not isinstance(when, str):
            return _stated(c, "its placement records a condition that is not "
                              "text")
        condition = when or c.about or ""
        if not condition.strip():
            return _stated(c, "its placement is conditional but records no "
                              "condition to state")
        # 6. OVERLAP IS EVIDENCE, NEVER PROOF: the condition is stated
        # complete, applicability stays unestablished, and the words the
        # work shares with it are kept for the record.
        words = meets(question, condition) if question else []
        return Delivery(c, CONDITIONAL, condition, NOT_ESTABLISHED,
                        tuple(words))
    # A DECLARED LEVEL NOTHING RECOGNISES is never read as full: by reference,
    # reason stated.
    if not isinstance(level, str):
        return _stated(c, "its placement declares a delivery level that is "
                          "not text")
    return _stated(c, f"its placement declares a delivery nothing recognises "
                      f"({level!r})")


def _stated(c, reason) -> Delivery:
    """By reference, with the reason the run is told on the line."""
    return Delivery(c, REFERENCE, None,
                    f"{reason}, so it is delivered by reference with that "
                    f"stated", stated=reason)


def _projects_of(corp, ref) -> tuple:
    """The `projects` a governing entry's own body names, or ()."""
    try:
        got = corp.read([ref]) if ref else []
    except Exception:                                     # noqa: BLE001
        return ()
    body = (got[0].get("body") if got else None) or {}
    named = body.get("projects") if isinstance(body, dict) else None
    if not isinstance(named, (list, tuple)):
        return ()
    return tuple(str(p).strip() for p in named if str(p).strip())


def _path_names_a_project(projects, repository) -> bool:
    """Whether any folder of the repository's path is one of the projects, or
    a checkout named after one (`Mentis-wt`, `Mentis-workspace`, `MARS-wt`,
    `mentis-fix`): the layouts the owner's rules prescribe for work on them."""
    import re as _re
    names = [str(p).strip().lower() for p in projects or () if str(p).strip()]
    parts = [x.lower() for x in _re.split(r"[\\/]+", str(repository)) if x]
    return any(part == n or part.startswith(n + "-") or part.startswith(n + "_")
               for part in parts for n in names)


def _out_of_projects(corp, c, repository, question) -> Delivery | None:
    """REFERENCE when the entry's `projects` do not cover this work, else None.

    Covered: the declared repository is one of them, by full path or folder
    name, ignoring case (`workflow_change._repository_admitted`, the same
    test a carrier's Workflow change is held to); or, where the request
    declares no repository, the work's words name one of them as a word."""
    projects = _projects_of(corp, c.source_id)
    if not projects:
        return None
    if isinstance(repository, dict):
        repository = repository.get("path")        # a base ref is not a place
    if not (isinstance(repository, str) and repository.strip()):
        return None
    if _path_names_a_project(projects, repository):
        return None
    why = (f"written for {', '.join(projects)}, and this request declares "
           f"repository {repository!r}")
    return Delivery(c, REFERENCE, None,
                    why + ", so it is delivered by reference", (), projects)


def _lead(c) -> str:
    """The name a by-reference line opens with, and its own one-line `about`
    where that fits a line."""
    about = " ".join((c.about or "").split())
    lead = c.title or str(c.source_id)
    # A Kind with a `form` already titles it "name — about" (`Component.title`).
    if about and len(about) <= CONDITION_LIMIT and about not in lead:
        lead += f" — {about}"
    return lead


def _stated_line(d: Delivery) -> str:
    """The line material whose placement cannot be read renders as: its name,
    why it goes by reference, that applicability is not established, and
    where to read it. Nothing of its text."""
    c = d.component
    return (f"[governs · {c.source_kind} · by reference] {_lead(c)}. Delivered "
            f"by reference because {d.stated}: whether it applies to this work "
            f"is not established; if it may, read it in full with "
            f"resolve(\"{c.source_id}\") before acting under it. "
            f"(reference: {c.source_id})")


def _projects_line(d: Delivery) -> str:
    """The line material written for other projects renders as: its name, its
    own one-line `about` where that fits a line, the projects, and where to
    read it. Nothing of its text."""
    c = d.component
    lead = _lead(c)
    return (f"[governs · {c.source_kind} · by reference] {lead}. Written for "
            f"{', '.join(d.projects)}, which this work is not shown to be; if "
            f"it is, read it in full with resolve(\"{c.source_id}\") before "
            f"acting under it. (reference: {c.source_id})")


def _conditional_line(d: Delivery) -> str:
    """The one line a conditional delivery renders as. The format is fixed:
    what it is, its condition verbatim and complete, that its applicability
    to this work is not established, and how to read the full text before
    acting under it."""
    c = d.component
    # UNTITLED MATERIAL (a rule) GETS NO TITLE, not one cut from its words: a
    # truncated first line would be a paraphrase of the authoritative text.
    lead = f"{c.title} — applies" if c.title else "Applies"
    return (f"[governs · {c.source_kind} · conditional] {lead} "
            f"when: {d.condition}. Whether it applies to this work is not "
            f"established; if it may, read it in full with "
            f"resolve(\"{c.source_id}\") before acting under it. "
            f"(reference: {c.source_id})")


def _index_entry(d: Delivery) -> str:
    """A reference in the closing index line: the id, and what it is called
    where its Kind gives it a name."""
    c = d.component
    return f"{c.source_id} ({c.title})" if c.title else str(c.source_id)
