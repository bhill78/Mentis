import type { FindingChoice, Id } from '../api'
import type { ExecutionMode } from './execution'

/* ------------------------------------------------------------------------ *
 * WHAT IS BEING COMPOSED.
 *
 * The composer used to hand back a string, and every other decision the owner
 * made -- who this is for, which topic it goes under -- lived in the
 * surface's own state beside it. That worked while there were two decisions.
 * It stops working the moment addressing carries a RUNTIME, because then the
 * thing being composed has structure and the structure has to survive being
 * saved as a draft, restored, and sent from two different surfaces.
 *
 * So a draft is one value. It is what the owner has decided so far, it is
 * exactly what the POST body is built from, and it is serialisable -- which
 * is the whole reason a draft can be kept at all.
 * ------------------------------------------------------------------------ */

/** Addressing somebody, and separately deciding whether to spend a runtime.
 *
 *  THE TWO ARE NOT THE SAME DECISION, and this is the type that keeps them
 *  apart. `@Vera` in a sentence addresses Vera. It does not ask Vera's runtime
 *  to do anything, and inferring that it does would make every mention of a
 *  name cost money and start a process. `dispatch` is the owner saying so. */
export interface Addressee {
  participant: Id
  alias: string
  /** true only when the owner explicitly asked for work, never inferred */
  dispatch: boolean
  /** WHERE the work goes. Unset means unset: the selection decides, and says
   *  what informed it. This is never silently filled with a default. */
  runtime?: string
  model?: string
  effort?: string
  /** WHICH PERSONA THIS WORK IS DONE AS. A durable Persona entry id, not
   *  a name: two Personas may be called the same thing. Unset means the
   *  participant's DESIGNATED Persona, by the owner's ruling (2026-10-29):
   *  "Directly addressing a participant should automatically use its
   *  designated Persona unless I explicitly select another. This applies to
   *  all participants, not just @Caretaker." Where none resolves, unset is
   *  the agent asked as itself, as before. `'none'` (NO_PERSONA,
   *  fluid/composer/designation.ts) is the owner explicitly asking for no
   *  Persona at all, designation or not. The server resolves all three.
   *  Choosing one is a behavioural decision, so it sits beside runtime and
   *  model -- the other things that decide how the work is carried out. */
  persona?: Id | 'none'
  /** Deliberately NOT reusing a live instance under the same binding. A fresh
   *  one is a legitimate thing to want -- a clean context -- and it is a
   *  different request from "talk to the one already there". */
  newInstance?: boolean
  /** This name was summoned rather than found. Kept apart from
   *  `newInstance`, which is about a live process: one is "somebody new to
   *  this Conversation", the other is "a clean context for somebody already
   *  here", and the two are not the same request. */
  summoned?: boolean
  /** "MAY COORDINATE THIS WORK": the owner granting THIS request the ability
   *  to organise -- summon, open places, propose, answer (handing work on
   *  with `delegate` needs no grant: every dispatched run holds it). It belongs to the
   *  request, not to the Participant: the next request to them is ordinary
   *  unless granted again or explicitly continuing work that was. No
   *  operations are chosen here; the server records which ones it contained. */
  coordinate?: boolean
  /** GOVERNED OPERATIONS THE OWNER GRANTED THIS WORK (batch E, E-1): those
   *  the server holds only when the Work's authority names them -- jobs on
   *  linked machines, deploying a release to TEST (`GET /api/authority`).
   *  Absent is nothing said: new Work holds none, a reply's work keeps what
   *  it has. A list (empty included, on a reply) is the owner's whole choice,
   *  and sends the Work's explicit `authority` (fluid/composer/grants.ts). */
  grants?: string[]
  /** The organising set "May coordinate this work" stands for, as the server
   *  said it when the grants were chosen: an explicit authority must name it. */
  organising?: string[]
  /** WHERE THIS RUN IS PLACED (E-16): `local` for this machine, else a
   *  linked execution node's id. The server places it there or refuses; it
   *  never substitutes another. Absent is Mentis placing it. */
  node?: string
  /** THE WORK'S REPOSITORY (E-2): an absolute directory. The run works there,
   *  is placed only where it exists, and the approved workspaces of its
   *  Permission Mode always include it. */
  repository?: string
  /** FOLLOW-UP PERMISSION, the owner's, on this request: may discovered side
   *  work be pursued without asking again? Absent is "ask afterward";
   *  a number is how many generations of independently pursued discovery;
   *  'unrestricted' is no limit. It carries through the work's follow-ups. */
  followUp?: number | 'unrestricted'
  /** EXECUTION CONSENT, the owner's, on this request (docs/run-consent.md §1):
   *  which OPERATIONS need asking, not whether side work may be pursued --
   *  that is `followUp`, and neither implies the other. Absent is "each
   *  operation is asked" and sends nothing. `extra` is the optional
   *  categories the owner added to the routine ones (`ROUTINE`). */
  consent?: Consent
  /** EXECUTION MODE, the owner's, on this request: the technical environment
   *  the runtime runs in (sandboxed, unrestricted host; container is not
   *  available yet). Independent of `consent` -- Permission Mode -- and
   *  neither ever changes the other. Absent is the runtime's own default and
   *  sends nothing. */
  executionMode?: ExecutionMode
  /** The Unrestricted Host notice the owner ACCEPTED, by its id, for
   *  `executionMode: 'unrestricted-host'`. Without it that mode is never
   *  sent: Accept is what makes the selection informed. */
  executionAck?: string
  /** THIS ADDRESSEE HAS ALREADY TAKEN ITS COPY of the draft's permission
   *  selections (fluid/composer/permissionDefault.ts): a saved default
   *  populates somebody newly marked for work ONCE, so clearing a setting
   *  afterwards is the owner's decision and is never filled in again. Not
   *  sent: `bodyOf` names every field a dispatch carries. */
  seeded?: boolean
  /** WHICH OF THE THREE THE OWNER DECIDED HERE BY HAND; see
   *  `PermissionField`. Not sent. */
  decided?: PermissionField[]
}

/** THE THREE PERMISSION SELECTIONS BY NAME -- the ones a saved default fills
 *  in (fluid/composer/permissionDefault.ts), and the ones the owner decides
 *  in the permission rows.
 *
 *  WHY A FIELD IS RECORDED AS DECIDED AT ALL. Two of these say what they say
 *  BY BEING ABSENT: "Ask for permission" is no `consent`, and "Asks before
 *  pursuing side work" is no `followUp`. So "the owner chose Ask" and "the
 *  owner has not chosen" are the same value, and a default arriving after
 *  the choice -- the Brain and the owner are both answered asynchronously --
 *  would read the choice as unset and fill it in. Which of them the owner
 *  decided is therefore kept beside them, and a decided field is never
 *  populated (`populate`) and never taken back out (`onlyDecided`). */
export type PermissionField = 'consent' | 'coordinate' | 'followUp'

/** The dispatch spec's explicit `authority` where the owner chose governed
 *  operations (`grants`): the organising set when the work may coordinate,
 *  then those operations. Undefined is nothing said about them. */
export function grantedAuthority(a: Pick<Addressee, 'grants' | 'organising' | 'coordinate'>): string[] | undefined {
  if (a.grants === undefined) return undefined
  return [...(a.coordinate ? a.organising ?? [] : []), ...a.grants]
}

/** The dispatch spec's `execution_mode` (+ `execution_mode_ack`): ONLY WHEN
 *  CHOSEN, and Unrestricted Host only with the notice it was accepted under.
 *  An unaccepted Unrestricted Host sends nothing -- the runtime's default,
 *  the narrower side -- and the chip says so, because it reads this too. */
export const executionSpec = (a: Addressee): { execution_mode?: ExecutionMode; execution_mode_ack?: string } => {
  const m = a.executionMode
  if (!m) return {}
  if (m === 'unrestricted-host') return a.executionAck ? { execution_mode: m, execution_mode_ack: a.executionAck } : {}
  return { execution_mode: m }
}

export type ConsentMode = 'ask' | 'task' | 'deny' | 'all'
export interface Consent { mode: 'task' | 'deny' | 'all'; workspaces: string[]; extra?: string[] }
/** What is routine for a task unless the owner adds more, as the server reads it. */
export const ROUTINE = ['read', 'edit', 'test', 'build', 'run', 'git']
/** Routine only when the owner says so. */
export const OPTIONAL = ['delete', 'git-remote', 'network', 'install']

/** The dispatch spec's `consent`. CATEGORIES ONLY WHEN SOMETHING WAS ADDED,
 *  then the whole list: the routine ones are implied, and a `deny` consent
 *  refuses whatever would be asked, so it has no categories to say. */
export const consentSpec = (c: Consent) => ({
  mode: c.mode,
  workspaces: [...c.workspaces],
  ...(c.mode === 'task' && c.extra?.length ? { categories: [...ROUTINE, ...OPTIONAL.filter((x) => c.extra!.includes(x))] } : {}),
})

/** WHAT THE OWNER CHOSE FOR WORK NOBODY WAS NAMED FOR -- ordinary Ask Mentis.
 *
 *  A named request carries these on each dispatch (`Addressee`); Ask Mentis
 *  names nobody, so until now it carried none of them and its intake granted
 *  organising authority unconditionally. These are the SAME THREE SELECTIONS,
 *  in the same shapes, travelling as `ask_mentis` on the owner's submission.
 *
 *  `coordinate` IS THREE-VALUED HERE, and that is the point: absent is what
 *  Ask Mentis has always done (Mentis organises the work it assigns), `true`
 *  is that said explicitly, and `false` is the owner narrowing it -- which is
 *  a decision, so it must survive to the intake rather than read as "nothing
 *  chosen". A named dispatch has no such middle: nobody coordinates unless
 *  the owner grants it. */
export interface AskMentis {
  consent?: Consent
  coordinate?: boolean
  followUp?: number | 'unrestricted'
  /** WHICH OF THE THREE THE OWNER DECIDED BY HAND; see `PermissionField`.
   *  Not sent: `askMentisSpec` names what the submission carries. */
  decided?: PermissionField[]
}

/** The submission's `ask_mentis`: ONLY WHAT WAS CHOSEN, in the shapes a
 *  dispatch already uses (`consentSpec`, `follow_up`), so one validator reads
 *  both. Nothing chosen is an empty object, which `bodyOf` does not send:
 *  unsaid must stay unsaid. */
export const askMentisSpec = (a: AskMentis, continuing = false): Record<string, unknown> => ({
  ...(a.consent ? { consent: consentSpec(a.consent) } : saidAsk(a, 'consent', continuing) ? { consent: ASK_CONSENT } : {}),
  ...(a.coordinate === undefined ? {} : { coordinate: a.coordinate }),
  ...(a.followUp === undefined
    ? saidAsk(a, 'followUp', continuing) ? { follow_up: 'ask' } : {}
    : { follow_up: a.followUp === 'unrestricted' ? 'unrestricted' : { depth: a.followUp } }),
})

/** "ASK", CHOSEN ON A REPLY, IS SENT. On new Work absent and "Ask" are the
 *  same request, so unsaid stays unsaid. A reply continues work that already
 *  has permissions recorded, and there choosing "Ask for permission" or
 *  "Asks before pursuing side work" is the owner narrowing what the work
 *  carried -- so it is said explicitly, and the server records it. */
const ASK_CONSENT = { mode: 'ask', workspaces: [] as string[] }
const saidAsk = (x: { decided?: PermissionField[] }, f: PermissionField, continuing: boolean): boolean =>
  continuing && !!x.decided?.includes(f)

export interface Attached {
  /** The bytes are sent to Mentis the moment they are attached and
   *  HELD there, but nothing is RECORDED until the Turn is posted: `ref` is
   *  then `sha256:<hex>`, and the server turns it into an Admission in the
   *  same transaction as the Turn. For an artifact Mentis already holds, `ref`
   *  is its Admission id and nothing is sent again. */
  id: string
  /** metadata: what the author's machine called it. Never identity. */
  name: string
  mime: string
  size: number
  /** an object URL for preview; revoked when the draft is dropped */
  preview?: string
  ref?: string
  state?: 'sending' | 'held' | 'failed'
  error?: string
}

/** The parts a draft's attachments become. */
export const attachedParts = (a: Attached[]) =>
  a
    .filter((x) => x.ref && x.state === 'held')
    .map((x) => ({
      type: x.mime.startsWith('image/') ? 'image' : 'file',
      ref: x.ref,
      media_type: x.mime || null,
      alt: x.name,
    }))

/* ------------------------------------------------------------------------ *
 * WHAT THE AUTHOR MEANT BY SENDING THIS.
 *
 * THREE MEANINGS, NOT THREE MODES. Software cannot tell a note from a request
 * when the prose is identical, and both alternatives are worse than asking: a
 * classifier reading every Turn, or a triage conversation before every message.
 * One visible action supplies the missing bit and costs nothing to read.
 *
 *   record-only      nothing is owed and nothing runs. Notes, thinking aloud,
 *                    "thanks", disagreement, an answer that asks for nothing.
 *   ask-mentis       the normal generic request. No runtime is chosen by hand.
 *   ask-participant  somebody was picked for work, which RETARGETS the same
 *                    action rather than being a different button.
 *
 * MENTION-ONLY IS NOT ONE OF THEM. Addressing @Vera in a sentence is a fact
 * about the Turn; asking Vera's runtime to do something is a separate decision,
 * which `Addressee.dispatch` already holds. A mention retargets nothing and
 * never costs a runtime.
 * ------------------------------------------------------------------------ */

export type Action = 'record-only' | 'ask-mentis' | 'ask-participant'

export interface ScratchExecution { runtime?: string; model?: string }

/** WHAT THE OWNER SAID GOVERNS THIS WORK, by reference.
 *
 *  Standing procedural material (a Kind declaring `knowing: "how"`) chosen
 *  with "Use…". It travels as `governed` on every dispatched request and on
 *  an Ask Mentis request, which is the existing contract: the request holds
 *  ids, and each run is composed against what stands when it runs. It is not
 *  placement and changes nothing about where the material applies.
 *
 *  ABSENT IS "NOTHING SAID", and the composer drops `use` when the last chip
 *  is removed rather than sending `[]`: for a new request the two mean the
 *  same, and only the owner deliberately saying "nothing" should ever be
 *  recorded as that. `said` is the chip's words, for display only. */
export interface Use {
  governed: Id[]
  said?: Record<Id, string>
  /** Which of `governed` are Workflows, as the selector or `/` chose them:
   *  for the chip and for keeping the Workflow to one. Never sent. */
  workflows?: Id[]
  /** The dedicated Workflow control's three-state choice. Display only;
   *  presence of `use` + `governed` is the existing wire contract. */
  workflowChoice?: 'automatic' | 'explicit'
}

export interface Draft {
  /** Scratch model constraints, independent of addressing or dispatch. */
  execution?: ScratchExecution
  text: string
  to: Addressee[]
  /** Topic MEMBERSHIP: this Turn is filed under these. */
  topics: Id[]
  /** Authored inline REFERENCES: these characters name that Topic. A
   *  different fact from membership, and neither implies the other. */
  marks: Mark[]
  attached: Attached[]
  /** What the author chose, where they chose. Unset means the surface's own
   *  default applies -- and that default is `record-only` wherever a reply is
   *  being written, because answering something must never launch anything by
   *  itself. */
  action?: Action
  /** Governed material named for this work; see `Use`. */
  use?: Use
  /** WHAT ORDINARY ASK MENTIS CARRIES, where the owner chose it; see
   *  `AskMentis`. Sent only under `ask-mentis`: marking somebody for work
   *  asks them instead, and their dispatch carries its own copy. */
  askMentis?: AskMentis
  /** A SAVED PERMISSION DEFAULT HAS ALREADY BEEN PUT IN THIS DRAFT, or the
   *  owner has chosen here by hand. Either way the default is not applied
   *  again: a fresh draft is populated once, and a draft restored after a
   *  reload keeps the values it was populated with rather than taking
   *  whatever is saved now (fluid/composer/permissionDefault.ts). */
  seeded?: boolean
  /** WHICH BRAIN AND WHICH OWNER THESE PERMISSION SELECTIONS WERE MADE FOR
   *  (`scopeOf`, `<brain>|<owner>`). A draft is kept for the tab by WHERE it
   *  is written -- one conversation, one thread -- and a conversation id is
   *  the same id in a copy of the Brain, in a Brain restored in place, and
   *  for the next owner to sign in on this browser. So what was filled in
   *  for one of those is marked with the one it was filled in for, and is
   *  taken back out where that is not the page's scope (`forScope`): a
   *  permission is never carried into another Brain's or another owner's
   *  work. Absent where there was no scope to mark it with, which is a page
   *  that binds to no Brain -- there the selections are the page's own and
   *  are left alone. Not sent. */
  seededIn?: string
  /** THIS DRAFT WAS ALREADY HERE when the composer mounted: kept for the tab
   *  and restored (fluid/composer/drafts.ts), rather than started now. A
   *  restored draft is never filled in from the saved default -- it holds
   *  what the owner left in it, including the permissions implied by what
   *  they did NOT choose, and filling it in afterwards would change what
   *  sending it does without an edit. Not sent. */
  restored?: boolean
  /** REFERENCES DROPPED INTO THE DRAFT (Fluid W4): an object inside a post,
   *  or a whole post, each a reference part shown as a chip and written only
   *  when the draft is sent. See `DraftRef`. */
  refs?: DraftRef[]
}

/** A reference the draft will carry: the part exactly as it is sent --
 *  `object` (one object in a post, by its post, key and exact version;
 *  mentis/conversation/objectref.py) or `turn` (a whole post) -- never a copy
 *  of what it names. */
export interface DraftRef {
  part: { type: 'object' | 'turn'; ref: Id; text: string; [k: string]: unknown }
}

/** The parts a draft's references become, after what the author wrote: each
 *  on its own line, so the words never run into them.
 *
 *  THIS IS THE GENERATED TEXT A MANAGED SEND MAY NOT CARRY. The separator and
 *  the chip's own label are characters nobody typed, and both a `turn` and an
 *  `object` part are text-bearing in the record's own projection
 *  (`mentis.conversation.versions.flow_text`, mirrored by `contract.flowText`),
 *  so a post built this way reads back as if the author had written them. Where
 *  the send has an audited carrier for the identity -- the Magnet message
 *  boundary's selector -- `bodyOf` leaves these out entirely and sends
 *  `refIdentities` instead (`BodySeam`). Generic posting keeps this shape. */
export const refParts = (text: string, refs: DraftRef[] = []): Record<string, unknown>[] =>
  refs.flatMap((r, i) => [...(text || i ? [{ type: 'text', text: '\n\n' }] : []), { ...r.part }])

/** THE IDENTITIES of the references a draft carries, with none of the
 *  characters a chip is drawn with: what the part NAMES, never what it says.
 *  This is what an audited send carries them as, so the selected object is
 *  still accounted for and the author's words stay exactly their own. */
export const refIdentities = (refs: DraftRef[] = []): Record<string, unknown>[] =>
  refs.map((r) => {
    const { text: _drawn, ...identity } = r.part
    return identity
  })

/** WHERE A DROPPED REFERENCE'S IDENTITY GOES.
 *
 *  `parts` is generic posting, unchanged: the reference is a content part and
 *  its characters are in the words. `audited` is a send whose door takes the
 *  identity separately and validates `text` against the exact authored parts
 *  (the Magnet message boundary, contract adm-c5c73679ac1e §3): there a chip
 *  contributes no part and no separator, and `references` carries what was
 *  selected. Nothing is dropped silently either way. */
export interface BodySeam {
  references?: 'parts' | 'audited'
  /** This post replies to, or is written in the thread of, something already
   *  recorded: an "Ask" the owner chose there is sent rather than left unsaid
   *  (`saidAsk`). */
  continuing?: boolean
}

/** Add a reference, once: the same object (or post) dropped twice is one chip. */
export const withRef = (refs: DraftRef[] = [], next: DraftRef): DraftRef[] =>
  refs.some((r) => r.part.type === next.part.type && r.part.ref === next.part.ref && r.part.key === next.part.key) ? refs : [...refs, next]

export const emptyDraft = (): Draft => ({ text: '', to: [], topics: [], marks: [], attached: [] })

/** The action this draft actually carries.
 *
 *  ONE FUNCTION, because the label on the button and the field in the POST must
 *  never disagree -- a button reading "Record only" over a body that dispatches
 *  would be the interface lying about what it is about to spend.
 *
 *  `record-only` DOMINATES. Choosing it while somebody is still marked for work
 *  is a contradiction, and the safe reading of a contradiction is the one that
 *  starts nothing.
 */
export const actionOf = (d: Draft, fallback: Action = 'ask-mentis'): Action => {
  if (d.action === 'record-only') return 'record-only'
  if (d.to.some((a) => a.dispatch)) return 'ask-participant'
  return d.action ?? fallback
}

/** WHAT THE BUTTON SAYS IT WILL DO, computed from the same function the POST
 *  body uses -- so the label and the act cannot disagree. Kept here, beside
 *  `actionOf`, so every composer that sends a draft says it in these words. */
export const sendLabel = (a: Action, target: string | null): string =>
  a === 'record-only' ? 'Record' : a === 'ask-participant' ? `Ask ${target ?? 'them'}` : 'Ask Mentis'

/** WHY, in one line, because the difference is worth a hover and not a manual. */
export const ACTION_WHY: Record<Action, string> = {
  'record-only': 'record this and nothing else. Nobody is asked, nothing runs.',
  'ask-mentis': 'ask Mentis. It records what is owed and assigns it; you pick no runtime.',
  'ask-participant': 'ask the people you marked for work. Nobody else is asked.',
}

/** Who `Ask …` names: the one person marked for work, or how many. */
export const targetOf = (d: Draft): string | null => {
  const working = d.to.filter((a) => a.dispatch)
  return working.length === 0 ? null : working.length === 1 ? working[0].alias : `${working.length} people`
}

export const isEmpty = (d: Draft) =>
  !d.text.trim() && d.to.length === 0 && d.attached.length === 0 && !d.refs?.length

/** WHETHER THERE IS NOTHING TO SEND, which is not the same question as whether
 *  the draft is empty. A surface may hold what the message is about beside the
 *  composer rather than in the draft -- a Magnet's chip, which travels as the
 *  audited selector and is validated by the door -- and then a draft with no
 *  characters is still a message with something in it (`WorkspaceAsking.attached`;
 *  contract adm-c5c73679ac1e §3). This is the send gate only: `isEmpty` still
 *  decides what the composer draws and keeps. Nothing is ever written into the
 *  draft to make a wordless send possible; the words stay exactly the owner's. */
export const sendsNothing = (d: Draft, attached = false) => isEmpty(d) && !attached

/** WHAT A REPLY SAYS WHEN IT ANSWERS BY CHOOSING ONE OF THE OPTIONS OFFERED.
 *
 *  The label leads, so the Turn reads as an answer rather than as a comment
 *  that happens to agree. `chose` carries WHICH option as data for the server
 *  to check against what was actually offered; the prose is for the reader and
 *  is never the record of the decision.
 *
 *  CHOOSING REPLACES THE ANSWER, NOT THE TURN. Everything else the draft
 *  carries has to survive being an answer: typed text follows the label, and
 *  held attachments follow that, in the order `bodyOf` would have used. A
 *  chosen option and an attached artifact are both ordinary content of one
 *  Turn. This is exported and lives here beside `bodyOf`, rather than staying
 *  a closure inside the surface that answers, because what it builds has to be
 *  runnable to be asserted on -- and the parts it can drop are bytes the owner
 *  already staged, which go missing silently. */
export const chosenBody = (
  d: Draft,
  pick: { label: string; findings?: { ref: Id; label: string }[] },
  option: number,
  expectation: Id,
  /** what was chosen for each finding, where the option asks for that */
  selections?: Record<Id, FindingChoice>,
) => {
  /* EXACTLY WHAT WAS TYPED, and whether anything was, asked separately: the
     words are never trimmed on their way into the record (contract §3), and
     "did the author add anything of their own" is a blankness question. */
  const added = d.text
  const wrote = added.trim() !== ''
  /* EACH FINDING'S CHOICE IS SAID TOO, for whoever reads the Turn; what the
     server acts on is `chose.selections`, never these words. */
  const each =
    selections && pick.findings
      ? pick.findings.map((f) => `${SAID[selections[f.ref] ?? 'defer']}: ${f.label}`)
      : []
  const head = [pick.label, ...each].join('\n')
  return {
    parts: [
      { type: 'text', text: head + (wrote ? '\n\n' : '') },
      ...(wrote ? partsOf(added, d.marks) : []),
      ...refParts(head + added, d.refs),
      ...attachedParts(d.attached),
    ],
    text: head + (wrote ? '\n\n' + added : ''),
    chose: { expectation, option, label: pick.label, ...(selections ? { selections } : {}) },
  }
}

/** WHAT THE OWNER IS TOLD WHEN THEY WITHDRAW WITHOUT SAYING WHY. */
export const WITHDRAW_NEEDS_REASON =
  'Withdraw needs a reason. Write why in the field below, then press Withdraw.'

/** WHAT A REPLY SAYS WHEN IT WITHDRAWS A DECISION INSTEAD OF ANSWERING IT.
 *
 *  The reason is the owner's own words, typed in the same field an answer in
 *  their own words uses, and it is the whole of the Turn. `chose` names the
 *  decision and `withdraw: true`, so the server writes the act that closes it;
 *  the prose is never what closes it. A withdrawal only records -- it starts
 *  and continues nothing -- so the action is record-only whatever the draft
 *  says. No reason, no body: it throws, and the composer shows why. */
export const withdrawBody = (d: Draft, author: Id | null, topics: Id[], expectation: Id) => {
  if (!d.text.trim()) throw new Error(WITHDRAW_NEEDS_REASON)
  return {
    ...bodyOf({ ...d, action: 'record-only' }, author, topics, 'record-only'),
    action: 'record-only' as const,
    dispatch: [],
    chose: { expectation, withdraw: true as const },
  }
}

const SAID: Record<FindingChoice, string> = {
  pursue: 'Pursue',
  defer: 'Keep deferred',
  dismiss: 'Dismiss',
}

/** The POST body, built from the draft and nothing else.
 *
 *  `dispatch` carries only the addressees the owner marked for work, so the
 *  server never has to guess which mention meant "do this". An addressee who
 *  is merely addressed still appears in `addressed_to`, because being spoken
 *  to is a fact about the Turn whether or not anything runs. */
export const bodyOf = (
  d: Draft,
  author: Id | null,
  topics: Id[],
  fallback: Action = 'ask-mentis',
  seam: BodySeam = {},
) => {
  const action = actionOf(d, fallback)
  const audited = seam.references === 'audited'
  const refs = d.refs ?? []
  /* WHAT GOVERNS THE WORK goes wherever work is asked for: on each dispatched
     request, and on the request Ask Mentis records. Never under record-only,
     where nothing is owed and nothing runs. */
  const governed = d.use ? { governed: [...d.use.governed] } : {}
  /* WHAT ASK MENTIS WAS ASKED WITH goes only where Ask Mentis is what is
     being sent. Under `ask-participant` each dispatch carries its own
     selections, and under `record-only` nothing is owed and nothing runs, so
     sending permissions there would be the body contradicting the action. An
     empty selection is not sent at all: unsaid stays unsaid. */
  const ask = d.askMentis ? askMentisSpec(d.askMentis, !!seam.continuing) : {}
  return {
    author,
    /* `parts` is what the record keeps. `text` is still sent because the seam
       accepts either and older callers pass it; when parts are present the
       server uses those, so the authored references survive.
       EXACTLY WHAT WAS TYPED, NEVER TRIMMED (contract §3): leading and
       trailing whitespace, CR/LF, emoji and combining characters are the
       author's, and `text` is the exact projection of these parts -- which is
       what the managed door validates. A draft with no characters at all
       contributes no text part, so a chip-only or file-only send is parts
       without words rather than an empty word; blankness is asked separately
       (`isEmpty`, and the door's own check against what supplies content).
       The marks are offsets into these characters, so trimming them here used
       to move every authored reference in a draft that began with a space. */
    parts: [
      ...(d.text !== '' ? partsOf(d.text, d.marks) : []),
      ...(audited ? [] : refParts(d.text, refs)),
      ...attachedParts(d.attached),
    ],
    text: d.text,
    /* The selected objects, by identity, where the door audits them itself. */
    ...(audited && refs.length ? { references: refIdentities(refs) } : {}),
    addressed_to: d.to.map((a) => a.participant),
    topics,
    because: null,
    action,
    ...(action === 'ask-mentis' ? governed : {}),
    ...(action === 'ask-mentis' && Object.keys(ask).length ? { ask_mentis: ask } : {}),
    /* NOTHING TO DISPATCH UNDER `record-only`, decided here as well as at the
       server. Sending a dispatch the server then refuses would leave the
       interface's intent and the record's intent disagreeing in the log. */
    dispatch:
      action === 'record-only'
        ? []
        : d.to
            .filter((a) => a.dispatch)
            .map((a) => ({
              participant: a.participant,
              runtime: a.runtime ?? null,
              model: a.model ?? null,
              effort: a.effort ?? null,
              /* null: the designated Persona; an id: that one; 'none': none. */
              persona: a.persona ?? null,
              new_instance: !!a.newInstance,
              coordinate: !!a.coordinate,
              /* TAKING COORDINATION AWAY FROM WORK BEING CONTINUED is said, as
                 an explicit empty authority: `coordinate: false` alone means
                 "nothing said", which a continuation reads as inheriting. */
              /* GOVERNED OPERATIONS CHOSEN send the whole authority (E-1). */
              ...(grantedAuthority(a) !== undefined ? { authority: grantedAuthority(a) }
                : seam.continuing && a.decided?.includes('coordinate') && !a.coordinate ? { authority: [] as string[] } : {}),
              ...(a.node ? { node: a.node } : {}),
              ...(a.repository ? { repository: { path: a.repository } } : {}),
              ...governed,
              ...(a.followUp === undefined
                ? saidAsk(a, 'followUp', !!seam.continuing) ? { follow_up: 'ask' } : {}
                : { follow_up: a.followUp === 'unrestricted' ? 'unrestricted' : { depth: a.followUp } }),
              ...(a.consent ? { consent: consentSpec(a.consent) } : saidAsk(a, 'consent', !!seam.continuing) ? { consent: ASK_CONSENT } : {}),
              ...executionSpec(a),
            })),
  }
}

/* ------------------------------------------------------------------------ *
 * AN AUTHORED REFERENCE, KEPT AS ONE.
 *
 * WHAT WAS BEING THROWN AWAY. When somebody resolves or creates a Topic
 * inline, the composer knows two things exactly: the characters it wrote into
 * the sentence, and the Topic those characters ARE. It then flattened the
 * whole message to one text part and discarded the second. Everything
 * downstream was left to guess which `#Thermal` in the prose meant Thermal --
 * which is not answerable, because `#Thermal` also matches a Topic called
 * `Thermal drift`, and because the same words may appear twice with only one
 * of them a reference.
 *
 * A mark is that fact, held until it can be written down. It is NOT a second
 * kind of Topic membership: membership says this Turn is filed under that
 * Topic, and a mark says these particular characters name it. A Turn may have
 * either, both, or membership without any mark at all.
 *
 * THE SPAN IS TRACKED, NOT RE-FOUND. Offsets are moved by the edits that
 * happen around them and a mark whose own characters have changed is dropped.
 * That is what makes duplicates correct: the mark identifies WHICH occurrence,
 * and a second `#Thermal` typed by hand is prose because nobody resolved it.
 * ------------------------------------------------------------------------ */

export interface Mark {
  /** what this span names. A Topic files the Turn; a Conversation or a Turn
   *  is work being referred to. Different facts, so different part types,
   *  and neither is derived from the other. */
  kind?: 'topic' | 'conversation' | 'turn' | 'acquired'
  /** the identity this span names */
  topic: Id
  /** exactly the characters written, sigil included */
  text: string
  /** where they begin in the draft */
  start: number
}

/** Move marks across an edit, and drop any the edit went through.
 *
 *  The change between two versions of a textarea's value is found as a common
 *  prefix and a common suffix, which is what a single insertion, deletion or
 *  replacement looks like from the outside. It is not a general diff and does
 *  not need to be: anything it cannot account for shows up as a mark whose
 *  characters no longer match, and such a mark is dropped rather than moved to
 *  a place nobody put it.
 */
export function shiftMarks(marks: Mark[], before: string, after: string): Mark[] {
  if (before === after) return marks

  let p = 0
  const max = Math.min(before.length, after.length)
  while (p < max && before[p] === after[p]) p++
  let s = 0
  while (s < max - p && before[before.length - 1 - s] === after[after.length - 1 - s]) s++

  const oldEnd = before.length - s // end of the region that was replaced
  const delta = after.length - before.length

  const out: Mark[] = []
  for (const m of marks) {
    const end = m.start + m.text.length
    let moved: Mark
    if (end <= p) moved = m // wholly before the change
    else if (m.start >= oldEnd) moved = { ...m, start: m.start + delta } // wholly after
    else continue // the edit reached into it; it is no longer what it was
    // Kept only while the characters still say what the mark claims they say.
    if (after.slice(moved.start, moved.start + moved.text.length) === moved.text) out.push(moved)
  }
  return out
}

/** Add a mark, replacing any that overlaps it. */
export function withMark(marks: Mark[], next: Mark): Mark[] {
  const end = next.start + next.text.length
  return [
    ...marks.filter((m) => m.start + m.text.length <= next.start || m.start >= end),
    next,
  ].sort((a, b) => a.start - b.start)
}

/** The message as content parts: prose around typed references.
 *
 *  A Turn with no marks is one text part exactly as before, so nothing about
 *  an ordinary message changes shape. A Turn with marks is text, reference,
 *  text -- and the reference carries the Topic's IDENTITY, so no reader ever
 *  has to work out which characters meant what.
 */
export function partsOf(text: string, marks: Mark[]): Record<string, unknown>[] {
  /* VALIDATED HERE, NOT ASSUMED. `shiftMarks` returns early when nothing
     changed, so asking it to re-check the same text checks nothing: a mark
     left over from an edit it could not follow would then be written as a
     reference over whatever characters now sit at that offset. A mark is a
     claim about specific characters, so it is worth exactly as much as
     whether those characters are still there. */
  const kept = marks
    .filter((m) => text.slice(m.start, m.start + m.text.length) === m.text)
    .sort((a, b) => a.start - b.start)
  if (kept.length === 0) return [{ type: 'text', text }]

  const parts: Record<string, unknown>[] = []
  let at = 0
  for (const m of kept) {
    if (m.start < at) continue // overlapping; the earlier one already stands
    if (m.start > at) parts.push({ type: 'text', text: text.slice(at, m.start) })
    parts.push({ type: m.kind ?? 'topic', ref: m.topic, text: m.text })
    at = m.start + m.text.length
  }
  if (at < text.length) parts.push({ type: 'text', text: text.slice(at) })
  return parts
}
