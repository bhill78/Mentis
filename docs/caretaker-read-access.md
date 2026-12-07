# Caretaker read access: the technical control

What the code enforces when the Brain's designated Caretaker reads. This describes a code control
(`crates/mentis-server/src/read_access.rs`, its twin `mentis/read_access.py`, and
`artifacts::reachable` / `mentis.artifacts.reachable`); it is not governance. Read access is not
operation authority: no operation gate consults it.

## Who reads as the Caretaker

All three must hold, each read from the record at the time of the read (never cached on a grant,
never handed to a child):

1. **Execution identity.** The live, authenticated grant of a dispatched run (never a
   hand-started session) whose committed `execution-started` act names the same Participant,
   execution, runtime, request, Conversation and Turn, and which has not ended, been stopped or
   had its execution reused.
2. **Designation.** That Participant is the one the Brain's single standing intake designation
   names, in a Brain with a recorded owner. The Persona the run wears is not consulted: whoever
   asks for work chooses its Persona, so a Persona confers nothing.
3. **Stewardship scope.** Walking the request lineage upward (`caused_by`), every request is the
   Caretaker's own until one the owner asked for:
   - a request that was **picked up** (discovered work handed on by `delegate(expectation=...)`)
     is judged FIRST by its latest pick-up, since the picker chooses the carrier and instructions
     and receives the results: picked up by the owner, **in scope**; by the Caretaker from a run
     of its own carrying the request it names, the walk continues to that request; by anybody
     else, **out of scope** -- whatever the owner chose to pursue and whatever standing follow-up
     permission allowed the pick-up;
   - a request the **owner** recorded (a post, a continuation, an intake request addressed to
     nobody) ends the walk **in scope**;
   - a **finding the owner explicitly chose to pursue** (`owner_selected`, the pursuit recorded by
     the owner) that nobody picked up ends the walk in scope;
   - a request the **Caretaker** recorded continues the walk: to its `caused_by`, or, when it has
     none, to the request of the Caretaker run it was recorded in (its `execution`'s start). So
     work the Caretaker originates is in scope exactly when the run that originated it was;
   - a request **any other Participant** asked for (a delegation to the Caretaker, an agent's
     post, a finding it recorded and nobody chose) ends the walk **out of scope**, whoever asked
     that Participant;
   - a lineage that leaves the record, loops, or runs past 64 levels is out of scope (fail
     closed). Acts between requests (an outcome that recorded discovered work) are walked
     through and judge nothing.

Out of scope, the Caretaker Participant's run is an ordinary agent's run: it reads what its
requester offered it and what ordinary reach gives it. So nobody acquires Caretaker reach by
delegating to the Caretaker, with any Persona, and nothing an in-scope run returns flows to a
requester other than the owner or the Caretaker's own line.

## What awareness reaches, and what still holds

Awareness passes ordinary Conversation boundaries, evidence offering, and a restriction an
**agent** recorded for work it delegated (reach discipline). These still hold against it:

- **Erasure and purge.** Only held material is reached; purged, never-held and erased material is
  refused, and missing or corrupt bytes are refused when read.
- **Owner-marked confidentiality.** A return made under work **the owner** restricted (a
  `work-restricted` act whose actor is the owner, on any request of its lineage) is refused; only
  that line reaches it, by the ordinary rule.
- **Credentials and connectors.** Acquired material keeps `read_source`'s contract; nothing reads
  a connector, a credential store or an acquired observation as Caretaker evidence, and no
  credential material is record evidence.
- **Deleted material** is read marked (`deleted`, and a note), and is never handed on by a
  delegation or a reply.

What awareness does not admit falls through to the ordinary rules, so the Caretaker never reaches
less than an ordinary run in the same position.

## Deleted material, for every reader

`read_artifact` marks material that came in on a deleted Turn or Conversation however it was
reached: the Caretaker's held evidence, material the owner named in a request, material a run was
asked with or handed, and material held in its Conversation. `workspace_objects` marks a
reference the Caretaker is told to a deleted post or Conversation, and any artifact reference
whose material came in on one.

## Provenance of Caretaker returns

A return the Caretaker makes (`return_artifact`) after reading held evidence from outside its own
Conversation or from restricted work records `drawn_from` (each source's ref, Conversation and
restriction) on its RETURNED act, and every `read_artifact` of that return shows `drawn_from` and a
PROVENANCE note, so readers in a shared Conversation can see where it came from. Text the
Caretaker writes in a reply Turn carries no such marking: a Turn has no per-source provenance
field.

Requests recorded by hand-started CLI sessions are never in the Caretaker's stewardship (a
session's Participant is not the owner, and agents run sessions too).

## Retrieval (C2)

`history` reads a whole line of work (`work`: the act, everything caused by it, and every act of
the runs started in it; one statement driven from the work through the `caused_by`, id and
execution indexes, never the Brain's run starts) or one run (`execution`; both together: that
run's acts within the work), and pages stably (`before=<next>`, by append
order). `resolve` of a Turn of a line of work is answered natively (`work`, `in_reply_to`), read in the
same snapshot as the Turn.
