# M3 forwards: classification (m3fwd, 2026-12-01)

Every place a request Rust owns can go to Python (`fwd(` in mentis-server, `python_says(` in mentis-ops, door forwards), in exactly one class under the owner's 2026-12-01 17:55 rule.
Generated from the code at `278306b7` by `builders\fwdclass.py` (a string/file heuristic, reviewed by hand for the
mandatory list); rerun it to refresh. Evidence level: classes are INFERRED from reason text and file, not from a
reachability trace; TEST `front.log` has logged no worker-op forwards since the Dec-1 releases (little agent traffic there).

## Classes and what each means for retirement

| Class | Rule | Sites |
|---|---|---|
| **Mandatory core dependency** | Make native (migration work). Listed individually below with the owning lane. | see counts |
| **Optional capability** | Stays Python behind the capability host (`capability_host.rs`, `MENTIS_CAPABILITY_HOST`) with a tested "unavailable" answer, never a 5xx or silent forward. **No `fwd(` site is in this class**: source ops, `pdf-text`, `source-web-survey`/`source-web-check` already answer "unavailable" without the host (M3-REMAINING rows `read_source`, `search_sources`, `write_source`). | 0 |
| **Compatibility path** | Keep until cutover is verified (no-Python acceptance at the final head AND TEST forward counters zero for that path), then retire, with the `X-Mentis-Native-Grant` bridge (`front/forward.rs:21`). Sub-kinds: input shape (Python coerces/words/raises on an odd argument), grant bridge, refusal words, obsolete candidate. | most |
| **Obsolete** | Remove only with a test showing nothing reaches it. **None is proved**; the candidates (states the port's own writers never produce) stay compatibility until such a test exists. | 0 proved |

Door-level reasons (`Door::Forward`) are classed at run time by `front/forwards.rs`: *compat* or *availability*
(no writer, record unreadable, claim/serve/owner lock, watch ended). Availability is not a Python dependency of the core
(the Rust side could not read or write); it needs no native work. Latency is never a forward reason.

## Operation and route level

`M3-REMAINING.md` "Complete operation inventory": every worker op name now has a Rust owner (none is wholly Python); what
remains is per-input (the `fwd(` table). Route level (`routes.md`): compatibility = OPTIONS/HEAD/PUT/DELETE/PATCH 501s,
`/api/server` (until Python is gone), `GET /fluid/api/needs-you/about` (unplaced). Mandatory core by route:
`POST /fluid/api/magnets/<id>/activate` (Python alone writes, over `/private/magnets/<id>/activate/*`; M6 lane) and
`POST /api/detached/{op}/report` (M4/m3ops lane). `GET /api/sources*` cases the native folder work does not cover: optional
capability when they need Python-only extraction, otherwise M6. The route table has no per-route "Python only" count; TEST's
per-route forward counters are the evidence to read before any retirement.

## Mandatory core dependencies: owner lane and plan

| Item | Lane | Plan |
|---|---|---|
| Walks capped by `MOST_WALKED`/200/512 (`resumption.rs:796,981`, `resumption/words.rs:433`, `versions.rs:230`, `waits.rs:66`) | m3fwd | Replace caps with unbounded iterative walks over the indexed link reads; seeded long-chain parity vs Python; tenfold-history guard. |
| `ladder_writes.rs:52`, `contribute.rs:265` byte-range basis citation (`adm-...@range`) | m3fwd | Port Python's range-citation basis validation. |
| `ladder_writes.rs:362` material body beyond the common text form | m3fwd | Port the remaining body forms. |
| `fluid_commands.rs:1156,1199,1341,1356` Magnet comment, managed Turn/Conversation addressing | m3fwd | Native per Python's Magnet/managed rules. |
| `delegate.rs:1622,1647` NEEDS_OFFERS; `outcomes.rs:567` REVIEW_STEP | m3fwd | The door's second pass to `mars.offers()`; review-step dispatch. |
| (REMOVED in this lane: conversation_live 512/64, conversation_whole 512 x2, views thread 512; batch reads with fixed statement counts, so no cap; the statement `BUDGET` consts are test-only) `ops/turn_parts.rs:102` (read-side caps: 512 Turns/versions, 64 linked Turns), `ops/delegated.rs:279` (`_stop_walk`) | m3fwd | Remove each cap with an iterative walk or paging that gives Python's answer for any size; seeded parity over a line/thread larger than the cap. |
| `work_stage.rs:59` a question of git left to git | m3fwd | Native git reading exists (m3ops S5b); close the doubtful answer. |
| `artifacts.rs:1495,1704,2501,2518`, `turns.rs:2083`, `agent_post_decided.rs:554,641`, `message_context.rs:326,355` | m3rest / m5obj | Outside m3fwd's split (object references: m5obj; respond and message context: m3rest). |


fwd( sites in mentis-server: 792; python_says( sites in mentis-ops (the read side): 429; Door::Forward sites: 53

| Class | fwd( sites |
|---|---|
| mandatory core dependency (make native) | 32 |
| compatibility: input shape | 1096 |
| compatibility: grant bridge (retire with X-Mentis-Native-Grant) | 54 |
| compatibility: refusal words | 11 |
| compatibility, obsolete candidate | 9 |
| pass-through (class of the originating guard) | 19 |

## By file

| File | Total | M | C | G | R | O | U |
|---|---|---|---|---|---|---|---|
| ladder_writes.rs | 75 | 2 | 72 | 0 | 1 | 0 | 0 |
| artifacts.rs | 71 | 4 | 64 | 3 | 0 | 0 | 0 |
| turns.rs | 66 | 1 | 58 | 4 | 3 | 0 | 0 |
| delegate.rs | 50 | 2 | 44 | 3 | 1 | 0 | 0 |
| resumption.rs | 49 | 2 | 46 | 0 | 0 | 1 | 0 |
| ops/window/objects.rs | 46 | 0 | 45 | 0 | 0 | 0 | 1 |
| learning.rs | 46 | 0 | 45 | 0 | 0 | 1 | 0 |
| ops/views.rs | 34 | 1 | 30 | 0 | 0 | 0 | 3 |
| ops/find.rs | 31 | 0 | 31 | 0 | 0 | 0 | 0 |
| decisions.rs | 29 | 0 | 29 | 0 | 0 | 0 | 0 |
| inputs.rs | 28 | 0 | 28 | 0 | 0 | 0 | 0 |
| resumption/status.rs | 26 | 0 | 26 | 0 | 0 | 0 | 0 |
| work_api.rs | 26 | 0 | 26 | 0 | 0 | 0 | 0 |
| fills.rs | 25 | 0 | 24 | 0 | 0 | 0 | 1 |
| ops/governance/ladder.rs | 24 | 0 | 24 | 0 | 0 | 0 | 0 |
| outcomes.rs | 23 | 1 | 19 | 2 | 0 | 0 | 1 |
| ops/render_report.rs | 21 | 0 | 18 | 0 | 0 | 0 | 3 |
| session_grant.rs | 21 | 0 | 0 | 20 | 0 | 0 | 1 |
| session_work.rs | 20 | 0 | 0 | 20 | 0 | 0 | 0 |
| fluid_commands.rs | 19 | 4 | 14 | 0 | 0 | 0 | 1 |
| ops/conversation_live.rs | 17 | 2 | 15 | 0 | 0 | 0 | 0 |
| ops/turn_parts.rs | 17 | 1 | 15 | 0 | 0 | 1 | 0 |
| ops/object_reads.rs | 16 | 0 | 16 | 0 | 0 | 0 | 0 |
| agent_post.rs | 16 | 0 | 16 | 0 | 0 | 0 | 0 |
| work_items/workflow.rs | 15 | 0 | 15 | 0 | 0 | 0 | 0 |
| ops/governance/history.rs | 14 | 0 | 14 | 0 | 0 | 0 | 0 |
| agent_post_decided.rs | 14 | 2 | 11 | 0 | 0 | 1 | 0 |
| anchors.rs | 14 | 0 | 11 | 0 | 0 | 3 | 0 |
| ops/consent.rs | 13 | 0 | 13 | 0 | 0 | 0 | 0 |
| resumption/words.rs | 13 | 1 | 12 | 0 | 0 | 0 | 0 |
| versions.rs | 13 | 1 | 11 | 0 | 0 | 1 | 0 |
| ops/governance/facts.rs | 12 | 0 | 12 | 0 | 0 | 0 | 0 |
| ops/governed.rs | 12 | 0 | 12 | 0 | 0 | 0 | 0 |
| ops/window/classify.rs | 12 | 0 | 12 | 0 | 0 | 0 | 0 |
| work_stage.rs | 11 | 1 | 10 | 0 | 0 | 0 | 0 |
| ops/governance/records.rs | 10 | 0 | 10 | 0 | 0 | 0 | 0 |
| ops/hostpath.rs | 10 | 0 | 10 | 0 | 0 | 0 | 0 |
| ops/window/collections.rs | 10 | 0 | 10 | 0 | 0 | 0 | 0 |
| work_items/project.rs | 10 | 0 | 10 | 0 | 0 | 0 | 0 |
| ops/conversation_secondary.rs | 9 | 0 | 9 | 0 | 0 | 0 | 0 |
| ops/conversation_whole.rs | 9 | 2 | 7 | 0 | 0 | 0 | 0 |
| ops/post_search.rs | 9 | 0 | 9 | 0 | 0 | 0 | 0 |
| add_participant.rs | 9 | 0 | 9 | 0 | 0 | 0 | 0 |
| message_context.rs | 8 | 2 | 5 | 0 | 0 | 0 | 1 |
| thread_placement.rs | 8 | 0 | 8 | 0 | 0 | 0 | 0 |
| ops/magnet.rs | 7 | 0 | 7 | 0 | 0 | 0 | 0 |
| ops/topics.rs | 7 | 0 | 7 | 0 | 0 | 0 | 0 |
| ops/vocabulary.rs | 7 | 0 | 7 | 0 | 0 | 0 | 0 |
| resume_intake.rs | 7 | 0 | 5 | 0 | 1 | 1 | 0 |
| summon_participant.rs | 7 | 0 | 5 | 1 | 1 | 0 | 0 |
| work_items/drawer.rs | 7 | 0 | 7 | 0 | 0 | 0 | 0 |
| ops/asked.rs | 6 | 0 | 6 | 0 | 0 | 0 | 0 |
| ops/delegated.rs | 6 | 1 | 5 | 0 | 0 | 0 | 0 |
| ops/stored.rs | 6 | 0 | 6 | 0 | 0 | 0 | 0 |
| ops/working.rs | 6 | 0 | 6 | 0 | 0 | 0 | 0 |
| inspect.rs | 6 | 0 | 6 | 0 | 0 | 0 | 0 |
| work_items/results.rs | 6 | 0 | 6 | 0 | 0 | 0 | 0 |
| workspace_objects.rs | 6 | 0 | 5 | 0 | 1 | 0 | 0 |
| ops/forms.rs | 5 | 0 | 5 | 0 | 0 | 0 | 0 |
| ops/history.rs | 5 | 0 | 5 | 0 | 0 | 0 | 0 |
| contribute.rs | 5 | 1 | 4 | 0 | 0 | 0 | 0 |
| detached.rs | 5 | 0 | 5 | 0 | 0 | 0 | 0 |
| work_routing.rs | 5 | 0 | 3 | 0 | 0 | 0 | 2 |
| ops/acts.rs | 4 | 0 | 4 | 0 | 0 | 0 | 0 |
| ops/governance/authoring.rs | 4 | 0 | 4 | 0 | 0 | 0 | 0 |
| ops/governance/suitability.rs | 4 | 0 | 4 | 0 | 0 | 0 | 0 |
| ops/turn_line.rs | 4 | 0 | 4 | 0 | 0 | 0 | 0 |
| ops/window/posts.rs | 4 | 0 | 4 | 0 | 0 | 0 | 0 |
| change_workflow.rs | 4 | 0 | 3 | 0 | 1 | 0 | 0 |
| work_items.rs | 4 | 0 | 4 | 0 | 0 | 0 | 0 |
| ops/current_work/owed.rs | 3 | 0 | 3 | 0 | 0 | 0 | 0 |
| ops/expectation_states.rs | 3 | 0 | 3 | 0 | 0 | 0 | 0 |
| ops/governance/delivered.rs | 3 | 0 | 3 | 0 | 0 | 0 | 0 |
| ops/owner_decisions.rs | 3 | 0 | 2 | 0 | 0 | 0 | 1 |
| ops/set_changes.rs | 3 | 0 | 3 | 0 | 0 | 0 | 0 |
| agent_post_chose.rs | 3 | 0 | 3 | 0 | 0 | 0 | 0 |
| magnet_scope.rs | 3 | 0 | 2 | 1 | 0 | 0 | 0 |
| review_writes.rs | 3 | 0 | 3 | 0 | 0 | 0 | 0 |
| work_items/kept.rs | 3 | 0 | 3 | 0 | 0 | 0 | 0 |
| ops/continuation.rs | 2 | 0 | 2 | 0 | 0 | 0 | 0 |
| ops/decision_presentation.rs | 2 | 0 | 2 | 0 | 0 | 0 | 0 |
| ops/governance/summaries.rs | 2 | 0 | 2 | 0 | 0 | 0 | 0 |
| agent_post_intake.rs | 2 | 0 | 2 | 0 | 0 | 0 | 0 |
| conversation_interactions.rs | 2 | 0 | 1 | 0 | 1 | 0 | 0 |
| mars/recovery.rs | 2 | 0 | 2 | 0 | 0 | 0 | 0 |
| waits.rs | 2 | 1 | 1 | 0 | 0 | 0 | 0 |
| ops/activity.rs | 1 | 0 | 1 | 0 | 0 | 0 | 0 |
| ops/current_work/relations.rs | 1 | 0 | 1 | 0 | 0 | 0 | 0 |
| ops/evidence.rs | 1 | 0 | 0 | 0 | 0 | 0 | 1 |
| ops/kinds.rs | 1 | 0 | 0 | 0 | 0 | 0 | 1 |
| ops/resolve.rs | 1 | 0 | 0 | 0 | 0 | 0 | 1 |
| ops/window/mod.rs | 1 | 0 | 0 | 0 | 0 | 0 | 1 |
| ops/window/reads.rs | 1 | 0 | 1 | 0 | 0 | 0 | 0 |
| agent_post_reply.rs | 1 | 0 | 1 | 0 | 0 | 0 | 0 |
| follow_ups.rs | 1 | 0 | 0 | 0 | 1 | 0 | 0 |
| governance_writes.rs | 1 | 0 | 1 | 0 | 0 | 0 | 0 |
| regarding.rs | 1 | 0 | 1 | 0 | 0 | 0 | 0 |
| source_write.rs | 1 | 0 | 1 | 0 | 0 | 0 | 0 |

## Mandatory core dependencies (every M site)

| Site | Reason |
|---|---|
| ops/conversation_live.rs:511 | a Conversation with more than 512 linked Turns |
| ops/conversation_live.rs:560 | a Conversation with more than 64 linked Turns |
| ops/conversation_whole.rs:99 | a batch of more than 512 Turns |
| ops/conversation_whole.rs:364 | a batch of more than 512 Turns |
| ops/delegated.rs:279 | awaited work whose wait ends when it stops (`_stop_walk`) |
| ops/turn_parts.rs:102 | a line with more than 512 versions |
| ops/views.rs:1587 | a thread with more than 512 Turns |
| agent_post_decided.rs:554 | a retry of a managed request that may not be carried |
| agent_post_decided.rs:641 | a retry of a request with no Turn |
| artifacts.rs:1495 | an object reference on an asking Turn |
| artifacts.rs:1704 | governing material that draws on held artifacts |
| artifacts.rs:2501 | deleted material, which a Quick Ask's banner notes |
| artifacts.rs:2518 | deleted material, which a Quick Ask's banner notes |
| contribute.rs:265 | an artifact byte-range basis citation |
| delegate.rs:1622 | crate::turns::NEEDS_OFFERS |
| delegate.rs:1647 | crate::turns::NEEDS_OFFERS |
| fluid_commands.rs:1156 | comment on a Magnet Conversation |
| fluid_commands.rs:1199 | comment in a Magnet Conversation |
| fluid_commands.rs:1341 | managed Turn addressing |
| fluid_commands.rs:1356 | managed Conversation addressing |
| ladder_writes.rs:52 | an artifact byte-range basis citation |
| ladder_writes.rs:362 | a material body beyond the common text form |
| message_context.rs:326 | a managed context naming no authored version |
| message_context.rs:355 | the words of a managed request that may not be carried |
| outcomes.rs:567 | REVIEW_STEP |
| resumption/words.rs:433 | a lineage longer than this walks |
| resumption.rs:796 | a continuation line longer than this walks |
| resumption.rs:981 | a wait graph larger than this walks |
| turns.rs:2083 | a part other than text, an anchor, a held artifact or a Turn |
| versions.rs:230 | a line with more than 512 versions |
| waits.rs:66 | a wait graph larger than this walks |
| work_stage.rs:59 | a question of git this reader leaves to git |

## Door::Forward sites

| Site | Reason |
|---|---|
| front/connection.rs:512 | why |
| front/connection.rs:566 | why |
| front/connection.rs:616 | why |
| front/detached_door.rs:91 | why |
| front/detached_door.rs:95 | "body not whole" |
| front/detached_door.rs:102 | "a body that isn't a JSON object" |
| front/detached_door.rs:106 | "a render bundle Python words" |
| front/detached_door.rs:109 | "no writer" |
| front/detached_door.rs:151 | "the write job forwarded" |
| front/detached_door.rs:155 | "the write job panicked" |
| front/door.rs:239 | "framing" |
| front/door.rs:242 | "body not whole" |
| front/door.rs:251 | why |
| front/door.rs:257 | why |
| front/door.rs:283 | "a Magnet scope Python confines" |
| front/door.rs:290 | "corpus" |
| front/door.rs:299 | "transient scope" |
| front/door.rs:314 | why |
| front/door.rs:318 | "repr" |
| front/door.rs:397 | "not owned" |
| front/door.rs:398 | "record unreadable" |
| front/door.rs:402 | "not owned" |
| front/door.rs:417 | "not owned" |
| front/door.rs:418 | "record unreadable" |
| front/door.rs:422 | "not owned" |
| front/door.rs:444 | "not owned" |
| front/door.rs:445 | "record unreadable" |
| front/door.rs:449 | "not owned" |
| front/door.rs:472 | "not owned" |
| front/door.rs:473 | "record unreadable" |
| front/door.rs:477 | "not owned" |
| front/door.rs:495 | "not owned" |
| front/door.rs:496 | "record unreadable" |
| front/door.rs:500 | "not owned" |
| front/door.rs:518 | "not owned" |
| front/door.rs:519 | "record unreadable" |
| front/door.rs:523 | "not owned" |
| front/door.rs:532 | "an organising op the minted grant lacks" |
| front/door.rs:915 | why |
| front/door.rs:1191 | why |
| front/door.rs:1193 | why |
| front/session_door.rs:115 | why |
| front/session_door.rs:119 | "body not whole" |
| front/session_door.rs:154 | "the write job forwarded" |
| front/session_door.rs:161 | "a corpus Python resolves" |
| front/session_door.rs:163 | "no writer" |
| front/session_door.rs:212 | "the write job panicked" |
| front/session_door.rs:271 | "json" |
| front/session_door.rs:278 | "corpus" |
| front/session_door.rs:281 | "a corpus Python resolves" |
| front/session_door.rs:285 | "no session grant held here" |
| front/session_door.rs:290 | "no session grant held here" |
| front/session_door.rs:302 | "a session grant with no identity" |

## All fwd( sites

| Site | Class | Reason |
|---|---|---|
| ops/activity.rs:234 | C | a participant Python raises on |
| ops/acts.rs:150 | C | an act whose `about` isn't JSON |
| ops/acts.rs:155 | C | an act's detail this read held back |
| ops/acts.rs:159 | C | an act whose `detail` isn't JSON |
| ops/acts.rs:171 | C | an act whose `about` isn't a list |
| ops/asked.rs:30 | C | a stored value this can't hold |
| ops/asked.rs:43 | C | a value read as a dict that isn't one |
| ops/asked.rs:95 | C | `in` asked of None |
| ops/asked.rs:96 | C | `in` asked of a number |
| ops/asked.rs:198 | C | an erased body |
| ops/asked.rs:311 | C | a follow-up's request that isn't text |
| ops/consent.rs:169 | C | a non-ASCII letter beside research words |
| ops/consent.rs:351 | C | a non-ASCII Windows workspace, whose case LCMapStringEx folds (not verified) |
| ops/consent.rs:469 | C | no home directory to read |
| ops/consent.rs:598 | C | a consent mode that isn't one |
| ops/consent.rs:607 | C | a workspace that isn't text |
| ops/consent.rs:610 | C | workspaces that aren't a list |
| ops/consent.rs:615 | C | categories that aren't a list |
| ops/consent.rs:668 | C | a repository path that isn't text |
| ops/consent.rs:685 | C | parts that aren't a list |
| ops/consent.rs:692 | C | a part's text that isn't text |
| ops/consent.rs:810 | C | a follow-up's request that isn't text |
| ops/consent.rs:920 | C | a run's workspace that isn't text |
| ops/consent.rs:930 | C | tools that aren't a list |
| ops/continuation.rs:74 | C | an authority whose operations aren't a list |
| ops/continuation.rs:130 | C | a request with no state |
| ops/conversation_live.rs:159 | C | a value this cannot encode |
| ops/conversation_live.rs:160 | C | a value this cannot encode |
| ops/conversation_live.rs:164 | C | an expectation value this cannot read |
| ops/conversation_live.rs:243 | C | a form with no index |
| ops/conversation_live.rs:252 | C | a form with no question |
| ops/conversation_live.rs:491 | C | a linked piece with no answer |
| ops/conversation_live.rs:511 | M | a Conversation with more than 512 linked Turns |
| ops/conversation_live.rs:526 | C | a linked entry that is in no Conversation |
| ops/conversation_live.rs:560 | M | a Conversation with more than 64 linked Turns |
| ops/conversation_live.rs:567 | C | a linked entry that is not a Turn in a Conversation |
| ops/conversation_live.rs:615 | C | a linked Turn body this cannot render exactly |
| ops/conversation_live.rs:624 | C | a linked Turn with a filing, parent, or anchor |
| ops/conversation_live.rs:655 | C | a linked Turn with recovery, discovered work, or an ask |
| ops/conversation_live.rs:697 | C | a linked Turn secondary view this cannot render exactly |
| ops/conversation_live.rs:706 | C | a linked Turn with no home |
| ops/conversation_live.rs:850 | C | procedural material whose body this cannot read |
| ops/conversation_live.rs:932 | C | a procedural field whose name is not text |
| ops/conversation_secondary.rs:193 | C | more Turns than one secondary read answers |
| ops/conversation_secondary.rs:384 | C | more Turns than one fields read answers |
| ops/conversation_secondary.rs:392 | C | a Turn fields value this can't read exactly |
| ops/conversation_secondary.rs:726 | C | a delivery's material this cannot read |
| ops/conversation_secondary.rs:853 | C | an addressee status this cannot read exactly |
| ops/conversation_secondary.rs:1108 | C | an answering reply this cannot read |
| ops/conversation_secondary.rs:1113 | C | a reply's parts that are not a list |
| ops/conversation_secondary.rs:1118 | C | a reply's part that is not an object |
| ops/conversation_secondary.rs:1124 | C | a reply's text that is not text |
| ops/conversation_whole.rs:80 | C | a count past any Conversation |
| ops/conversation_whole.rs:99 | M | a batch of more than 512 Turns |
| ops/conversation_whole.rs:128 | C | a batch this cannot quote as Python does |
| ops/conversation_whole.rs:256 | C | a piece with no answer |
| ops/conversation_whole.rs:264 | C | a piece without its value |
| ops/conversation_whole.rs:301 | C | a Conversation that went |
| ops/conversation_whole.rs:303 | C | a Conversation with no about |
| ops/conversation_whole.rs:364 | M | a batch of more than 512 Turns |
| ops/conversation_whole.rs:392 | C | a batch with too many Turns under it |
| ops/current_work/owed.rs:20 | C | a value this cannot read |
| ops/current_work/owed.rs:33 | C | options that have no length |
| ops/current_work/owed.rs:49 | C | an obligation this does not word |
| ops/current_work/relations.rs:57 | C | a work reference that isn't text |
| ops/decision_presentation.rs:36 | C | decision presentation Python has to read |
| ops/decision_presentation.rs:286 | C | incomplete or unclassified decision presentation |
| ops/delegated.rs:74 | C | a returned artifact whose `about` isn't a list |
| ops/delegated.rs:146 | C | a form that isn't a reference |
| ops/delegated.rs:163 | C | an awaited act whose `about` isn't a list |
| ops/delegated.rs:166 | C | awaited work that isn't a reference |
| ops/delegated.rs:213 | C | no such expectation |
| ops/delegated.rs:279 | M | awaited work whose wait ends when it stops (`_stop_walk`) |
| ops/evidence.rs:1148 | U | &e.to_string( |
| ops/expectation_states.rs:340 | C | a marked-ready with no body |
| ops/expectation_states.rs:437 | C | an expectation with no Turn |
| ops/expectation_states.rs:472 | C | a form that isn't a reference |
| ops/find.rs:291 | C | a short number's text hits |
| ops/find.rs:294 | C | a short substring this index can't spell |
| ops/find.rs:312 | C | a short substring in a Brain without the gram index |
| ops/find.rs:420 | C | a step with no answer |
| ops/find.rs:472 | C | an entry that went between two reads |
| ops/find.rs:474 | C | an entry Python has to read |
| ops/find.rs:482 | C | a body this can't read |
| ops/find.rs:509 | C | a name that isn't text |
| ops/find.rs:511 | C | a name in letters newer than Python's |
| ops/find.rs:541 | C | a stored value this can't read |
| ops/find.rs:583 | C | an identity whose row the door's reads complete |
| ops/find.rs:624 | C | acquired material: R5.2's source scan answers it |
| ops/find.rs:665 | C | resolve answered nothing |
| ops/find.rs:683 | C | a Conversation Python has to read |
| ops/find.rs:686 | C | a body this can't read |
| ops/find.rs:688 | C | a body that isn't an object |
| ops/find.rs:717 | C | a Turn that went between two reads |
| ops/find.rs:719 | C | a Turn Python has to read |
| ops/find.rs:776 | C | no standing |
| ops/find.rs:780 | C | no alias |
| ops/find.rs:782 | C | an alias this can't read |
| ops/find.rs:813 | C | a question in newer letters |
| ops/find.rs:838 | C | a question in newer letters |
| ops/find.rs:850 | C | a needle inside what a deleted Turn reads |
| ops/find.rs:864 | C | a number in other digits |
| ops/find.rs:871 | C | a number past what `int` reads |
| ops/find.rs:911 | C | an indexed entry Python has to read |
| ops/find.rs:914 | C | a body this can't read |
| ops/find.rs:953 | C | words in newer letters |
| ops/find.rs:1012 | C | an indexed Turn with no Conversation |
| ops/find.rs:1039 | C | a matching Turn with a fillable block: the render engine |
| ops/forms.rs:249 | C | a carrier that isn't a reference |
| ops/forms.rs:330 | C | a question that takes other reads |
| ops/forms.rs:387 | C | a question's index that isn't a whole number |
| ops/forms.rs:414 | C | a decision form with no request |
| ops/forms.rs:482 | C | a closed question with no time |
| ops/governance/authoring.rs:46 | C | a definition value this can't hold |
| ops/governance/authoring.rs:277 | C | a body that is not JSON |
| ops/governance/authoring.rs:282 | C | a body that is not an object |
| ops/governance/authoring.rs:345 | C | declared fields that are not a list |
| ops/governance/delivered.rs:66 | C | a delivery source this can't read |
| ops/governance/delivered.rs:213 | C | the delivery index is unusable |
| ops/governance/delivered.rs:254 | C | delivery sources this can't read |
| ops/governance/facts.rs:99 | C | a Kind's field that isn't a name |
| ops/governance/facts.rs:133 | C | a Turn's parts that aren't a list |
| ops/governance/facts.rs:140 | C | a text part that isn't text |
| ops/governance/facts.rs:218 | C | a decline naming what isn't an id |
| ops/governance/facts.rs:404 | C | evidence that isn't a list |
| ops/governance/facts.rs:417 | C | evidence Python can't keep once |
| ops/governance/facts.rs:522 | C | an act's detail this can't hold |
| ops/governance/facts.rs:527 | C | an act's detail that isn't an object |
| ops/governance/facts.rs:623 | C | a cite that isn't text |
| ops/governance/facts.rs:639 | C | a range in another script's digits |
| ops/governance/facts.rs:647 | C | a range past what is counted here |
| ops/governance/facts.rs:664 | C | a file nothing described |
| ops/governance/history.rs:137 | C | a time Python has to read |
| ops/governance/history.rs:235 | C | a scope Python has to show |
| ops/governance/history.rs:243 | C | a source this can't read |
| ops/governance/history.rs:447 | C | a time Python has to read |
| ops/governance/history.rs:452 | C | a standing nothing read |
| ops/governance/history.rs:575 | C | a Persona's name that isn't text |
| ops/governance/history.rs:658 | C | a declaration this can't hold |
| ops/governance/history.rs:802 | C | delivery sources this can't read |
| ops/governance/history.rs:806 | C | delivery sources that aren't a list |
| ops/governance/history.rs:810 | C | a source that isn't an object |
| ops/governance/history.rs:1043 | C | a number in another script |
| ops/governance/history.rs:1048 | C | a limit past what is counted here |
| ops/governance/history.rs:1187 | C | an act's JSON this can't hold |
| ops/governance/history.rs:1484 | C | a question Python has to show |
| ops/governance/ladder.rs:76 | C | a number in another script |
| ops/governance/ladder.rs:143 | C | a delivered tier that isn't text |
| ops/governance/ladder.rs:277 | C | two establishments at one time |
| ops/governance/ladder.rs:287 | C | an establishment with no reason |
| ops/governance/ladder.rs:319 | C | a place whose name isn't text |
| ops/governance/ladder.rs:354 | C | a migration by what isn't an id |
| ops/governance/ladder.rs:372 | C | somebody named by what isn't an id |
| ops/governance/ladder.rs:383 | C | a request replacing what isn't a list |
| ops/governance/ladder.rs:388 | C | a request replacing what isn't an id |
| ops/governance/ladder.rs:417 | C | material that isn't a list |
| ops/governance/ladder.rs:998 | C | an ask's detail this can't hold |
| ops/governance/ladder.rs:1000 | C | an ask's detail that isn't an object |
| ops/governance/ladder.rs:1009 | C | material that isn't an id |
| ops/governance/ladder.rs:1014 | C | material that isn't a list |
| ops/governance/ladder.rs:1018 | C | a request named by what isn't an id |
| ops/governance/ladder.rs:1164 | C | a decline's body that is not an object |
| ops/governance/ladder.rs:1178 | C | a request naming no entry |
| ops/governance/ladder.rs:1182 | C | a request's body that is not an object |
| ops/governance/ladder.rs:1294 | C | a declaration this can't read |
| ops/governance/ladder.rs:1304 | C | proposed words that are not an object |
| ops/governance/ladder.rs:1373 | C | a time Python has to read |
| ops/governance/ladder.rs:1596 | C | a number in another script |
| ops/governance/ladder.rs:1637 | C | what a held file is |
| ops/governance/ladder.rs:1646 | C | a reference that is no entry |
| ops/governance/records.rs:107 | C | a body that is not an object |
| ops/governance/records.rs:122 | C | a body that is not an object |
| ops/governance/records.rs:176 | C | a body that is not JSON |
| ops/governance/records.rs:346 | C | a standing nothing read |
| ops/governance/records.rs:446 | C | a reference the index doesn't hold |
| ops/governance/records.rs:552 | C | somebody this can't read |
| ops/governance/records.rs:556 | C | a body that is not an object |
| ops/governance/records.rs:582 | C | a Conversation this can't read |
| ops/governance/records.rs:586 | C | a body that is not an object |
| ops/governance/records.rs:735 | C | words in newer letters |
| ops/governance/suitability.rs:47 | C | a suitability act's detail that isn't an object |
| ops/governance/suitability.rs:57 | C | a statement named by what isn't an id |
| ops/governance/suitability.rs:67 | C | an act whose `about` isn't a list |
| ops/governance/suitability.rs:178 | C | an act's JSON this can't hold |
| ops/governance/summaries.rs:28 | C | record summaries this can't read |
| ops/governance/summaries.rs:151 | C | earlier summaries that aren't a list |
| ops/governed.rs:260 | C | a value Python has to show itself |
| ops/governed.rs:285 | C | a cursor in another script's digits |
| ops/governed.rs:319 | C | a Kind's field that isn't a name |
| ops/governed.rs:340 | C | a Kind's fields this can't read |
| ops/governed.rs:356 | C | something named here that Python can't read |
| ops/governed.rs:393 | C | a name that isn't text |
| ops/governed.rs:456 | C | a question in newer letters |
| ops/governed.rs:644 | C | words in newer letters |
| ops/governed.rs:847 | C | somebody this can't read |
| ops/governed.rs:886 | C | a Persona's name that isn't text |
| ops/governed.rs:887 | C | a Persona's name this can't read |
| ops/governed.rs:1118 | C | an alias this can't read |
| ops/history.rs:144 | C | a limit over what one read returns here |
| ops/history.rs:182 | C | an act this can't read |
| ops/history.rs:219 | C | an actor this can't read |
| ops/history.rs:264 | C | an entry this can't read |
| ops/history.rs:381 | C | a Turn this can't read |
| ops/hostpath.rs:152 | C | a path with a NUL in it |
| ops/hostpath.rs:155 | C | a relative path, which Python resolves where it runs |
| ops/hostpath.rs:163 | C | a non-ASCII Windows path, whose case LCMapStringEx folds (not verified) |
| ops/hostpath.rs:287 | C | a path that isn't Unicode |
| ops/hostpath.rs:349 | C | a path through too many links |
| ops/hostpath.rs:410 | C | a Windows path that doesn't resolve to its end (`_readlink_deep`, not verified) |
| ops/hostpath.rs:415 | C | a path Windows refuses to resolve |
| ops/hostpath.rs:432 | C | a path Windows refuses to resolve |
| ops/hostpath.rs:487 | C | no HOME to read |
| ops/hostpath.rs:496 | C | no USERPROFILE to read |
| ops/kinds.rs:141 | U | &error.to_string( |
| ops/magnet.rs:670 | C | a participant whose alias this can't read |
| ops/magnet.rs:685 | C | a post this can't read |
| ops/magnet.rs:698 | C | a text part whose text isn't text |
| ops/magnet.rs:710 | C | a post this can't read |
| ops/magnet.rs:716 | C | a post body this can't read |
| ops/magnet.rs:726 | C | a text part whose text isn't text |
| ops/magnet.rs:810 | C | a post this read didn't hold |
| ops/object_reads.rs:77 | C | an id to show in other words |
| ops/object_reads.rs:84 | C | a post that went between two reads |
| ops/object_reads.rs:86 | C | a post Python has to read |
| ops/object_reads.rs:89 | C | a body this can't read |
| ops/object_reads.rs:109 | C | a body that isn't an object |
| ops/object_reads.rs:115 | C | parts that aren't a list |
| ops/object_reads.rs:131 | C | a reference field that isn't text |
| ops/object_reads.rs:166 | C | objects answered nothing |
| ops/object_reads.rs:211 | C | no bundle to read with |
| ops/object_reads.rs:301 | C | no post's parts |
| ops/object_reads.rs:303 | C | more references than one read takes |
| ops/object_reads.rs:329 | C | no position |
| ops/object_reads.rs:401 | C | a held file this can't read |
| ops/object_reads.rs:422 | C | no description |
| ops/object_reads.rs:426 | C | a description with no state |
| ops/object_reads.rs:433 | C | held with no digest |
| ops/owner_decisions.rs:86 | U | &error.to_string( |
| ops/owner_decisions.rs:175 | C | a question this can't read |
| ops/owner_decisions.rs:194 | C | a reply that isn't text |
| ops/post_search.rs:124 | C | a body that isn't an object |
| ops/post_search.rs:130 | C | parts that aren't a list |
| ops/post_search.rs:135 | C | a part that isn't an object |
| ops/post_search.rs:145 | C | a part's text that isn't text |
| ops/post_search.rs:250 | C | a post Python has to read |
| ops/post_search.rs:253 | C | a body this can't read |
| ops/post_search.rs:303 | C | a needle whose case only `re` can say |
| ops/post_search.rs:312 | C | no start |
| ops/post_search.rs:320 | C | no page |
| ops/render_report.rs:481 | C | an about that isn't a list |
| ops/render_report.rs:486 | C | an about row that isn't an object |
| ops/render_report.rs:492 | C | about ids that aren't a list |
| ops/render_report.rs:497 | C | an about id that isn't text |
| ops/render_report.rs:547 | C | no kinds |
| ops/render_report.rs:559 | U | &format!("the about reads: {e} |
| ops/render_report.rs:590 | C | an about row short of a field |
| ops/render_report.rs:625 | C | warnings past what this holds |
| ops/render_report.rs:626 | C | too many warnings |
| ops/render_report.rs:647 | C | a build identity |
| ops/render_report.rs:650 | C | a build identity that isn't an object |
| ops/render_report.rs:690 | U | &why.to_string( |
| ops/render_report.rs:693 | C | a report this can't read |
| ops/render_report.rs:735 | C | a NUL, which only Python's engine can say what it does with |
| ops/render_report.rs:752 | U | &why.to_string( |
| ops/render_report.rs:755 | C | a report this can't read |
| ops/render_report.rs:804 | C | a count past what this holds |
| ops/render_report.rs:1069 | C | a block name Python would spell differently |
| ops/render_report.rs:1095 | C | a value this door doesn't coerce |
| ops/render_report.rs:1112 | C | a NUL, which only Python's engine can say what it does with |
| ops/render_report.rs:1125 | C | a draft whose written choices only Python reads |
| ops/resolve.rs:338 | U | what |
| ops/set_changes.rs:72 | C | a `since` Python has to show itself |
| ops/set_changes.rs:247 | C | an interpretation, which reads the words it quotes |
| ops/set_changes.rs:259 | C | somebody this can't read |
| ops/stored.rs:86 | C | a string this can't read |
| ops/stored.rs:104 | C | a list that isn't one |
| ops/stored.rs:171 | C | a body that is true to Python and not an object |
| ops/stored.rs:179 | C | a body that isn't an object |
| ops/stored.rs:217 | C | a value this can't read |
| ops/stored.rs:228 | C | a value that isn't text |
| ops/topics.rs:72 | C | a question in letters newer than Python's table |
| ops/topics.rs:102 | C | a deleted Topic this can't read |
| ops/topics.rs:110 | C | a Topic whose name is not text |
| ops/topics.rs:113 | C | a name in letters newer than Python's table |
| ops/topics.rs:137 | C | a Conversation whose name is not text |
| ops/topics.rs:155 | C | a Conversation whose body can't be read here |
| ops/topics.rs:159 | C | a Conversation whose name is not text |
| ops/turn_line.rs:30 | C | a reference field that isn't plain text |
| ops/turn_line.rs:39 | C | words this can't read |
| ops/turn_line.rs:43 | C | words that aren't text |
| ops/turn_line.rs:77 | C | a text part whose text isn't text |
| ops/turn_parts.rs:63 | C | a version's body that is not an object |
| ops/turn_parts.rs:68 | C | a version's parts that are not a list |
| ops/turn_parts.rs:102 | M | a line with more than 512 versions |
| ops/turn_parts.rs:141 | C | a deletion's body that is not an object |
| ops/turn_parts.rs:198 | C | a link's body that is not an object |
| ops/turn_parts.rs:331 | C | a filing's destination this can't read |
| ops/turn_parts.rs:336 | C | a destination's body that is not an object |
| ops/turn_parts.rs:346 | C | a deletion's body that is not an object |
| ops/turn_parts.rs:449 | C | a recovery's detail that is not an object |
| ops/turn_parts.rs:456 | C | a recovery's evidence that is not an object |
| ops/turn_parts.rs:459 | O | a recovery by nobody |
| ops/turn_parts.rs:516 | C | a reply cycle with nothing in it |
| ops/turn_parts.rs:519 | C | a reply chain deeper than 512 Turns |
| ops/turn_parts.rs:536 | C | a Turn's part that is not an object |
| ops/turn_parts.rs:542 | C | an anchor part naming nothing |
| ops/turn_parts.rs:560 | C | an anchor this can't resolve |
| ops/turn_parts.rs:597 | C | an artifact part, with no Brain to look in |
| ops/views.rs:46 | C | a body this cannot read |
| ops/views.rs:51 | C | a body that is not an object |
| ops/views.rs:56 | C | a field that is not text |
| ops/views.rs:189 | C | a Conversation version this cannot read |
| ops/views.rs:196 | C | a Conversation with no name |
| ops/views.rs:242 | C | a field that is not text |
| ops/views.rs:294 | C | a Topic version this cannot read |
| ops/views.rs:299 | C | a Topic missing a field |
| ops/views.rs:415 | C | an entry that is not a Turn |
| ops/views.rs:507 | C | an answering reply that isn't an id |
| ops/views.rs:529 | C | an answering reply this cannot read |
| ops/views.rs:531 | C | an answering reply this cannot read |
| ops/views.rs:537 | C | a reply's parts that are not a list |
| ops/views.rs:542 | C | a reply's part that is not an object |
| ops/views.rs:548 | C | a reply's text that is not text |
| ops/views.rs:721 | C | a value this cannot encode |
| ops/views.rs:780 | U | why |
| ops/views.rs:793 | U | why |
| ops/views.rs:880 | C | a later version asked by its own id |
| ops/views.rs:886 | C | a Turn without a list of addressees |
| ops/views.rs:892 | C | an addressee that isn't an id |
| ops/views.rs:904 | C | a Turn's line this can't read |
| ops/views.rs:910 | C | a Turn without a list of parts |
| ops/views.rs:934 | C | a Turn in no Conversation |
| ops/views.rs:985 | U | why |
| ops/views.rs:1000 | C | a returned artifact, with no Brain to look in |
| ops/views.rs:1008 | C | a returned artifact this can't describe |
| ops/views.rs:1024 | C | anchors on a Turn this can't list |
| ops/views.rs:1128 | C | a version without a list of parts |
| ops/views.rs:1145 | C | a Turn with no standing |
| ops/views.rs:1416 | C | an unassigned request with no Turn |
| ops/views.rs:1434 | C | a resumable request on a Turn that isn't plain |
| ops/views.rs:1587 | M | a thread with more than 512 Turns |
| ops/views.rs:1830 | C | a form that isn't a reference |
| ops/vocabulary.rs:182 | C | a definition with no version |
| ops/vocabulary.rs:208 | C | a Kind whose name isn't text |
| ops/vocabulary.rs:210 | C | a definition named other than its Kind |
| ops/vocabulary.rs:257 | C | a Kind whose name isn't text |
| ops/vocabulary.rs:285 | C | a superseding relation with no name |
| ops/vocabulary.rs:288 | C | no relation declares the superseding role |
| ops/vocabulary.rs:305 | C | a proposing relation with no name |
| ops/window/classify.rs:115 | C | an act this can't read |
| ops/window/classify.rs:126 | C | an act's detail that isn't an object |
| ops/window/classify.rs:138 | C | a list of people that isn't a list |
| ops/window/classify.rs:159 | C | a carrier that isn't in a list |
| ops/window/classify.rs:203 | C | an event's data that isn't an object |
| ops/window/classify.rs:224 | C | an event that isn't a word |
| ops/window/classify.rs:286 | C | a body that isn't an object |
| ops/window/classify.rs:373 | C | a request that isn't an id |
| ops/window/classify.rs:388 | C | a delegation to something that isn't an id |
| ops/window/classify.rs:565 | C | a body this can't read |
| ops/window/classify.rs:586 | C | a request that isn't an id |
| ops/window/classify.rs:689 | C | a body this can't read |
| ops/window/collections.rs:97 | C | a cursor to show in other words |
| ops/window/collections.rs:108 | C | a cursor to show in other words |
| ops/window/collections.rs:119 | C | a cursor's time that Python has to read |
| ops/window/collections.rs:124 | C | a cursor's place past what a row can hold |
| ops/window/collections.rs:127 | C | a cursor's place in other digits |
| ops/window/collections.rs:256 | C | an id to show in other words |
| ops/window/collections.rs:357 | C | an id to show in other words |
| ops/window/collections.rs:388 | C | a Topic to show in other words |
| ops/window/collections.rs:417 | C | a later version of a Conversation |
| ops/window/collections.rs:600 | C | an id to show in other words |
| ops/window/mod.rs:158 | U | &format!("the bundle can't be read: {error} |
| ops/window/objects.rs:114 | C | a body this can't read |
| ops/window/objects.rs:119 | C | a body that isn't an object |
| ops/window/objects.rs:124 | C | parts that aren't a list |
| ops/window/objects.rs:221 | C | an admission this can't read |
| ops/window/objects.rs:371 | C | what a run returned, in a shape this can't read |
| ops/window/objects.rs:397 | C | a held file this can't read yet |
| ops/window/objects.rs:438 | C | a held file this can't ask about |
| ops/window/objects.rs:470 | C | a reference nothing read ahead of it |
| ops/window/objects.rs:482 | C | an admission's body that isn't an object |
| ops/window/objects.rs:495 | C | an envelope that isn't an object |
| ops/window/objects.rs:533 | C | a held locator that names no digest |
| ops/window/objects.rs:615 | C | a part's text that has no length |
| ops/window/objects.rs:656 | U | &why.to_string( |
| ops/window/objects.rs:658 | C | the bundle's answer doesn't read |
| ops/window/objects.rs:661 | C | the bundle returned a malformed extraction |
| ops/window/objects.rs:691 | C | a field the chip's rule reads that isn't text |
| ops/window/objects.rs:768 | C | an object that isn't an object |
| ops/window/objects.rs:776 | C | a chip that isn't text |
| ops/window/objects.rs:785 | C | a name in letters newer than Python's table |
| ops/window/objects.rs:845 | C | an object's part that isn't a number |
| ops/window/objects.rs:852 | C | an object whose key isn't text |
| ops/window/objects.rs:885 | C | an object that isn't an object |
| ops/window/objects.rs:917 | C | an object's ref that isn't text |
| ops/window/objects.rs:1208 | C | a line with no versions |
| ops/window/objects.rs:1319 | C | a homed post with no line |
| ops/window/objects.rs:1422 | C | a part in other digits |
| ops/window/objects.rs:1426 | C | a part past what an object can have |
| ops/window/objects.rs:1447 | C | an address to show in other words |
| ops/window/objects.rs:1634 | C | an id to show in other words |
| ops/window/objects.rs:1665 | C | an id to show in other words |
| ops/window/objects.rs:1677 | C | a post with no line |
| ops/window/objects.rs:1744 | C | a post with no line |
| ops/window/objects.rs:1776 | C | a post with no line |
| ops/window/objects.rs:1804 | C | a version that isn't in its line |
| ops/window/objects.rs:1867 | C | an object that isn't an object |
| ops/window/objects.rs:1902 | C | a part past what this holds |
| ops/window/objects.rs:1904 | C | a part that isn't a number |
| ops/window/objects.rs:1940 | C | a key to show in other words |
| ops/window/objects.rs:2001 | C | a format that isn't text |
| ops/window/objects.rs:2006 | C | formats that aren't a list |
| ops/window/objects.rs:2019 | C | an object with no kind |
| ops/window/objects.rs:2025 | C | an object's ref that isn't text |
| ops/window/objects.rs:2065 | C | an object's `is` that isn't an object |
| ops/window/objects.rs:2070 | C | a listing with no post |
| ops/window/objects.rs:2073 | C | a listing with no address |
| ops/window/objects.rs:2181 | C | a read that isn't a conversation's page |
| ops/window/posts.rs:71 | C | a post's body that isn't an object |
| ops/window/posts.rs:241 | C | a post this read didn't hold |
| ops/window/posts.rs:244 | C | a deleted post this can't read |
| ops/window/posts.rs:247 | C | a body this can't read |
| ops/window/reads.rs:252 | C | a name that isn't text |
| ops/working.rs:91 | C | a `picked_up_under` that isn't text |
| ops/working.rs:605 | C | workers that aren't a list |
| ops/working.rs:654 | C | a run's member this can't read |
| ops/working.rs:660 | C | a run whose workers the front doesn't hold |
| ops/working.rs:702 | C | a run's end or start that isn't there |
| ops/working.rs:710 | C | an open run's start that isn't there |
| add_participant.rs:121 | C | a version line with a superseded link (history's own walk) |
| add_participant.rs:147 | C | a Participant version with no text alias |
| add_participant.rs:151 | C | a Participant with no version |
| add_participant.rs:171 | C | a renamed Participant whose names Python folds |
| add_participant.rs:354 | C | a Brain without the Participant Kind |
| add_participant.rs:358 | C | a Brain whose establishing relation is Python's |
| add_participant.rs:473 | C | an operation key's record this can't read |
| add_participant.rs:492 | C | an operation key without its result |
| add_participant.rs:525 | C | a participant for something that is no Conversation |
| agent_post.rs:605 | C | Magnet claims Python words |
| agent_post.rs:734 | C | a placement body this can't read |
| agent_post.rs:1018 | C | a relation the record doesn't define |
| agent_post.rs:1082 | C | an operation key's record this can't read |
| agent_post.rs:1101 | C | an operation key without its result |
| agent_post.rs:1194 | C | governed material Python judges |
| agent_post.rs:1286 | C | a consent Python words or judges |
| agent_post.rs:1732 | C | address continuation refusal |
| agent_post.rs:2183 | C | a later version of a Conversation |
| agent_post.rs:2212 | C | an author who is not a current Participant |
| agent_post.rs:2216 | C | an addressee who is not a current Participant |
| agent_post.rs:2222 | C | a Topic that isn't of this Conversation |
| agent_post.rs:2226 | C | no contribution Kind |
| agent_post.rs:2233 | C | a Kind whose fields don't hold a Turn |
| agent_post.rs:2237 | C | a Kind's fields this can't read |
| agent_post.rs:2244 | C | a reply to something that isn't a Turn |
| agent_post_chose.rs:158 | C | options Python reads its own way |
| agent_post_chose.rs:181 | C | an option without a label |
| agent_post_chose.rs:252 | C | a lapse whose reason isn't text |
| agent_post_decided.rs:110 | C | a decision asked of something that isn't a reference |
| agent_post_decided.rs:123 | C | a reconsideration without a list of findings |
| agent_post_decided.rs:128 | C | a finding that isn't a reference |
| agent_post_decided.rs:134 | C | options Python reads its own way |
| agent_post_decided.rs:146 | C | an option that isn't an object |
| agent_post_decided.rs:341 | C | a reconsideration without the Turn it came from |
| agent_post_decided.rs:418 | C | a pursued finding that isn't a request |
| agent_post_decided.rs:440 | O | a pursued finding recorded nowhere |
| agent_post_decided.rs:554 | M | a retry of a managed request that may not be carried |
| agent_post_decided.rs:561 | C | a retry by a carrier the request no longer names |
| agent_post_decided.rs:585 | C | a requirement that isn't text |
| agent_post_decided.rs:589 | C | requirements that aren't a list |
| agent_post_decided.rs:610 | C | constraints that aren't an object |
| agent_post_decided.rs:641 | M | a retry of a request with no Turn |
| agent_post_intake.rs:70 | C | a consent Python words or judges |
| agent_post_intake.rs:104 | C | a replied-to request that isn't an id |
| agent_post_reply.rs:379 | C | governed material that isn't a reference |
| anchors.rs:174 | C | a Kind the record doesn't define |
| anchors.rs:301 | C | a Turn version with no line |
| anchors.rs:334 | C | parts that aren't a list |
| anchors.rs:349 | C | a part that isn't an object |
| anchors.rs:364 | C | a part's text that isn't text |
| anchors.rs:533 | C | an anchor's answer with no anchor |
| anchors.rs:541 | C | an anchor whose view Python has to say |
| anchors.rs:573 | O | a bar nobody set |
| anchors.rs:624 | O | a bar nobody set |
| anchors.rs:656 | C | a reaction whose anchor is in no Turn |
| anchors.rs:680 | C | a reaction change Python has to read |
| anchors.rs:773 | O | a deletion nobody made |
| anchors.rs:792 | C | a because that isn't text |
| anchors.rs:850 | C | a deep dive's words that aren't text |
| artifacts.rs:215 | C | an act whose `about` isn't a list |
| artifacts.rs:223 | C | an act whose `about` isn't a list |
| artifacts.rs:232 | C | an act whose `detail` isn't an object |
| artifacts.rs:242 | C | a detail value that isn't text |
| artifacts.rs:641 | C | a Conversation's Turns this can't read |
| artifacts.rs:735 | C | presented Turn parts that aren't a list |
| artifacts.rs:737 | C | a presented Turn body that isn't an object |
| artifacts.rs:752 | C | a presented Turn part whose text isn't text |
| artifacts.rs:793 | C | an act this can't read |
| artifacts.rs:889 | C | an entry body this can't read |
| artifacts.rs:906 | C | an anchor basis whose source Python checks |
| artifacts.rs:1003 | C | an entry `presented` reads its own way |
| artifacts.rs:1006 | C | a presented body this can't read |
| artifacts.rs:1039 | C | parts that aren't a list |
| artifacts.rs:1041 | C | a Turn body that isn't an object |
| artifacts.rs:1055 | C | an admission body that isn't an object |
| artifacts.rs:1065 | C | an envelope that isn't an object |
| artifacts.rs:1075 | C | a held admission naming no digest |
| artifacts.rs:1157 | C | an admission body that isn't an object |
| artifacts.rs:1161 | C | an envelope that isn't an object |
| artifacts.rs:1166 | C | an observation that isn't an object |
| artifacts.rs:1199 | C | a collection declaration this can't read |
| artifacts.rs:1203 | C | a collection declaration naming no connector |
| artifacts.rs:1207 | C | a collection declaration with no name |
| artifacts.rs:1258 | C | a repr this can't spell |
| artifacts.rs:1270 | C | an expectation whose detail isn't an object |
| artifacts.rs:1273 | C | a question of a decision form |
| artifacts.rs:1466 | C | a Turn reference that isn't text |
| artifacts.rs:1495 | M | an object reference on an asking Turn |
| artifacts.rs:1655 | C | an expectation whose detail isn't an object |
| artifacts.rs:1685 | C | a request that waits on other work |
| artifacts.rs:1704 | M | governing material that draws on held artifacts |
| artifacts.rs:1711 | C | an offered ref that isn't text |
| artifacts.rs:1740 | C | an offered ref that isn't text |
| artifacts.rs:1752 | C | an artifact fact an f-string would spell |
| artifacts.rs:1850 | C | a Kind definition this can't read |
| artifacts.rs:1874 | C | a link body this can't read |
| artifacts.rs:1897 | C | a draws-on body that isn't an object |
| artifacts.rs:2067 | C | an attachment no longer on the Turn it came in on |
| artifacts.rs:2258 | C | an entry deleted by a record this can't read |
| artifacts.rs:2395 | C | a restriction of something that is not a request |
| artifacts.rs:2441 | C | a held blob that isn't a file |
| artifacts.rs:2448 | C | a held blob this can't stat |
| artifacts.rs:2459 | C | a held blob this can't read |
| artifacts.rs:2475 | C | an acquired admission a run returned or a person attached |
| artifacts.rs:2501 | M | deleted material, which a Quick Ask's banner notes |
| artifacts.rs:2518 | M | deleted material, which a Quick Ask's banner notes |
| artifacts.rs:2555 | C | an acquired admission neither held nor purged |
| artifacts.rs:2569 | C | a collection named by something other than text |
| artifacts.rs:2623 | C | a claimed media type that isn't text |
| artifacts.rs:2649 | C | a claimed media type this can't read as Python does |
| artifacts.rs:2694 | C | a held blob this can't read |
| artifacts.rs:2698 | C | a held blob this can't stat |
| artifacts.rs:2751 | C | an argument `str()` would spell |
| artifacts.rs:2841 | G | a grant naming no participant |
| artifacts.rs:3038 | C | a held blob this can't read |
| artifacts.rs:3041 | C | a held blob that doesn't hash to its name |
| artifacts.rs:3115 | C | no `produced` relation |
| artifacts.rs:3161 | C | a held blob that doesn't hash to its name |
| artifacts.rs:3165 | C | a blob path with no folder |
| artifacts.rs:3168 | C | a blob folder this can't make |
| artifacts.rs:3186 | C | a blob this can't write |
| artifacts.rs:3193 | C | a blob this can't put in place |
| artifacts.rs:3205 | G | a grant naming no participant |
| artifacts.rs:3227 | C | base64 Python's decoder reads its own way |
| artifacts.rs:3239 | C | a claim that isn't text |
| artifacts.rs:3250 | C | a because that isn't text |
| artifacts.rs:3255 | G | a grant whose request isn't an expectation |
| artifacts.rs:3258 | C | a request expectation_state reads its own way |
| artifacts.rs:3261 | C | no `produced` relation |
| artifacts.rs:3265 | C | bytes that arrived as other than they were sent |
| change_workflow.rs:266 | R | change_workflow not admitted by the authority in force |
| change_workflow.rs:294 | C | an expectation Python diagnoses |
| change_workflow.rs:417 | C | a because argument Python diagnoses |
| change_workflow.rs:471 | C | a workflow argument Python diagnoses |
| contribute.rs:198 | C | a ladder relation the record doesn't define |
| contribute.rs:235 | C | a material Kind the record doesn't define |
| contribute.rs:241 | C | a material Kind whose ladder declaration differs |
| contribute.rs:265 | M | an artifact byte-range basis citation |
| contribute.rs:429 | C | no Contributions Conversation yet (opened once per Brain) |
| conversation_interactions.rs:49 | C | an anchor named by something other than text |
| conversation_interactions.rs:63 | R | an interaction not admitted by the authority in force |
| decisions.rs:504 | C | JSON text json.loads reads and this can't hold |
| decisions.rs:839 | C | several unknown approval keys, which Python lists in a set's order |
| decisions.rs:946 | C | a decision form asked under no request |
| decisions.rs:957 | C | a question index too large |
| decisions.rs:959 | C | a question index that isn't a whole number |
| decisions.rs:971 | C | a form question without a state |
| decisions.rs:1019 | C | a form question the record doesn't hold |
| decisions.rs:1065 | C | an approval for something that isn't a request |
| decisions.rs:1072 | C | an approval without its questions |
| decisions.rs:1076 | C | an existing approval without a form identity |
| decisions.rs:1106 | C | an approval without a supported mode |
| decisions.rs:1130 | C | an earlier claim's approval, read incompletely |
| decisions.rs:1227 | C | a result post in no Conversation |
| decisions.rs:1230 | C | a deleted result post, whose refusal is Python's |
| decisions.rs:1244 | C | a waiting form in no Conversation |
| decisions.rs:1356 | C | supporting this can't read |
| decisions.rs:1369 | C | a commit reference str() would spell |
| decisions.rs:1399 | C | steps this can't read |
| decisions.rs:1491 | C | a waiting approval form, whose questions Python draws |
| decisions.rs:1501 | C | a form question without a whole-number index |
| decisions.rs:1504 | C | a form question without a whole-number index |
| decisions.rs:1512 | C | a waiting form whose questions have a later word |
| decisions.rs:1515 | C | a form question with no `because` |
| decisions.rs:1535 | C | a waiting form in no Conversation |
| decisions.rs:1582 | C | an `on` `str()` would spell |
| decisions.rs:1604 | C | a deleted post, whose refusal is Python's |
| decisions.rs:1634 | C | a because that isn't text |
| decisions.rs:1645 | C | a request that isn't an expectation (expectation_state raises) |
| decisions.rs:1800 | C | a decision answer that isn't an object |
| delegate.rs:82 | G | a grant naming no Conversation |
| delegate.rs:85 | G | a session naming a Conversation with none of its own |
| delegate.rs:194 | C | an argument Python words |
| delegate.rs:311 | G | a supersession line this can't read |
| delegate.rs:384 | C | a declared repository path that isn't text |
| delegate.rs:395 | C | an act whose `at` isn't a number |
| delegate.rs:403 | C | an activity label that isn't text |
| delegate.rs:426 | C | an incomplete return this can't read |
| delegate.rs:433 | C | an incomplete return this can't word |
| delegate.rs:442 | C | uncommitted changes this can't count |
| delegate.rs:452 | C | uncommitted changes with no root |
| delegate.rs:464 | C | an unverified return with no reason |
| delegate.rs:477 | C | a background task titled by something odd |
| delegate.rs:481 | C | a background task named by something odd |
| delegate.rs:567 | R | delegate not admitted by the authority in force |
| delegate.rs:626 | C | a run whose request the record does not hold |
| delegate.rs:670 | C | a Participant this can't read |
| delegate.rs:674 | C | a renamed Participant, read as its later version |
| delegate.rs:679 | C | a Participant described by something that isn't text |
| delegate.rs:708 | C | a pursuit the record does not hold |
| delegate.rs:715 | C | an origin that is not a request |
| delegate.rs:777 | C | a requirement that isn't a name |
| delegate.rs:783 | C | requirements that aren't a list |
| delegate.rs:822 | C | an execution mode that isn't text |
| delegate.rs:840 | C | a brief whose letters Python folds its own way |
| delegate.rs:872 | C | an activity keyed by something that isn't text |
| delegate.rs:915 | C | an activity's Persona named by something odd |
| delegate.rs:943 | C | a Discipline pinned by something that isn't an id |
| delegate.rs:959 | C | an activity's Disciplines that aren't a list |
| delegate.rs:968 | C | a Persona named by something that isn't an id |
| delegate.rs:1004 | C | governing material named by something that isn't an id |
| delegate.rs:1009 | C | governing material that isn't a list |
| delegate.rs:1053 | C | governing material Python refuses in its own words |
| delegate.rs:1091 | C | an artifact named by something that isn't a reference |
| delegate.rs:1099 | C | artifacts that aren't a list |
| delegate.rs:1117 | C | a reference that isn't an id |
| delegate.rs:1153 | C | a deleted post Python refuses in its own words |
| delegate.rs:1292 | C | a constraint's basis that isn't text |
| delegate.rs:1346 | C | a constraint's basis Python refuses in its own words |
| delegate.rs:1577 | C | a Conversation named by something that isn't an id |
| delegate.rs:1622 | M | crate::turns::NEEDS_OFFERS |
| delegate.rs:1647 | M | crate::turns::NEEDS_OFFERS |
| delegate.rs:1746 | C | a restriction's reason that isn't text |
| delegate.rs:1749 | C | a restriction that says no why, which Python refuses in its own way |
| delegate.rs:1755 | C | a because that isn't text |
| delegate.rs:1816 | C | a because that isn't text |
| delegate.rs:1949 | C | a Conversation named by something that isn't an id |
| delegate.rs:1959 | C | an expectation kind that isn't text |
| delegate.rs:1970 | C | a Topic named by something that isn't an id |
| delegate.rs:1975 | C | Topics that aren't a list |
| detached.rs:50 | C | no such expectation, which Python words |
| detached.rs:130 | C | no random token could be had |
| detached.rs:235 | C | a report that isn't an object |
| detached.rs:245 | C | an armed operation with no token digest |
| detached.rs:260 | C | an armed operation this can't place |
| fills.rs:55 | U | why |
| fills.rs:56 | C | a read inside the job that failed |
| fills.rs:109 | C | a part that isn't a whole number |
| fills.rs:131 | C | a replaced answer named by something other than its id |
| fills.rs:134 | C | replaces that `list()` would spell its own way |
| fills.rs:181 | C | a Kind the record doesn't define |
| fills.rs:207 | C | a set's part Python compares its own way |
| fills.rs:328 | C | a replaced answer whose field isn't a name |
| fills.rs:460 | C | an answer under its own conversation key (anchors.keyed) |
| fills.rs:494 | C | addressees that aren't a list |
| fills.rs:546 | C | an answer whose recorded_at isn't a number |
| fills.rs:587 | C | a moment Python spells its own way |
| fills.rs:647 | C | an about that `str()` would spell |
| fills.rs:764 | C | a Turn whose parts aren't a list |
| fills.rs:776 | C | a timer reference whose line Python walks |
| fills.rs:814 | C | an expectation state Python words |
| fills.rs:817 | C | an expectation state Python words |
| fills.rs:889 | C | a block type Python spells its own way |
| fills.rs:957 | C | a start time Python formats its own way |
| fills.rs:962 | C | a moment Python spells its own way |
| fills.rs:1072 | C | a mark under its own conversation key (anchors.keyed) |
| fills.rs:1287 | C | a passage offset beyond what Rust counts |
| fills.rs:1504 | C | a set's part Python compares its own way |
| fills.rs:1562 | C | own words Python counts its own way |
| fills.rs:1601 | C | own words Python reads its own way |
| fluid_commands.rs:282 | C | an operation key's record this can't read |
| fluid_commands.rs:300 | C | an operation key without its result |
| fluid_commands.rs:351 | C | a field that isn't text |
| fluid_commands.rs:726 | C | non-string field in filing |
| fluid_commands.rs:856 | C | non-string because on unfile |
| fluid_commands.rs:990 | C | a passage value this can't spell |
| fluid_commands.rs:1022 | C | a bar this door doesn't set |
| fluid_commands.rs:1064 | C | an anchor's answer with no anchor |
| fluid_commands.rs:1105 | C | a body this can't spell |
| fluid_commands.rs:1156 | M | comment on a Magnet Conversation |
| fluid_commands.rs:1167 | C | a comment's conversation that isn't text |
| fluid_commands.rs:1199 | M | comment in a Magnet Conversation |
| fluid_commands.rs:1214 | C | a comment the post door doesn't take |
| fluid_commands.rs:1221 | U | why |
| fluid_commands.rs:1222 | C | a comment the post door can't finish |
| fluid_commands.rs:1341 | M | managed Turn addressing |
| fluid_commands.rs:1356 | M | managed Conversation addressing |
| fluid_commands.rs:1379 | C | non-string because in address |
| fluid_commands.rs:1409 | C | an addressed Turn this can't present |
| follow_ups.rs:21 | R | attach_follow_up not admitted by the authority in force |
| governance_writes.rs:207 | C | an arrival here |
| inputs.rs:54 | C | an entry whose recorded_at isn't a number |
| inputs.rs:96 | C | a list of references holding something else |
| inputs.rs:100 | C | references that aren't a list |
| inputs.rs:119 | C | an answer whose field this can't key |
| inputs.rs:139 | C | a marked-ready whose answers aren't a list |
| inputs.rs:182 | C | a Conversation this run may not act in (its place refusal) |
| inputs.rs:204 | C | a wait naming its set by something odd |
| inputs.rs:222 | C | a part too large to compare |
| inputs.rs:226 | C | a part too large to compare |
| inputs.rs:229 | C | a part Python compares as a number |
| inputs.rs:250 | C | a run whose Participant the record doesn't hold as one |
| inputs.rs:285 | C | a Turn whose parts aren't a list |
| inputs.rs:292 | C | a text part whose text `str()` would spell |
| inputs.rs:317 | C | a fill check's malformed result (Python words it) |
| inputs.rs:332 | C | a fill check saying nothing of what is saveable |
| inputs.rs:341 | C | a fill refusal with no words |
| inputs.rs:346 | C | a fill check whose refusals aren't a list |
| inputs.rs:349 | C | no response-set Kind |
| inputs.rs:366 | C | a response-set Kind whose fields don't hold a set (seam.write words it) |
| inputs.rs:369 | C | a Kind's fields this can't read |
| inputs.rs:448 | C | a response set naming no post |
| inputs.rs:459 | C | a post with versions or a deletion on its line (post_root) |
| inputs.rs:470 | C | a post with versions or a deletion on its line (inert_refusal) |
| inputs.rs:481 | C | a response set the record doesn't hold |
| inputs.rs:485 | C | a carried request that isn't an expectation (expectation_state raises) |
| inputs.rs:528 | C | a set's part that isn't a whole number |
| inputs.rs:537 | C | a set whose block state() can't read |
| inputs.rs:549 | C | a because that is neither text nor a whole number |
| inspect.rs:182 | C | a post that isn't there to present |
| inspect.rs:189 | C | a post body this can't read |
| inspect.rs:334 | C | an envelope that isn't an object |
| inspect.rs:345 | C | a held file whose digest this doesn't read |
| inspect.rs:435 | C | a form that isn't an id |
| inspect.rs:447 | C | a question that isn't text |
| ladder_writes.rs:44 | C | a basis shape Python words |
| ladder_writes.rs:49 | C | a basis shape Python words |
| ladder_writes.rs:52 | M | an artifact byte-range basis citation |
| ladder_writes.rs:74 | C | standing Python can read but Rust cannot |
| ladder_writes.rs:99 | C | a Brain without the note Kind |
| ladder_writes.rs:102 | C | a Brain whose establishing relation is Python's |
| ladder_writes.rs:106 | C | a Brain whose establishing relation is Python's |
| ladder_writes.rs:131 | C | an expectation Python diagnoses |
| ladder_writes.rs:138 | C | a challenge target Python diagnoses |
| ladder_writes.rs:141 | C | a challenge target Python diagnoses |
| ladder_writes.rs:144 | C | a challenge reason Python diagnoses |
| ladder_writes.rs:148 | C | a challenge reason Python diagnoses |
| ladder_writes.rs:156 | C | challenge evidence Python diagnoses |
| ladder_writes.rs:159 | C | challenge evidence Python diagnoses |
| ladder_writes.rs:167 | C | challenge evidence Python diagnoses |
| ladder_writes.rs:170 | C | a Brain whose ladder vocabulary Python diagnoses |
| ladder_writes.rs:210 | C | a challenge withdrawal Python diagnoses |
| ladder_writes.rs:213 | C | a challenge withdrawal Python diagnoses |
| ladder_writes.rs:228 | C | a challenge withdrawal Python diagnoses |
| ladder_writes.rs:231 | C | a challenge withdrawal Python diagnoses |
| ladder_writes.rs:235 | C | a challenge made by another participant |
| ladder_writes.rs:238 | C | a withdrawal reason Python diagnoses |
| ladder_writes.rs:242 | C | a withdrawal reason Python diagnoses |
| ladder_writes.rs:262 | C | a challenge already withdrawn or set aside |
| ladder_writes.rs:265 | C | a Brain whose ladder vocabulary Python diagnoses |
| ladder_writes.rs:301 | C | an expectation Python diagnoses |
| ladder_writes.rs:316 | C | a material Kind Python words |
| ladder_writes.rs:319 | C | a material body Python validates |
| ladder_writes.rs:322 | C | a material Kind the record doesn't define |
| ladder_writes.rs:328 | C | a Kind outside the material ladder |
| ladder_writes.rs:345 | C | a contextual outcome Python diagnoses |
| ladder_writes.rs:348 | C | a contextual outcome Python diagnoses |
| ladder_writes.rs:351 | C | a contextual outcome Python diagnoses |
| ladder_writes.rs:354 | C | a contextual outcome Python diagnoses |
| ladder_writes.rs:362 | M | a material body beyond the common text form |
| ladder_writes.rs:366 | C | context links on non-contextual material |
| ladder_writes.rs:383 | C | a material Kind whose fields need Python validation |
| ladder_writes.rs:387 | C | a required-basis refusal Python words |
| ladder_writes.rs:391 | C | a basis reference Python refuses |
| ladder_writes.rs:396 | C | a Brain whose ladder vocabulary Python diagnoses |
| ladder_writes.rs:401 | C | a Brain whose ladder vocabulary Python diagnoses |
| ladder_writes.rs:525 | R | propose_material not admitted by the authority in force |
| ladder_writes.rs:528 | C | a material Kind Python words |
| ladder_writes.rs:531 | C | a material Kind the record doesn't define |
| ladder_writes.rs:576 | C | an adoption target Python diagnoses |
| ladder_writes.rs:595 | C | a revision shape or evidence Python diagnoses |
| ladder_writes.rs:598 | C | a revision target Python diagnoses |
| ladder_writes.rs:601 | C | a revision body Python diagnoses |
| ladder_writes.rs:604 | C | a revision target Python diagnoses |
| ladder_writes.rs:607 | C | a revision target Python diagnoses |
| ladder_writes.rs:610 | C | a revision target Python diagnoses |
| ladder_writes.rs:615 | C | non-adoptable revision material's exact validation words |
| ladder_writes.rs:620 | C | a revision predecessor not delivered to this run |
| ladder_writes.rs:702 | C | a Brain without the Conversation Kind |
| ladder_writes.rs:705 | C | a Brain whose establishing relation is Python's |
| ladder_writes.rs:730 | C | an adoption reason Python diagnoses |
| ladder_writes.rs:734 | C | an adoption reason Python diagnoses |
| ladder_writes.rs:737 | C | an adoption target Python diagnoses |
| ladder_writes.rs:740 | C | an adoption target without a Kind |
| ladder_writes.rs:743 | C | an adoption target whose Kind is no longer defined |
| ladder_writes.rs:748 | C | non-adoptable material's exact validation words |
| ladder_writes.rs:751 | C | material that already stands |
| ladder_writes.rs:755 | C | an adoption scope Python diagnoses |
| ladder_writes.rs:759 | C | a Brain whose proposal vocabulary Python diagnoses |
| ladder_writes.rs:762 | C | a Brain whose proposal vocabulary Python diagnoses |
| ladder_writes.rs:768 | C | an adoption with inferred replacement predecessors |
| ladder_writes.rs:776 | C | a replacement set Python diagnoses |
| ladder_writes.rs:779 | C | material proposed to replace itself |
| ladder_writes.rs:782 | C | an unheld replacement predecessor |
| ladder_writes.rs:790 | C | a replacement set Python diagnoses |
| ladder_writes.rs:798 | C | a replacement predecessor not delivered to this run |
| ladder_writes.rs:802 | C | a Brain whose adoption vocabulary Python diagnoses |
| ladder_writes.rs:814 | C | an adoption request Conversation Python diagnoses |
| ladder_writes.rs:817 | C | an adoption request Conversation Python diagnoses |
| ladder_writes.rs:824 | C | a record with no owner to ask |
| learning.rs:141 | C | a Turn whose body isn't an object |
| learning.rs:149 | C | a part that isn't an object |
| learning.rs:155 | C | a part type `==` reads its own way |
| learning.rs:160 | C | a part whose text isn't text |
| learning.rs:164 | C | parts that aren't a list |
| learning.rs:232 | C | a participant named by something odd |
| learning.rs:522 | C | an act whose `about` isn't a list |
| learning.rs:527 | C | an act naming something odd |
| learning.rs:676 | C | a request in no Conversation (its brief) |
| learning.rs:679 | O | a request nobody carries (its brief) |
| learning.rs:687 | C | an act whose `at` isn't a number |
| learning.rs:699 | C | a Persona that isn't a reference (its brief) |
| learning.rs:705 | C | governed material that isn't a reference (its brief) |
| learning.rs:728 | C | a brief the native composer does not compose (_contested) |
| learning.rs:804 | C | delivery sources this can't read |
| learning.rs:808 | C | a delivery source that isn't an object |
| learning.rs:818 | C | a delivery source field that is null |
| learning.rs:819 | C | a delivery source field that isn't text |
| learning.rs:827 | C | a delivery source id that isn't text |
| learning.rs:908 | C | a claim's summary `str()` would spell |
| learning.rs:917 | C | evidence `str()` would spell |
| learning.rs:921 | C | evidence that isn't a list |
| learning.rs:946 | C | a claim's summary `str()` would spell |
| learning.rs:1022 | C | material `considered` can't rank as Python does |
| learning.rs:1094 | C | delivery sources this can't read |
| learning.rs:1098 | C | a delivery source that isn't an object |
| learning.rs:1105 | C | a delivery record naming neither id nor execution |
| learning.rs:1135 | C | delivery sources this can't read |
| learning.rs:1166 | C | a failure whose runtime evidence isn't an object |
| learning.rs:1173 | C | a failure's evidence `str()` would spell |
| learning.rs:1181 | C | a failure's detail `str()` would spell |
| learning.rs:1212 | C | an evaluation's signal that isn't an object |
| learning.rs:1221 | C | an evaluation's signal named oddly |
| learning.rs:1225 | C | an evaluation's signals that aren't a list |
| learning.rs:1244 | C | a reference that isn't text |
| learning.rs:1247 | C | references that aren't a list |
| learning.rs:1266 | C | an expectation state Python words |
| learning.rs:1435 | C | a value `str()` would spell |
| learning.rs:1469 | C | a claim's summary that isn't text |
| learning.rs:1579 | C | a follow-up naming no request |
| learning.rs:1717 | C | an evaluation's because that isn't text |
| learning.rs:1753 | C | a keyed act this can't read as Python does |
| learning.rs:1815 | C | a request in no Conversation |
| learning.rs:2064 | C | a request the learning hook can't read |
| learning.rs:2070 | C | a run of something that isn't a request |
| learning.rs:2155 | C | a request the learning hook can't read |
| magnet_scope.rs:346 | C | an outside read this can't describe |
| magnet_scope.rs:360 | G | an outside read by a grant naming no participant |
| magnet_scope.rs:483 | C | a collection named by something other than text |
| mars/recovery.rs:905 | C | a shown follow-up that isn't an id |
| mars/recovery.rs:910 | C | shown follow-ups that aren't a list |
| message_context.rs:84 | U | why |
| message_context.rs:231 | C | a Brain without an id |
| message_context.rs:236 | C | a Brain folder this can't resolve |
| message_context.rs:263 | C | an act whose `detail` isn't an object |
| message_context.rs:326 | M | a managed context naming no authored version |
| message_context.rs:329 | C | an authored version the record does not hold |
| message_context.rs:339 | C | parts Python reads |
| message_context.rs:355 | M | the words of a managed request that may not be carried |
| outcomes.rs:136 | C | an item whose words `str()` would spell |
| outcomes.rs:144 | C | an item `str()` would spell |
| outcomes.rs:168 | C | an argument `list()` would read its own way |
| outcomes.rs:232 | C | an act whose `at` isn't a number |
| outcomes.rs:309 | C | an act whose `at` isn't a number |
| outcomes.rs:491 | C | an activity whose words `str()` would spell |
| outcomes.rs:510 | C | a Persona named by something odd |
| outcomes.rs:519 | C | a Persona name `str()` would spell |
| outcomes.rs:531 | C | governed material named by something odd |
| outcomes.rs:561 | C | an activity whose `who` isn't an object |
| outcomes.rs:567 | M | REVIEW_STEP |
| outcomes.rs:592 | C | a refused approval whose reason isn't text |
| outcomes.rs:1008 | U | why |
| outcomes.rs:1199 | C | an expectation state Python words |
| outcomes.rs:1320 | C | a claim the record does not hold |
| outcomes.rs:1403 | C | an offer the record does not hold |
| outcomes.rs:1440 | G | record_outcome outside a hand-started session |
| outcomes.rs:1461 | G | a grant over a request the record doesn't hold |
| outcomes.rs:1507 | C | a runtime `str()` would spell |
| outcomes.rs:1532 | C | a request in no Conversation |
| outcomes.rs:1556 | C | an owner_wait `str()` would spell |
| outcomes.rs:1578 | C | a reference `str()` would spell |
| outcomes.rs:1711 | C | a `because` `str()` would spell |
| regarding.rs:31 | C | a `regarding` Python iterates its own way |
| resume_intake.rs:71 | R | resume_intake not admitted by the authority in force |
| resume_intake.rs:303 | C | a request with no Turn, whose replies Python reads record-wide |
| resume_intake.rs:308 | O | a reply link from nothing |
| resume_intake.rs:311 | C | a reply the record does not hold |
| resume_intake.rs:335 | C | a request whose Turn was deleted, refused in Python's words |
| resume_intake.rs:338 | C | a request with no author |
| resume_intake.rs:346 | C | an unresolved assignment whose reason isn't text |
| resumption/status.rs:184 | C | an act whose `at` isn't a number |
| resumption/status.rs:287 | C | a run end whose terminal isn't text |
| resumption/status.rs:400 | C | a claim's words that aren't text |
| resumption/status.rs:405 | C | a claim's words that aren't text |
| resumption/status.rs:456 | C | pending reasons that aren't a list |
| resumption/status.rs:478 | C | claim evidence that isn't a list |
| resumption/status.rs:570 | C | tool words that aren't text |
| resumption/status.rs:573 | C | tool words whose lower case Python decides |
| resumption/status.rs:613 | C | a call time this can't read |
| resumption/status.rs:614 | C | a call time that isn't a number |
| resumption/status.rs:758 | C | an expectation state this does not word |
| resumption/status.rs:765 | C | a stored value this can't read |
| resumption/status.rs:779 | C | options that have no length |
| resumption/status.rs:805 | C | work naming something that is not a request |
| resumption/status.rs:818 | C | a request whose state this does not word |
| resumption/status.rs:839 | C | a delegation naming something that isn't an id |
| resumption/status.rs:848 | C | a child with no act at all |
| resumption/status.rs:927 | C | a request under the work whose state this does not word |
| resumption/status.rs:984 | C | a continuation whose state this does not word |
| resumption/status.rs:1188 | C | work with no act |
| resumption/status.rs:1459 | C | a carried_under that isn't an id |
| resumption/status.rs:1584 | C | a drain reason that isn't text |
| resumption/status.rs:1641 | C | a pending reason that isn't text |
| resumption/status.rs:2033 | C | a detached report whose result isn't text |
| resumption/status.rs:2109 | C | a recovery reason that isn't text |
| resumption/status.rs:2187 | C | a form that isn't an id |
| resumption/words.rs:63 | C | a value an f-string would spell |
| resumption/words.rs:77 | C | a list that isn't one |
| resumption/words.rs:88 | C | a field that should be text |
| resumption/words.rs:345 | C | a reply target that can't be shown |
| resumption/words.rs:433 | M | a lineage longer than this walks |
| resumption/words.rs:479 | C | a referenced post that can't be shown |
| resumption/words.rs:642 | C | an interpretation with no passage |
| resumption/words.rs:724 | C | an interpretation proposing nothing |
| resumption/words.rs:784 | C | a returned artifact that isn't an id |
| resumption/words.rs:848 | C | no work-resumed act of that id |
| resumption/words.rs:880 | C | a detached report handed over with none |
| resumption/words.rs:883 | C | a detached report with no detail |
| resumption/words.rs:956 | C | a resumption with no required list |
| resumption.rs:103 | C | a list of ids holding something else |
| resumption.rs:106 | C | ids that aren't a list |
| resumption.rs:352 | C | a detached operation handed over with no report |
| resumption.rs:356 | C | a detached report whose result isn't text |
| resumption.rs:446 | C | work naming something that is not a request |
| resumption.rs:494 | C | a request with no Turn, whose replies Python reads record-wide |
| resumption.rs:523 | C | a lapse that isn't an object |
| resumption.rs:550 | C | a wait naming its set by something odd |
| resumption.rs:561 | C | a marked-ready whose answers aren't a list |
| resumption.rs:616 | C | a run end whose terminal isn't text |
| resumption.rs:671 | C | a wait on something that isn't an id |
| resumption.rs:796 | M | a continuation line longer than this walks |
| resumption.rs:852 | C | a detached report naming no operation |
| resumption.rs:862 | C | a detached deadline this can't read |
| resumption.rs:864 | C | a detached deadline Python reads as a number |
| resumption.rs:981 | M | a wait graph larger than this walks |
| resumption.rs:1079 | C | a claim with no actor |
| resumption.rs:1102 | C | a form named by something that isn't an id |
| resumption.rs:1145 | C | a form named by something that isn't an id |
| resumption.rs:1173 | C | a decision form asked under no request |
| resumption.rs:1182 | C | a question index too large |
| resumption.rs:1184 | C | a question index that isn't a whole number |
| resumption.rs:1223 | C | a decision form closed with no time Python can compare |
| resumption.rs:1285 | C | a decision with no Turn |
| resumption.rs:1289 | O | a reply link from nothing |
| resumption.rs:1292 | C | a reply the record does not hold |
| resumption.rs:1379 | C | a wait naming its set by something odd |
| resumption.rs:1385 | C | an input whose set the record does not hold |
| resumption.rs:1391 | C | own words that aren't text |
| resumption.rs:1398 | C | own words replacing something that isn't an id |
| resumption.rs:1403 | C | own words replacing something odd |
| resumption.rs:1416 | C | a reply to no interpretation |
| resumption.rs:1424 | C | an interpretation of words the set does not hold |
| resumption.rs:1429 | C | an interpretation reply with no outcome |
| resumption.rs:1447 | C | a pending interpretation read against the form's fields |
| resumption.rs:1558 | C | a handed-over report this can't read |
| resumption.rs:1562 | C | handed-over reports that aren't a list |
| resumption.rs:1702 | C | denied actions that aren't a list |
| resumption.rs:1710 | C | a denied action `str()` would spell |
| resumption.rs:1765 | C | a claim by an execution with no run of this work |
| resumption.rs:1778 | C | a claim made after its run ended, which the end reconciles |
| resumption.rs:1855 | C | a delegation naming something that isn't an id |
| resumption.rs:2078 | C | a handed-over report this can't read |
| resumption.rs:2082 | C | handed-over reports that aren't a list |
| resumption.rs:2124 | C | a handed-over input this can't read |
| resumption.rs:2128 | C | handed-over inputs that aren't a list |
| resumption.rs:2332 | C | a claim the record does not hold |
| resumption.rs:2335 | C | a claim about something that is not a request |
| resumption.rs:2530 | C | an answer whose parts Python reads |
| review_writes.rs:52 | C | `lacks` Python iterates in a shape Rust doesn't hold |
| review_writes.rs:153 | C | a pending claim whose run recorded no end |
| review_writes.rs:268 | C | a claim's results that aren't a list |
| session_grant.rs:335 | G | a Participant this can't read |
| session_grant.rs:363 | G | a renamed Participant this can't present |
| session_grant.rs:373 | G | a Participant with no text alias |
| session_grant.rs:396 | G | an act whose `about` isn't text |
| session_grant.rs:399 | G | an act whose `about` isn't a list |
| session_grant.rs:435 | G | a reference to an act that isn't there |
| session_grant.rs:464 | G | an act this can't read |
| session_grant.rs:500 | G | an assignment whose `at` isn't a number |
| session_grant.rs:519 | G | a default that is not an entry |
| session_grant.rs:526 | G | a default not created for CLI sessions |
| session_grant.rs:529 | G | a default that has acted outside its sessions |
| session_grant.rs:532 | G | a default with a runtime declared |
| session_grant.rs:535 | G | a default with a designation |
| session_grant.rs:538 | G | a default carrying somebody else's work |
| session_grant.rs:557 | G | a Participant alias outside ASCII |
| session_grant.rs:565 | G | a default Participant Python creates |
| session_grant.rs:570 | G | the owner's Participant as a default |
| session_grant.rs:576 | G | an alias the owner must rename |
| session_grant.rs:600 | G | a renewal Python refuses |
| session_grant.rs:612 | G | a hostname this can't read |
| session_grant.rs:657 | U | why |
| session_work.rs:240 | G | a version line with a superseded link (history's own walk) |
| session_work.rs:264 | G | record_request outside a hand-started session |
| session_work.rs:305 | G | an authorization naming no request |
| session_work.rs:308 | G | an authorization source this can't word |
| session_work.rs:374 | G | a follow-up depth too large to hold |
| session_work.rs:480 | G | an act whose `at` isn't a number |
| session_work.rs:509 | G | a carrier that isn't a reference |
| session_work.rs:543 | G | a revocation naming something odd |
| session_work.rs:608 | G | `under` granted on a request the record doesn't hold |
| session_work.rs:636 | G | a decision asked of something odd |
| session_work.rs:646 | G | an act whose `detail` isn't an object |
| session_work.rs:661 | G | a resolution whose selections aren't an object |
| session_work.rs:711 | G | an offer whose findings aren't a list |
| session_work.rs:719 | G | an offer naming no decision |
| session_work.rs:748 | G | a pursuit naming something odd |
| session_work.rs:782 | G | governed material that isn't a list |
| session_work.rs:845 | G | take_up outside a hand-started session |
| session_work.rs:872 | G | a question of a decision form (asked_on) |
| session_work.rs:875 | G | a request on no Turn |
| session_work.rs:923 | G | an argument `str()` would spell |
| source_write.rs:308 | C | a refusal body that can't be read back |
| summon_participant.rs:53 | R | summon_participant not admitted by the authority in force |
| summon_participant.rs:87 | C | an alias Python diagnoses |
| summon_participant.rs:102 | C | a reserved participant Python diagnoses |
| summon_participant.rs:105 | C | an alias problem Python diagnoses |
| summon_participant.rs:128 | G | a non-session grant with no Conversation |
| summon_participant.rs:190 | C | a Participant about value Python diagnoses |
| summon_participant.rs:193 | C | a Brain without the Participant Kind |
| thread_placement.rs:39 | C | a record reference that isn't text |
| thread_placement.rs:49 | C | lineage that isn't an object |
| thread_placement.rs:80 | C | an act whose `at` isn't a number |
| thread_placement.rs:150 | C | lineage refs that aren't a list |
| thread_placement.rs:316 | C | addressees that aren't a list |
| thread_placement.rs:471 | C | an act whose `about` isn't a list |
| thread_placement.rs:476 | C | a delegation about something that isn't an id |
| thread_placement.rs:637 | C | a basis shape Python words |
| turns.rs:234 | C | a definition this can't read |
| turns.rs:267 | C | a relation the record doesn't define |
| turns.rs:368 | C | an act's detail that isn't an object |
| turns.rs:412 | C | a because that isn't text |
| turns.rs:457 | C | a later version of a Conversation |
| turns.rs:600 | C | a part that isn't plain text |
| turns.rs:605 | C | no contribution Kind |
| turns.rs:612 | C | a Kind whose fields don't hold a Turn |
| turns.rs:616 | C | a Kind's fields this can't read |
| turns.rs:679 | C | a Topic of the request that isn't of this Conversation |
| turns.rs:706 | C | a Topic of another Conversation, whose home Python asks first |
| turns.rs:726 | C | a follow-up the record does not hold |
| turns.rs:785 | C | an outcome result `str()` would spell |
| turns.rs:788 | C | an outcome result outside ASCII |
| turns.rs:829 | C | an outcome that isn't an object |
| turns.rs:844 | C | an outcome's extra words `str()` would spell |
| turns.rs:849 | C | an outcome's extra words `str()` would spell |
| turns.rs:886 | C | an outcome's words `str()` would spell |
| turns.rs:898 | C | evidence `str()` would spell |
| turns.rs:902 | C | evidence that isn't a list |
| turns.rs:1015 | C | an outcome block's result this can't read |
| turns.rs:1086 | C | a claim's `because` or `result_kind` that isn't text |
| turns.rs:1334 | C | a follow-up depth too large to hold |
| turns.rs:1367 | C | an act whose `detail` isn't an object |
| turns.rs:1413 | C | a follow-up whose request isn't an id |
| turns.rs:1490 | G | a grant naming no participant |
| turns.rs:1578 | G | a grant naming no Conversation |
| turns.rs:1670 | C | an authority naming an operation that isn't text |
| turns.rs:1681 | C | an authority whose operations aren't a list |
| turns.rs:1687 | C | an authority source that isn't text |
| turns.rs:1756 | C | a native start whose request is not an expectation |
| turns.rs:1769 | C | an authority origin that isn't text |
| turns.rs:1841 | R | open_conversation not admitted by the authority in force |
| turns.rs:1845 | C | a Conversation name Python diagnoses |
| turns.rs:1849 | C | a blank Conversation name Python diagnoses |
| turns.rs:1854 | C | a Conversation about value Python diagnoses |
| turns.rs:1857 | C | a Brain without the Conversation Kind |
| turns.rs:1890 | R | open_topic not admitted by the authority in force |
| turns.rs:1898 | G | a session Topic with no Conversation |
| turns.rs:1904 | G | a Conversation this session did not open |
| turns.rs:1909 | C | a carried Topic with no Conversation |
| turns.rs:1914 | C | a Topic destination Python diagnoses |
| turns.rs:1917 | C | a Topic destination Python diagnoses |
| turns.rs:1920 | C | a Topic name Python diagnoses |
| turns.rs:1924 | C | a blank Topic name Python diagnoses |
| turns.rs:1929 | C | a Topic about value Python diagnoses |
| turns.rs:1932 | C | a Brain without the Topic Kind |
| turns.rs:1975 | R | respond, not admitted by the authority in force |
| turns.rs:1987 | C | a run identity respond refuses in its own words |
| turns.rs:1992 | C | a run identity respond refuses in its own words |
| turns.rs:1995 | C | a run identity respond refuses in its own words |
| turns.rs:2004 | C | a run identity respond refuses in its own words |
| turns.rs:2040 | C | parts that aren't a list |
| turns.rs:2060 | C | a part that isn't an object |
| turns.rs:2068 | C | a part naming something `str()` spells |
| turns.rs:2073 | C | a text part whose text isn't text |
| turns.rs:2081 | C | a Turn reference naming nothing |
| turns.rs:2083 | M | a part other than text, an anchor, a held artifact or a Turn |
| turns.rs:2087 | C | parts that are an empty list |
| turns.rs:2154 | C | a cited Turn that is deleted or not material (inert_refusal) |
| turns.rs:2169 | C | a result `str()` would spell |
| turns.rs:2173 | C | results that aren't a list |
| turns.rs:2177 | C | a result that is deleted, or is not held material (inert_refusal) |
| turns.rs:2211 | C | an anchor refusal without words |
| turns.rs:2221 | C | a reply whose written choices only Python reads (prose_decisions) |
| turns.rs:2455 | C | not a Turn op this answers |
| versions.rs:95 | C | an entry body this can't read |
| versions.rs:230 | M | a line with more than 512 versions |
| versions.rs:379 | C | a Kind the record doesn't define |
| versions.rs:412 | C | a relation the record doesn't define |
| versions.rs:509 | C | no lineage for Turn |
| versions.rs:514 | C | unreadable deletion body |
| versions.rs:536 | C | unreadable version body |
| versions.rs:618 | C | editing something other than a Turn |
| versions.rs:646 | C | no lineage for Turn |
| versions.rs:649 | O | empty lineage for Turn |
| versions.rs:653 | C | unreadable head body |
| versions.rs:658 | C | head parts not a list |
| versions.rs:670 | C | addressed_to not a list |
| waits.rs:44 | C | a wait on something that isn't an id |
| waits.rs:66 | M | a wait graph larger than this walks |
| work_api.rs:269 | C | a met time this can't read |
| work_api.rs:272 | C | a met time that isn't text |
| work_api.rs:299 | C | an activity time this can't read |
| work_api.rs:301 | C | an activity time that isn't text |
| work_api.rs:335 | C | an obligation Python words |
| work_api.rs:349 | C | a trunk with no item kept |
| work_api.rs:352 | C | a run no end names, in a model that observes no runs |
| work_api.rs:368 | C | an item Python words |
| work_api.rs:400 | C | an item in no group this knows |
| work_api.rs:408 | C | an item at a stage this doesn't know |
| work_api.rs:491 | C | a result index with no groups |
| work_api.rs:503 | C | a result group with no items |
| work_api.rs:515 | C | a result group that isn't an object |
| work_api.rs:566 | C | a held file this can't stat |
| work_api.rs:581 | C | a held file this can't read |
| work_api.rs:603 | C | an admission body that isn't an object |
| work_api.rs:615 | C | an envelope that isn't an object |
| work_api.rs:620 | C | a held admission whose digest this doesn't read |
| work_api.rs:634 | C | a purged file (its bytes_remain is Python's) |
| work_api.rs:656 | C | a page with no groups |
| work_api.rs:661 | C | a page group with no items |
| work_api.rs:667 | C | a result with no ref |
| work_api.rs:686 | C | a result with no ref |
| work_api.rs:737 | C | an item that isn't an object |
| work_api.rs:765 | C | a detail that isn't an object |
| work_api.rs:768 | C | a detail with no result index |
| work_items/drawer.rs:127 | C | an option label that isn't text |
| work_items/drawer.rs:133 | C | an option that isn't text |
| work_items/drawer.rs:138 | C | options that aren't a list |
| work_items/drawer.rs:220 | C | a decision under the work whose state this does not word |
| work_items/drawer.rs:224 | C | a question that isn't text |
| work_items/drawer.rs:236 | C | options this can't read |
| work_items/drawer.rs:272 | C | a result text that isn't text |
| work_items/kept.rs:207 | C | an act about something that isn't an id |
| work_items/kept.rs:267 | C | a trunk the record doesn't hold |
| work_items/kept.rs:401 | C | a trunk the record doesn't hold |
| work_items/project.rs:385 | C | a detached report naming no operation |
| work_items/project.rs:394 | C | a deadline this can't read |
| work_items/project.rs:401 | C | a deadline Python reads as a number |
| work_items/project.rs:407 | C | an armed helper missing what it is |
| work_items/project.rs:420 | C | a detached report whose result isn't text |
| work_items/project.rs:574 | C | the pick-ups and carried completions aren't read here |
| work_items/project.rs:647 | C | a decision under the work whose state this does not word |
| work_items/project.rs:793 | C | a child whose carrier this does not word |
| work_items/project.rs:1027 | C | a Turn body this can't read |
| work_items/project.rs:1040 | C | a Persona name that isn't text |
| work_items/results.rs:55 | C | a reply Turn that isn't an id |
| work_items/results.rs:125 | C | a delegation of something that isn't an id |
| work_items/results.rs:141 | C | a follow-up request that isn't an id |
| work_items/results.rs:308 | C | returned artifacts that aren't a list |
| work_items/results.rs:365 | C | Turn parts that aren't a list |
| work_items/results.rs:418 | C | claimed results that aren't a list |
| work_items/workflow.rs:60 | C | a reference that isn't an id |
| work_items/workflow.rs:64 | C | references that aren't a list |
| work_items/workflow.rs:75 | C | an act whose `at` isn't a number |
| work_items/workflow.rs:108 | C | a request the record doesn't hold |
| work_items/workflow.rs:134 | C | a workflow change that isn't an object |
| work_items/workflow.rs:206 | C | governing material this does not word |
| work_items/workflow.rs:280 | C | a Discipline reference that isn't an id |
| work_items/workflow.rs:327 | C | a Persona that isn't an id |
| work_items/workflow.rs:371 | C | an activity label that isn't text |
| work_items/workflow.rs:388 | C | an activity key that isn't text |
| work_items/workflow.rs:409 | C | an activity's `who` that isn't an object |
| work_items/workflow.rs:429 | C | disciplines that aren't a list |
| work_items/workflow.rs:466 | C | a question that isn't text |
| work_items/workflow.rs:469 | C | a Turn body this can't read |
| work_items/workflow.rs:488 | C | decisions that aren't a list |
| work_items.rs:224 | C | words that aren't text |
| work_items.rs:241 | C | a Conversation's Turns this can't read |
| work_items.rs:327 | C | a Turn body this can't read |
| work_items.rs:380 | C | not a request |
| work_routing.rs:54 | C | a value Rust can't quote as Python does |
| work_routing.rs:457 | C | a routing record that isn't an object |
| work_routing.rs:530 | U | why |
| work_routing.rs:640 | U | why |
| work_routing.rs:739 | C | a Persona whose name isn't text |
| work_stage.rs:50 | C | a recorded commit that isn't text |
| work_stage.rs:59 | M | a question of git this reader leaves to git |
| work_stage.rs:399 | C | an act whose `detail` isn't an object |
| work_stage.rs:630 | C | a repository that isn't text |
| work_stage.rs:729 | C | an integration target that isn't text |
| work_stage.rs:783 | C | every open tip superseded (Python's max() of nothing) |
| work_stage.rs:800 | C | the commit this server runs isn't known here |
| work_stage.rs:833 | C | a reviewed commit that isn't text |
| work_stage.rs:1158 | C | a verdict that isn't text |
| work_stage.rs:1176 | C | a review's lacks that aren't text |
| work_stage.rs:1182 | C | a review's lacks that aren't a list |
| workspace_objects.rs:832 | C | a read carrying an op_key |
| workspace_objects.rs:835 | R | workspace_objects not admitted by the authority in force |
| workspace_objects.rs:869 | C | a saved workspace Python has to read |
| workspace_objects.rs:902 | C | a selection that isn't a list of digests |
| workspace_objects.rs:908 | C | a selection larger than a workspace |
| workspace_objects.rs:912 | C | a selection that isn't a list of digests |
