/* THE FLUID COMPOSER, with every capability production's has (#187 #8,
 * #442 #4, completion stream B) in the #184 demo's presentation.
 *
 * AT REST, TWO QUIET LINES: where the post goes over "Message X...". Focused,
 * a subtle strip of tools appears -- Aa formatting, + attach, @ address,
 * # refer, Use... -- with the send control integrated at its end. Nothing in
 * the strip is the only way in: `@` and `#` typed in the text open the same
 * palette the buttons do (the buttons type the sigil, as production's do),
 * formatting has production's shortcuts, and files can be dropped or pasted.
 *
 * ONE COMPOSER PER SURFACE (#188, #448). The conversation has one; every
 * thread -- slid out, pinned, or full screen -- has its own, and each says,
 * in its one header line, exactly where its post goes. They never borrow each
 * other's target, so the line is always right.
 *
 * THE MEANING OF SENDING IS PRODUCTION'S. `actionOf` reads the draft, the
 * body is `bodyOf` of the same draft, so the button and the post cannot
 * disagree: Ask Mentis / Ask @someone / Record only, and a reply records
 * unless asked otherwise. What the button adds is who acts and where: "Ask
 * @Quill on codex" (composer/words.ts). The ▾ lists the choices with what
 * each does, so the choice is visible before it is made.
 *
 * WHERE IT GOES. `POST /fluid/api/posts`, Fluid's own command door, through
 * the same domain operation as production's. Nothing is reloaded after: the
 * store follows the change feed. */

import { useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import { CLIENT_HEADERS, read } from '../api'
import { fluidFetch } from './http'
import { Prose } from '../prose'
import {
  attachedParts,
  bodyOf,
  emptyDraft,
  isEmpty,
  partsOf,
  sendsNothing,
  shiftMarks,
  withRef,
  type Action,
  type Addressee,
  type Attached,
  type BodySeam,
  type Draft,
} from '../composer/draft'
import { useCapacity, useExecution } from '../composer/execution'
import { completeTrigger, triggerAt, type Trigger } from '../composer/trigger'
import { continueLine } from '../composer/markdown'
import * as nav from './nav'
import { store, type Id } from './store'
import { getJson, refreshPeopleAndTopics, usePeopleAndTopics, type Person } from './conversation/facts'
import { useAddressable } from './composer/useAddressable'
import { onAsk, posted } from './conversation/threads'
import { Float } from './composer/Float'
/* `@` and `#` LANDING, shared with Quiet Chat's composer (composer/choose.ts):
   moved out of this component unchanged so there is one reading of what a pick
   means, not one per composer. */
import { LATER, addressed, altTargetOf, choosePick, later, retextualise, retexted, topicAttached, withAddressee, withoutAddressee, workMarked } from './composer/choose'
import Palette, { type Pick } from './composer/Palette'
import SlashPalette from './composer/SlashPalette'
import { dropToken } from './composer/workflows'
import WorkflowSelector from './composer/WorkflowSelector'
import { chosenWorkflow, withWorkflow, without } from './composer/selection'
import TimerDialog from './composer/TimerDialog'
import FormDialog from './composer/FormDialog'
import Settings, { useDesignations, usePersonaNames } from './composer/Settings'
import Operations, { pillWarnings, type Inherited } from './composer/Operations'
import type { Continuation } from './composer/grants'
import { MARKS, markOf } from './composer/marks'
import { dropDraft, keptDraft, loadDraft, saveDraft } from './composer/drafts'
/* ONE SAVED PERMISSION CONFIGURATION, IN THIS BROWSER (permissionDefault.ts):
   read for this Brain and this owner, put into a fresh draft once, taken from
   the draft by whoever is marked for work, and taken back out wherever it
   does not belong -- another Brain's or owner's work, or a reply. A
   preference about what the controls start at, never an authority. WHEN each
   of those happens is `useDefault.ts`, which is mounted and driven by
   tests/permission_lifecycle_unit.mjs. */
import { askOf, chosenWords, savedOf, seedAddressees } from './composer/permissionDefault'
import { usePermissionDefault } from './composer/useDefault'
import { UNNAMED_POST, sendPost, unnamed } from './composer/post'
import MagnetAuthorization, { authorizeMessage, noOutside, type OutsideChoice } from './composer/MagnetAuthorization'
import { sendWords, tokenOf, whereOf } from './composer/words'
import { enforcementNote } from './composer/execmode'
import { DRAG, POST, dropped } from './workspace/keep'
import { draggedOf } from './conversation/linkDrop'
import { ObjectRefCard } from './render/ObjectRefPart'
import { agentLine, turnRefPart, type ObjectRefPart } from './render/objectRef'
import { routeKey, sendKey } from './composer/sendKey'
import { afterPost, pasteTakesOver, editorDiffers, editorMessage, partsDiffer, partsMessage, receiptDiffers, receiptMessage, receiptOf } from './composer/integrity'


const newOp = () => `fluid-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`
const num = (id: Id | null | undefined) => {
  const n = id ? store.posts.get(id)?.number : null
  return n != null ? `#${n}` : 'a post'
}

/** A NEW CONVERSATION NOT MADE YET (owner decision D1, #599): Home's column
 *  starts empty and unsaved, and NOTHING IS WRITTEN BEFORE THE FIRST POST
 *  (opr-eaf506149e8a). A Topic created or a name brought in before then is
 *  held in the draft (`LATER`) and said there; on the first post `create`
 *  makes the conversation (an unnamed one, #562), what was held is applied
 *  to it, and the post goes in. `made` is told once the first post is in it. */
export interface Starting {
  /** `op`: the operation key, the same on every retry of one first post */
  create: (op: string) => Promise<Id>
  made: (conversation: Id) => void
}

/* What a draft holds for the first post to apply -- a Topic not created yet
   (its name), and a name not brought in yet (its alias), in the places the
   real ids go once they exist -- is `LATER`/`later`, now in composer/choose.ts
   beside the code that writes them. */

/** A REQUEST FROM A WORKSPACE (workspaces/Column.tsx): the same draft and the same
 *  reading of it, sent to `POST /fluid/api/requests`, which says where it goes. A
 *  different `key` -- another selection, another destination -- is another request
 *  and has its own operation key, so a retry can never change what was first asked. */
export interface WorkspaceAsking {
  /** Only a managed Magnet adapter offers this one-exchange owner choice. */
  magnetAuthorization?: { allowed(): boolean }
  /** the draft's place, kept for the tab as any place's */
  where: string
  key: string
  heading: React.ReactNode
  /** `brain`: the Brain this submission was placed against, where its body carries anything
   *  scoped to one (`useDefault.ts`, `Sending.brain`); the write names it, so a server now
   *  serving another Brain refuses it. Null where the body carries nothing scoped. */
  send: (post: Record<string, unknown>, op: string, brain: string | null) => Promise<unknown>
  /** Optional surface-owned draft lifecycle. A mini Conversation keeps its
   * draft and unresolved send together across mounts/reloads; send settles
   * that draft itself, including a result arriving after this mount ends. */
  drafts?: {
    load(): Draft
    save(draft: Draft): void
    subscribe(changed: () => void): () => void
  }
  /** WHERE A DROPPED REFERENCE'S IDENTITY GOES on this surface's sends
   *  (`composer/draft.ts`, `BodySeam`). Unset is generic posting: the
   *  reference is a content part, as it has always been. `audited` is a door
   *  that takes the identity separately and validates the words against the
   *  exact authored parts, so no chip label or separator is written as if the
   *  author had typed it. */
  references?: BodySeam['references']
  /** WHAT THIS SURFACE HAS ATTACHED OUTSIDE THE DRAFT, and intends to send.
   *
   *  A Magnet's bar holds what the message is about beside the composer, not in
   *  the draft: the chip is the card's own working state and travels as the
   *  audited selector, so a draft with no characters is still a message with
   *  something in it (contract adm-c5c73679ac1e §3, "chip-only/file-only
   *  submissions are valid when a validated explicit reference supplies
   *  content"). Set, Send is live with no words typed and the words stay
   *  exactly the owner's -- nothing is written to make the button work. Unset
   *  is every generic caller: an empty draft is still nothing to send. */
  attached?: boolean
}

const noDraftSubscription = () => () => {}
const noExternalDraft = () => null

/** THE DRAFT KEPT FOR THIS PLACE, marked where it was ALREADY HERE: the words
 *  are the same either way, but a draft the owner left and came back to is
 *  not a fresh one, and the saved permission default fills in a fresh one
 *  only (composer/permissionDefault.ts, `seedable`). */
const restorable = (where: string): Draft => {
  const d = loadDraft(where)
  return keptDraft(where) ? { ...d, restored: true } : d
}

export default function Composer({ conversation, start, asking, replyTo, onClearReply, replyTarget, thread, autoFocus, onAutoFocused, operations, collapsible }: {
  /** null: a new conversation, made by `start` when it is first needed */
  conversation: Id | null
  start?: Starting
  asking?: WorkspaceAsking
  /** the post being replied to, wherever it lives; null for a new post */
  replyTo: Id | null
  onClearReply: () => void
  /** WHAT THE POST BEING ANSWERED IS, where the host knows it and this
   *  composer's own store does not (a Magnet's Conversation is read by the
   *  shared post store, not by Fluid's). Without it a reply to such a post
   *  says "Replying to a post", which tells the writer nothing (owner §6). */
  replyTarget?: { number: number | null; alias: string } | null
  /** set on a thread's own composer: the root of the thread it writes in */
  thread?: Id
  autoFocus?: boolean
  onAutoFocused?: () => void
  /** QUIET CHAT MARK 2's composer (quiet2/Dock.tsx; round 3, owner-approved):
   *  one line above the words -- where it goes on the left, and on the right
   *  a pill per addressee that is the way into THAT participant's Operations
   *  list (Operations.tsx; Alt+O), with its own remove ×. The same addressee,
   *  the same choices and the same draft as the Settings panel opened from a
   *  chip; only the chrome differs. Off, the composer is Fluid's exactly as it
   *  was. */
  operations?: boolean
  /** QUIET CHAT MARK 2 (usability 5.5): an expanded composer offers Collapse
   *  (and Escape, once nothing else is open, does the same). Collapsed, it is
   *  one line saying what the draft holds; opening it restores the draft
   *  exactly as it was -- words, attachments, who is addressed and each
   *  one's settings all live in the draft, which collapsing never touches.
   *  Off, the composer is Fluid's exactly as it was. */
  collapsible?: boolean
}) {
  const where = asking ? asking.where : thread ? `thread:${conversation}:${thread}` : `conversation:${conversation ?? 'new'}`
  const conv = conversation ? store.conversations.get(conversation) : undefined
  const parent = replyTo ? store.posts.get(replyTo) : undefined
  const [localDraft, setDraftState] = useState<Draft>(() => restorable(where))
  const externalDraft = useSyncExternalStore(asking?.drafts?.subscribe ?? noDraftSubscription,
    asking?.drafts?.load ?? noExternalDraft, asking?.drafts?.load ?? noExternalDraft)
  const draft = externalDraft ?? localDraft
  const [open, setOpen] = useState(false)
  /** collapsed by the writer (`collapsible`): the draft is kept, only hidden */
  const [folded, setFolded] = useState(false)
  const unfoldAt = useRef<HTMLButtonElement | null>(null)
  const focusOnUnfold = useRef(false)
  const [preview, setPreview] = useState(false)
  const [menu, setMenu] = useState(false)
  const [busy, setBusy] = useState(false)
  const [outside, setOutside] = useState<OutsideChoice>(noOutside)
  const [err, setErr] = useState<string | null>(null)
  const [me, setMe] = useState<Id | null>(store.me)
  const [trigger, setTrigger] = useState<Trigger | null>(null)
  const [opened, setOpened] = useState<Id | null>(null)
  /** whose Operations Alt+O opens: the pill last opened */
  const [lead, setLead] = useState<Id | null>(null)
  const [floating, setFloating] = useState<null | 'format' | 'workflow'>(null)
  /** ordinary Ask Mentis's permission panel, open from the top line */
  const [askPerm, setAskPerm] = useState(false)
  const [activeHelper, setActiveHelper] = useState<'timer' | 'form' | null>(null)
  const [dragging, setDragging] = useState<false | 'file' | 'ref'>(false)
  const [creating, setCreating] = useState(false)
  const [wantRuntimes, setWantRuntimes] = useState(false)
  const box = useRef<HTMLTextAreaElement>(null)
  const files = useRef<HTMLInputElement>(null)
  const section = useRef<HTMLElement | null>(null)
  const pending = useRef<[number, number] | null>(null)
  const paletteKeys = useRef<((e: React.KeyboardEvent) => boolean) | null>(null)
  const answered = useRef<{ start: number; name: string; exact?: boolean } | null>(null)
  const anchors = useRef<Record<string, HTMLButtonElement | null>>({})
  const workflowAt = useRef<HTMLButtonElement | null>(null)
  const askAt = useRef<HTMLButtonElement | null>(null)
  const caretAt = useRef<HTMLButtonElement | null>(null)
  const menuEdge = useRef<'first' | 'last'>('first')
  /* Each addressee's pill, so focus can go back to the one that opened
     Operations, and on to a neighbour when one is removed. */
  const pills = useRef<Record<string, HTMLButtonElement | null>>({})
  const refocus = useRef<Id | 'box' | null>(null)
  useLayoutEffect(() => {
    const to = refocus.current
    if (!to) return
    refocus.current = null
    ;(to === 'box' ? box.current : pills.current[to] ?? box.current)?.focus()
  })

  /** WHERE THESE PERMISSION CONTROLS ARE OFFERED AT ALL: Quiet Chat's
   *  composer (`operations`), and a workspace's ask -- which is drawn by the
   *  older Fluid shell but is new original Work all the same, sent to
   *  `POST /fluid/api/requests` (`WorkspaceAsking`, workspaces/Column.tsx).
   *  Legacy Fluid's conversation composer is untouched. */
  const permissionsHere = !!operations || !!asking
  /** NEW ORIGINAL WORK: not a reply, and not a post in a thread. A workspace's
   *  ask IS new original Work and is included; what is excluded is what
   *  continues something already recorded, which keeps the permissions
   *  recorded for it. */
  const freshWork = !replyTo && !thread
  /* WHOEVER IS NEWLY MARKED FOR WORK TAKES A COPY of the permission
     selections this draft was filled in with (`seedAddressees`), through one
     seam and only where the default applies at all. */
  const seedWork = (d: Draft): Draft => seedAddressees(d, permissionsHere && freshWork)
  /* ONE DRAFT PER PLACE, kept for the tab (composer/drafts.ts). A draft that
     was ALREADY kept here is marked as restored, because the saved default
     fills in a draft started here and never one the owner left (`seedable`). */
  const setDraft = (fn: Draft | ((d: Draft) => Draft)) => {
    if (asking?.drafts) {
      const d = asking.drafts.load()
      asking.drafts.save(seedWork(typeof fn === 'function' ? fn(d) : fn))
    } else setDraftState((d) => { const next = seedWork(typeof fn === 'function' ? fn(d) : fn); saveDraft(where, next); return next })
  }
  useEffect(() => { setDraftState(restorable(where)); setTrigger(null); setActiveHelper(null) }, [where])

  /* ONE OPERATION KEY PER DRAFT: a retry after a lost answer is the same post.
     Settling what the draft held (below) changes the draft without anybody
     editing it, so the draft it settled to keeps the key (opr-844677304102). */
  const op = useRef(newOp())
  const settledTo = useRef<Draft | null>(null)
  const same = (a: Draft, b: Draft | null) => a === b || (!!b && JSON.stringify(a) === JSON.stringify(b))
  useEffect(() => { if (!same(draft, settledTo.current)) op.current = newOp() }, [draft, replyTo, conversation, asking?.key])
  /* ONE KEY FOR WHAT THE FIRST POST APPLIES: the conversation made, each Topic
     created and each name brought in are asked under it, so a retry after an
     answer that was lost is answered with what was done, never done twice
     (opr-4d9dfcd3cb67). It is the draft's until the post is in. */
  const settling = useRef(newOp())
  useEffect(() => { settling.current = newOp() }, [where])
  /* The conversation a new one became, once made: a retry, a Topic and the
     post all go into the same one, never a second. */
  const made = useRef<Id | null>(null)
  useEffect(() => { made.current = null }, [conversation])
  const ensure = async (): Promise<Id> => {
    if (conversation) return conversation
    if (!made.current) {
      if (!start) throw new Error('nowhere to write this')
      made.current = await start.create(`${settling.current}:conversation`)
    }
    return made.current
  }

  useEffect(() => {
    void store.loadMe().then((m) => setMe(m)).catch((e: Error) => setErr(e.message))
  }, [])

  /* -- WHAT NEW WORK STARTS AT -------------------------------------------
     One saved permission configuration, in this browser, for the Brain this
     page is bound to and the owner acting. The lifecycle is `useDefault.ts`:
     it subscribes to the Brain and takes the owner (both answered after this
     mounts), reads what is saved, fills a fresh draft in ONCE, and takes a
     materialised default back out of a draft that has left what it was for
     -- another Brain or owner, or a reply. It fails closed: no scope, and
     nothing is read, filled in or saved. */
  const { scope, sending: placed, preferenceFor } = usePermissionDefault({
    enabled: permissionsHere, fresh: freshWork, owner: me, draft, setDraft,
  })

  /* What this machine can run, and what each runtime has left: asked only
     once something will show it (production's rule -- it is subprocess work). */
  useEffect(() => { if ((trigger && trigger.sigil === '@') || opened) setWantRuntimes(true) }, [trigger, opened])
  const ex = useExecution(wantRuntimes)
  const cap = useCapacity(wantRuntimes)
  /* Read with the conversation's posts first (deferred), but at once as soon
     as somebody is writing here: focused, a sigil typed, or a chip opened. */
  const facts = usePeopleAndTopics(conversation ?? made.current, !(open || trigger || opened))
  /* `@` beyond this conversation searches the names, once typing pauses. */
  const everyone = useAddressable(trigger && trigger.sigil === '@' ? trigger.query : '')
  /* This conversation's people, most recently involved first: who wrote or
     was addressed most recently, from the posts in hand -- a fact about the
     record, never a score. */
  const here: Person[] = useMemo(() => {
    const ps = facts.data?.participants ?? []
    const coll = store.collections.get('conversation:' + conversation)
    const seen = new Map<Id, number>()
    ;(coll?.items ?? []).forEach((it, i) => {
      const p = store.posts.get(it.id)
      if (!p) return
      seen.set(p.author, i)
      for (const a of p.addressed_to ?? []) seen.set(a, i)
    })
    return [...ps].sort((a, b) => (seen.get(b.participant) ?? -1) - (seen.get(a.participant) ?? -1))
  }, [facts.data, conversation, trigger])
  const declared = facts.data?.participants ?? []
  const personaName = usePersonaNames(draft.to.some((a) => !!a.persona && a.persona !== 'none'))
  /* Whose designated Persona the chips say: everybody asked to work. */
  const designated = useDesignations(draft.to.filter((a) => a.dispatch).map((a) => a.participant))

  /* A reply target named from outside opens the composer on it. A thread's
     composer always has one (the thread), so it opens only when asked for
     (`onAsk`, below) -- opening a thread never takes the caret. */
  useEffect(() => { if (replyTo && !thread) { unfold(true); setOpen(true); box.current?.focus() } }, [replyTo, thread]) // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (autoFocus) { unfold(true); setOpen(true); box.current?.focus(); onAutoFocused?.() }
  }, [autoFocus, onAutoFocused]) // eslint-disable-line react-hooks/exhaustive-deps
  /* A thread's composer is asked for by name (Reply, in its thread). */
  useEffect(() => (thread ? onAsk((root) => { if (root === thread) { unfold(true); setOpen(true); box.current?.focus() } }) : undefined), [thread]) // eslint-disable-line react-hooks/exhaustive-deps
  /* opened again: the caret goes back to the words, once they are drawn */
  useLayoutEffect(() => {
    if (folded || !focusOnUnfold.current) return
    focusOnUnfold.current = false
    box.current?.focus()
  }, [folded])

  useLayoutEffect(() => {
    if (pending.current && box.current) {
      const [s, e] = pending.current
      pending.current = null
      box.current.setSelectionRange(s, e)
      box.current.focus()
    }
  })

  /* -- what sending means, right now: production's reading of the draft. A
        reply records unless asked otherwise; a new post asks Mentis. ------ */
  const fallback: Action = replyTo || thread ? 'record-only' : 'ask-mentis'
  const words = sendWords(draft, fallback, declared)
  const placeName = conv?.name ?? (conversation ? 'this conversation' : 'a new conversation')
  const to = draft.to.map((a) => a.alias).join(', ')
  /* A REPLY IS ADDRESSED TO WHOEVER WROTE WHAT IT ANSWERS (A5b; production's
     ThreadRail): unless the draft names somebody itself -- an explicit `@`
     is the writer overriding that, and adding the author back would
     contradict them -- or the writer is answering themselves. Said in the
     line above the box, so it is never a surprise. */
  const answering = replyTo ? store.posts.get(replyTo) : undefined
  const byDefault = !!answering && !draft.to.length && !!me && answering.author !== me ? answering : null
  const parentElsewhere = parent && parent.home && parent.home !== conversation
  /** The host's own words for the post being answered: its number and who
   *  wrote it, both the record's. */
  const said = replyTo && replyTarget
    ? `${replyTarget.number !== null ? `#${replyTarget.number}` : 'a post'}${replyTarget.alias ? ` · ${replyTarget.alias.replace(/^@/, '')}` : ''}`
    : null
  const heading = thread
    ? replyTo && replyTo !== thread
      ? <>Replying to <b>{num(replyTo)}</b> in the thread of {num(thread)}</>
      : parentElsewhere
        ? <>Replying in the thread of {parent!.home_name ?? 'another conversation'} {num(thread)}, in <b>{placeName}</b></>
        : <>Replying in the thread of <b>{num(thread)}</b></>
    : said
      ? <>Replying to <b>{said}</b></>
    : parent
      ? parentElsewhere
        ? <>Replying to {parent.home_name ?? 'another conversation'} {num(replyTo)}, in <b>{placeName}</b></>
        : <>Replying to <b>{num(replyTo)}</b></>
      : replyTo
        ? <>Replying to <b>{num(replyTo)}</b></>
      : asking ? asking.heading : <>Posting to <b>{placeName}</b></>

  /* -- the text, the trigger and the marks ------------------------------- */
  const look = (text: string, caret: number) => {
    const t = triggerAt(text, caret)
    if (!t) { answered.current = null; setTrigger(null); return }
    const a = answered.current
    const q = t.query.toLowerCase(), n = a ? a.name.toLowerCase() : ''
    setTrigger(a !== null && a.start === t.start && (a.exact ? q === n : q.startsWith(n)) ? null : t)
  }
  const setText = (text: string, caret?: [number, number]) => {
    if (caret) pending.current = caret
    setDraft((d) => ({ ...d, text, to: retextualise(text, d.to), marks: shiftMarks(d.marks, d.text, text) }))
  }
  const onChange = (e: React.ChangeEvent<HTMLTextAreaElement>) => {
    const v = e.target.value
    setDraft((d) => ({ ...d, text: v, to: retextualise(v, d.to), marks: shiftMarks(d.marks, d.text, v) }))
    look(v, e.target.selectionStart)
  }
  const mark = (apply: (t: string, s: number, e: number) => { text: string; start: number; end: number }) => {
    const el = box.current
    if (!el) return
    const out = apply(draft.text, el.selectionStart, el.selectionEnd)
    setText(out.text, [out.start, out.end])
  }
  /* The @ and # buttons TYPE THE SIGIL, so there is one palette and one grammar. */
  const openSigil = (sigil: '@' | '#') => {
    const el = box.current
    /* At the caret while writing; at the end when the field was not in use
       (just back from the preview, say), never inside the first word. */
    const at = el && document.activeElement === el ? el.selectionStart : draft.text.length
    const before = draft.text.slice(0, at)
    const ins = (before && !/\s$/.test(before) ? ' ' : '') + sigil
    const text = before + ins + draft.text.slice(at)
    const caret = at + ins.length
    answered.current = null
    setDraft((d) => ({ ...d, text }))
    pending.current = [caret, caret]
    setOpen(true)
    look(text, caret)
  }
  const insertBlock = (t: Trigger | null, block: string) => {
    const el = box.current
    const at = el && document.activeElement === el ? el.selectionStart : draft.text.length
    const start = t ? t.start : at
    const end = t ? t.end : at
    const before = draft.text.slice(0, start)
    const after = draft.text.slice(end)
    const padBefore = before.length > 0 && !before.endsWith('\n') ? (before.endsWith('\n\n') ? '' : before.endsWith('\n') ? '\n' : '\n\n') : ''
    const padAfter = after.length > 0 && !after.startsWith('\n') ? (after.startsWith('\n\n') ? '' : after.startsWith('\n') ? '\n' : '\n\n') : '\n'
    const inserted = padBefore + block + padAfter
    const nextText = before + inserted + after
    const nextCaret = before.length + inserted.length
    setText(nextText, [nextCaret, nextCaret])
    setTrigger(null)
    setActiveHelper(null)
    answered.current = null
    pending.current = [nextCaret, nextCaret]
    el?.focus()
  }
  const openTimer = () => {
    setOpen(true)
    setActiveHelper('timer')
    setTrigger(null)
  }
  const complete = (t: Trigger, label: string) => {
    const written = t.sigil + label.replace(/^[@#]/, '')
    try { return completeTrigger(draft.text, t, written) } catch {
      const fresh = box.current ? triggerAt(draft.text, box.current.selectionStart) : null
      return fresh ? completeTrigger(draft.text, fresh, written) : null
    }
  }
  const land = (t: Trigger, out: { caret: number }, label: string) => {
    pending.current = [out.caret, out.caret]
    answered.current = { start: t.start, name: label.replace(/^[@#]/, '') }
    setTrigger(null)
  }
  const address = (t: Trigger, next: Addressee) => {
    const out = complete(t, next.alias)
    if (!out) { setTrigger(null); return }
    setDraft((d) => addressed(d, out.text, next))
    land(t, out, next.alias)
  }
  const attachTopic = (t: Trigger, id: Id, name: string) => {
    const out = complete(t, name)
    if (!out) { setTrigger(null); return }
    setDraft((d) => topicAttached(d, t, out.text, id, name))
    land(t, out, name)
  }
  const markWork = (t: Trigger, id: Id, said: string, kind: 'conversation' | 'turn' | 'acquired') => {
    const out = complete(t, said)
    if (!out) { setTrigger(null); return }
    setDraft((d) => workMarked(d, t, out.text, id, said, kind))
    land(t, out, said)
  }
  /* ONE WAY INTO THE DEDICATED WORKFLOW SURFACE. The toolbar control, its
     configuration chip and both slash aliases call this. A slash token is
     configuration, not authored prompt text, so it is removed first. */
  const openWorkflow = (toggle = false) => {
    const t = trigger
    const out = t && draft.text.slice(t.start, t.end) === '/' + t.query ? dropToken(draft.text, t) : null
    if (out) {
      setDraft((d) => retexted(d, out.text))
      pending.current = [out.caret, out.caret]
    }
    answered.current = null
    setTrigger(null)
    setActiveHelper(null)
    setFloating((at) => toggle && at === 'workflow' ? null : 'workflow')
  }
  /* A NAME FROM ELSEWHERE IS BROUGHT IN, through the conversation's own seam
     (production's onSummon): the answer says whether it was new. */
  const bringIn = async (into: Id, alias: string, op?: string) => {
    const got = await getJson<{ participant: Id; alias: string; created: boolean }>(`/api/conversations/${encodeURIComponent(into)}/participants`, {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(op ? { alias, author: me, op } : { alias }),
    })
    refreshPeopleAndTopics(into)
    return got
  }
  const createTopic = async (into: Id, name: string, op?: string) => {
    const r = await getJson<{ topic: Id; name: string }>(`/api/conversations/${encodeURIComponent(into)}/topics`, {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ name, author: me, ...(op ? { op } : {}) }),
    })
    refreshPeopleAndTopics(into)
    return r
  }
  /* Not made yet: nowhere to write to, so it is held in the draft. */
  const writing = conversation ?? made.current
  const choose = (p: Pick) => choosePick(p, {
    trigger, writing, me, creating, setCreating, setErr, setTrigger,
    address, attachTopic, markWork, bringIn, createTopic,
  })

  /* -- attaching: paste, drop and the picker, one path, staged at once ------ */
  const patchAttached = (id: string, patch: Partial<Attached>) =>
    setDraft((d) => ({ ...d, attached: d.attached.map((a) => (a.id === id ? { ...a, ...patch } : a)) }))
  const attach = (list: File[]) => {
    for (const f of list) {
      const id = `att-${Math.random().toString(36).slice(2)}`
      const mime = f.type || 'application/octet-stream'
      setDraft((d) => ({ ...d, attached: [...d.attached, { id, name: f.name || 'pasted', mime, size: f.size, state: 'sending',
        preview: mime.startsWith('image/') ? URL.createObjectURL(f) : undefined }] }))
      fluidFetch('/api/artifacts', { method: 'POST', headers: { 'Content-Type': mime, 'X-Mentis-Upload': '1' }, body: f })
        .then(async (r) => { const j = await r.json(); if (!r.ok) throw new Error(j.error ?? r.statusText); patchAttached(id, { ref: j.staged, state: 'held' }) })
        .catch((e: Error) => patchAttached(id, { state: 'failed', error: e.message }))
    }
  }
  /* Something Mentis already holds, dragged from a post: referenced, not re-sent. */
  const attachHeld = (ref: string) => {
    const id = `att-${Math.random().toString(36).slice(2)}`
    setDraft((d) => (d.attached.some((a) => a.ref === ref) ? d : { ...d, attached: [...d.attached, { id, name: ref, mime: '', size: 0, ref, state: 'sending' }] }))
    fluidFetch(`/api/artifacts/${ref}?describe=1`, { headers: { ...CLIENT_HEADERS } }).then((r) => r.json()).then((d) => {
      if (d.state !== 'held') throw new Error(`Mentis does not hold that (${d.state})`)
      patchAttached(id, { name: String(d.name ?? ref), mime: String(d.claimed_media_type ?? ''), size: Number(d.size ?? 0), state: 'held',
        preview: d.treatment?.view === 'image' ? `/api/artifacts/${ref}` : undefined })
    }).catch((e: Error) => patchAttached(id, { state: 'failed', error: e.message }))
  }
  const onDrop = (e: React.DragEvent) => {
    e.preventDefault()
    setDragging(false)
    setOpen(true)
    /* AN OBJECT OR A POST FROM FLUID IS A REFERENCE (W4, DROP.md): a chip in
       the draft, written only when it is sent. Nothing is copied. */
    const fluid = dropped(e)
    if (fluid) {
      void draggedOf(fluid).then((d) => {
        if (!d) { setErr('what was dropped could not be read, so no reference was added'); return }
        const part = d.kind === 'object' ? d.part : turnRefPart(d.post, conversation, d.post.home)
        setDraft((x) => ({ ...x, refs: withRef(x.refs, { part: { ...part } }) }))
      })
      return
    }
    const fs = [...e.dataTransfer.files]
    if (fs.length) return attach(fs)
    const uri = e.dataTransfer.getData('text/uri-list') || e.dataTransfer.getData('text/plain')
    const m = /\/api\/artifacts\/(adm-[0-9a-f]+)/.exec(uri ?? '')
    if (m) { try { if (new URL(uri, location.href).origin === location.origin) attachHeld(m[1]) } catch { /* not a URL */ } }
  }

  /* -- sending ------------------------------------------------------------ */
  const sending = draft.attached.some((a) => a.state === 'sending')
  /* WHAT THE DRAFT HELD, APPLIED to the conversation now made, before the
     post goes in: each name brought in, each Topic created, and its real id
     put where the held one was. Each is kept in the draft as it is done, so
     a retry after a failure does not do it twice -- and each is asked under
     the draft's settling key, so one whose answer was lost is not done twice
     either. The draft it settles to is not an edit: the post keeps its key. */
  const settle = async (d: Draft, into: Id): Promise<Draft> => {
    let cur = d
    const swap = (apply: (x: Draft) => Draft) => {
      cur = apply(cur)
      setDraft((x) => { const next = apply(x); settledTo.current = next; return next })
    }
    for (const a of d.to.filter((x) => x.participant.startsWith(LATER.name))) {
      const got = await bringIn(into, a.alias, `${settling.current}:name:${a.alias}`)
      swap((x) => ({ ...x, to: x.to.map((y) => (y.participant === a.participant
        ? { ...y, participant: got.participant, summoned: got.created, newInstance: got.created } : y)) }))
    }
    const held = new Set([...d.topics, ...d.marks.map((m) => m.topic)].filter((id) => id.startsWith(LATER.topic)))
    for (const id of held) {
      const r = await createTopic(into, id.slice(LATER.topic.length), `${settling.current}:${id}`)
      swap((x) => ({ ...x, topics: x.topics.map((y) => (y === id ? r.topic : y)),
        marks: x.marks.map((m) => (m.topic === id ? { ...m, topic: r.topic } : m)) }))
    }
    return cur
  }
  /* NOTHING TO SEND: no words, nobody addressed, nothing attached to the draft
     AND nothing the surrounding surface has attached and means to send with it
     (`WorkspaceAsking.attached`, `composer/draft.ts`). Only the send gate reads
     this: what the composer draws, puts away and keeps is still decided by the
     draft itself, so a card whose chip is simply present does not force an
     expanded composer. */
  const nothingToSend = sendsNothing(draft, asking?.attached)
  const go = async (as?: Action) => {
    if (busy || nothingToSend || !me) return
    if (sending) { setErr('still sending an attachment to Mentis'); return }
    /* WHAT IS SENT IS WHAT IS SHOWN (composer/integrity.ts). The post is built
       from the draft's words; the owner reads the editor. Where the two
       differ, nothing is sent and the editor's text becomes the draft, so the
       next send is exactly what is on screen. */
    const shown = box.current ? box.current.value : null
    const differs = editorDiffers(shown, draft.text)
    if (differs) { setText(shown as string); setErr(editorMessage(differs)); return }
    const spelled = draft.text !== '' ? partsDiffer(partsOf(draft.text, draft.marks), draft.text) : null
    if (spelled) { setErr(partsMessage(spelled)); return }
    if (draft.attached.some((a) => a.state === 'failed')) { setErr('an attachment did not reach Mentis; remove it or attach it again'); return }
    setBusy(true)
    setErr(null)
    try {
      if (asking) {
        /* What a first post applies goes into the Conversation it is made in, and
           where this goes is the door's to say. */
        if (draft.to.some((a) => later(a.participant)) || draft.topics.some(later) || draft.marks.some((m) => later(m.topic)))
          throw new Error('A new name or Topic needs a Conversation first: address somebody already known, or ask without it.')
        /* WHERE THIS IS GOING, BEFORE IT IS BUILT (`sending`): a workspace's
           ask is sent the moment it is asked for, so the Brain and owner it
           would be recorded for are resolved HERE -- a permission filled in
           for another Brain or another owner is left out of the body, and a
           submission the page cannot place is not sent at all.
           AND THE WRITE NAMES WHAT IT WAS PLACED AGAINST (`ready.brain`):
           this page guards none of its writes, so a server that has come to
           serve another Brain since refuses the ask itself rather than
           recording these values in that Brain's Work. */
        const ready = await placed(as ? { ...draft, action: as } : draft)
        if (!ready.ok) { setErr(ready.why); return }
        const d = ready.draft
        if (unnamed(d, ready.brain)) { setErr(UNNAMED_POST); return }
        const authored = bodyOf(d, me, d.topics, fallback, { references: asking.references })
        await asking.send(asking.magnetAuthorization
          ? authorizeMessage(authored, outside, asking.magnetAuthorization.allowed()) : authored, op.current, ready.brain)
        setOutside(noOutside)
        for (const a of draft.attached) if (a.preview?.startsWith('blob:')) URL.revokeObjectURL(a.preview)
        if (!asking.drafts) {
          dropDraft(where)
          setDraftState(emptyDraft())
        }
        setPreview(false)
        setMenu(false)
        /* BACK TO ITS MINIMAL STATE ONCE THE MESSAGE IS AWAY (owner §6), where
           the host asked for a collapsible composer. Only when nothing is left
           to write in: a host-owned draft that still holds words -- typed while
           this send was on its way, so the store kept it rather than settling
           it -- needs the composer open, and keeps it open. A send that failed
           never reaches here, so a refused or uncertain send keeps its draft
           and its expanded composer. */
        if (collapsible) {
          const left = asking.drafts ? asking.drafts.load() : emptyDraft()
          if (isEmpty(left)) {
            setTrigger(null); setActiveHelper(null); setOpened(null); setFloating(null); setAskPerm(false)
            setFolded(false)
            setOpen(false)
            onClearReply()
          }
        }
        return
      }
      /* PLACED BEFORE ANYTHING IS WRITTEN: the scope is resolved, and the
         draft placed against it, before the Conversation is made and before
         what the draft held is applied -- a submission that is not to be sent
         writes nothing on the way to finding that out. `settle` changes who
         and what is named, never a permission, so the placed draft is what
         it settles, and what it carries is already known here. */
      const ready = await placed(as ? { ...draft, action: as } : draft)
      if (!ready.ok) { setErr(ready.why); return }
      if (unnamed(ready.draft, ready.brain)) { setErr(UNNAMED_POST); return }
      const into = await ensure()
      const d = await settle(ready.draft, into)
      const built = bodyOf(d, me, d.topics, fallback, { continuing: !freshWork })
      const answered = replyTo ? store.posts.get(replyTo) : undefined
      if (answered && !built.addressed_to.length && answered.author !== me) built.addressed_to = [answered.author]
      const body = { ...built, conversation: into, ...(replyTo ? { replies_to: replyTo } : {}), op: op.current }
      /* AND THE WRITE NAMES WHAT IT WAS PLACED AGAINST (`sendPost`, re-review
         R1): this page guards none of its writes, and a draft restored into it
         keeps the values it was filled in with on the Brain it was written on,
         so a server that has come to serve another Brain since refuses the post
         itself rather than recording those values in that Brain's Work. A body
         carrying nothing scoped names no Brain and goes as it always did. */
      const sent = await receiptOf(body.parts, body.text)
      const got = await sendPost(body, d, ready.brain) as { post: Id; received?: unknown; [more: string]: unknown }
      /* WHAT ARRIVED IS WHAT WAS SENT: the door's receipt against the same
         measure of this body. A difference keeps the words here, under a new
         key so sending them again is a new post, and says so. */
      const lost = receiptDiffers(sent, got.received)
      const then = afterPost(lost)
      if (then.revokePreviews) for (const a of draft.attached) if (a.preview?.startsWith('blob:')) URL.revokeObjectURL(a.preview)
      settling.current = newOp()
      if (then.newKey) op.current = newOp()
      if (lost) setErr(receiptMessage(lost))
      if (then.clearDraft) {
        dropDraft(where)
        setDraftState(emptyDraft())
      }
      setPreview(false)
      setMenu(false)
      if (then.clearReply) onClearReply()
      if (thread) posted(thread)
      /* Written while the conversation is read around an older post: the new
         post is at its newest, so the conversation goes there and reads it. */
      const held = store.collections.get('conversation:' + into)
      const away = then.follow && !thread && !replyTo && !!held && held.newer > 0
      void store.posted(got.post, into, replyTo).then(() => {
        if (away) void store.loadConversation(into).then(() =>
          nav.read(into, got.post, store.posts.get(got.post)?.number ?? null))
      })
      /* A new conversation is made now, with its first post: it goes on there
         -- unless what arrived is not what was sent, and the words and the
         message saying so stay here, where they are seen (a resend goes into
         the same Conversation: `ensure` keeps it). */
      if (!conversation && then.follow) start?.made(into)
    } catch (e) {
      /* A key refused as another request's stays refused: the next try is a new one. */
      if ((e as { refusal?: string }).refusal === 'conflict') op.current = newOp()
      setErr((e as Error).message)
    } finally {
      setBusy(false)
    }
  }

  const onKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    /* THE SEND KEYS SEND, palette open or not. A palette took Ctrl/⌘ Enter
       as "pick": it rewrote the token at the caret -- a trailing `/word`
       dropped, `@Rev` or `#Ops` completed, a Topic created -- and sent
       nothing (reproduced, instr-integrity repro-before). Sending closes the
       palette and sends the words exactly as written. */
    const route = routeKey(e, trigger ? paletteKeys.current : null, e.nativeEvent.isComposing)
    if (route === 'palette') { e.preventDefault(); return }
    if (route === 'composing') return
    if (trigger && route !== null) { answered.current = { start: trigger.start, name: trigger.query, exact: true }; setTrigger(null) }
    if (route === 'record-only') { e.preventDefault(); void go('record-only'); return }
    if (e.ctrlKey || e.metaKey) {
      const m = markOf(e)
      if (m) { e.preventDefault(); mark(m.apply); return }
      if (sendKey(e) === 'send') { e.preventDefault(); void go(); return }
    }
    if (e.key === 'Enter' && e.shiftKey) {
      const out = continueLine(draft.text, e.currentTarget.selectionStart)
      if (out) { e.preventDefault(); setText(out.text, [out.start, out.end]) }
      return
    }
    /* A plain Enter is a newline (the textarea's own), never a send: as in
       the Quiet composer, sending is Ctrl/⌘ Enter or the button (`sendKey`). */
    if (e.key === 'Escape') {
      if (trigger) setTrigger(null)
      else if (activeHelper) setActiveHelper(null)
      else if (preview) setPreview(false)
      else if (menu) setMenu(false)
      else if (floating === 'format') setFloating(null)
      else if (collapsible) { e.preventDefault(); collapse() }
    }
  }
  const reprobe = (e: React.SyntheticEvent<HTMLTextAreaElement>) => look(e.currentTarget.value, e.currentTarget.selectionStart)

  const closed = !open && isEmpty(draft) && (thread ? !replyTo || replyTo === thread : !replyTo)
  const workflow = chosenWorkflow(draft.use)
  const workflowChoice = draft.use?.workflowChoice ?? (workflow ? 'explicit' : 'automatic')
  const workflowPerson = draft.to.find((a) => a.dispatch)
  const workflowPersona = workflowPerson?.persona && workflowPerson.persona !== 'none' ? workflowPerson.persona : null
  const otherGoverned = (draft.use?.governed ?? []).filter((g) => g !== workflow)
  /* COLLAPSED: a draft (or a reply chosen) put away by the writer. An empty
     composer with nothing chosen has nothing to keep: it is simply closed. */
  const kept = !isEmpty(draft) || (thread ? !!replyTo && replyTo !== thread : !!replyTo)
  const foldedNow = !!collapsible && folded && kept
  /** opens a collapsed composer again, the draft as it was (`focus`: the
   *  caret back in the words once they are drawn) */
  function unfold(focus = false) {
    if (!folded) return
    focusOnUnfold.current = focus
    setFolded(false)
  }
  /** COLLAPSE: everything open in the composer closes; the draft is not
   *  touched. Focus stays with the composer, on the line that opens it. */
  const collapse = () => {
    setTrigger(null); setActiveHelper(null); setMenu(false); setOpened(null); setFloating(null); setAskPerm(false)
    setOpen(false)
    if (kept) { setFolded(true); requestAnimationFrame(() => unfoldAt.current?.focus()) }
    else box.current?.blur()
  }
  useEffect(() => { if (folded && !kept) setFolded(false) }, [folded, kept])
  const collapseButton = collapsible && !closed ? (
    <button type="button" className="fc-collapse" onClick={collapse} onMouseDown={(e) => e.preventDefault()}
      title="Collapse the composer: the draft, attachments and who is addressed are kept (Esc)" aria-label="Collapse the composer; the draft is kept">
      <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d="m3 4.5 3 3 3-3" /></svg>
      <span>Collapse</span>
    </button>
  ) : null
  const topicName = (id: Id) => (id.startsWith(LATER.topic) ? id.slice(LATER.topic.length) : facts.data?.topics.find((t) => t.id === id)?.name ?? id)
  const waiting = [...draft.to.filter((a) => later(a.participant)).map((a) => a.alias), ...draft.topics.filter(later).map((t) => '#' + topicName(t))]
  const rows = Math.min(10, Math.max(2, draft.text.split('\n').length))
  const who = opened ? draft.to.find((a) => a.participant === opened) : undefined
  /* WHAT THE WORK THIS REPLY WOULD CONTINUE CARRIES NOW, read from the server
     that enforces it, so the panel shows that instead of blank defaults and a
     choice reads as a change from it. Only for one unambiguous candidate. */
  /* THE READ IS STATE OF ITS OWN (rev3): not read yet, read (with how many
     Works it could continue), or failed -- never "nothing", which looked
     like new Work while the read was pending or after it failed, so an
     authority choice made then replaced what the work holds. Kept against
     the read it answers (`key`), so a stale answer for another addressee or
     reply is never taken for this one's. */
  const whose = askPerm ? 'ask-mentis' : who?.dispatch ? who.participant : null
  const [reread, setReread] = useState(0)
  const contKey = replyTo && whose && operations ? `${replyTo}|${whose}|${reread}` : null
  const [contRead, setContRead] = useState<{ key: string; got: Continuation } | null>(null)
  useEffect(() => {
    /* an Ask Mentis reply is handed to the one open request it follows up */
    if (!contKey || !replyTo || !whose) return
    let live = true
    void read<{ candidates: { number: number; coordinate: boolean; authority?: string[]; consent: { mode: Inherited['consentMode'] };
      follow_up: 'ask' | 'unrestricted' | { depth: number }; live: boolean }[] }>(
      `/api/continuation?replies_to=${encodeURIComponent(replyTo)}&participant=${encodeURIComponent(whose)}`)
      .then((got) => {
        if (!live) return
        const c = got.candidates.length === 1 ? got.candidates[0] : null
        setContRead({ key: contKey, got: { kind: 'read', candidates: got.candidates.length, inherited: c && {
          number: c.number, coordinate: c.coordinate, authority: c.authority, consentMode: c.consent.mode, live: c.live,
          followUp: c.follow_up === 'ask' ? undefined : c.follow_up === 'unrestricted' ? 'unrestricted' : c.follow_up.depth } } })
      }).catch((e: unknown) => {
        /* other rows show nothing inherited, as before (the server still
           decides); an authority choice is refused and says why */
        if (live) setContRead({ key: contKey, got: { kind: 'failed', why: e instanceof Error ? e.message : String(e) } })
      })
    return () => { live = false }
  }, [contKey]) // eslint-disable-line react-hooks/exhaustive-deps
  const continuation: Continuation = freshWork ? { kind: 'new' }
    : !contKey ? { kind: 'unknown' }
    : contRead?.key === contKey ? contRead.got : { kind: 'reading' }
  const inherited: Inherited | null = continuation.kind === 'read' ? continuation.inherited : null
  /* ORDINARY ASK MENTIS'S OWN PERMISSIONS. Ask Mentis names nobody, so there
     is no pill to open and, until now, no way to say what the work it
     assigns may do. One compact entry on the top line opens the SAME
     permission controls a named request uses, over the draft's own
     selections (`draft.askMentis`). Shown wherever Ask Mentis is what
     sending does -- a fresh post, a reply and a post in a thread alike. On a
     reply or in a thread the work it follows up keeps what was recorded for
     it unless the owner chooses otherwise here; what they choose is their
     newer authorisation for that work (owner, 2026-11-28). The saved default
     still fills in only new Work (`seedWork`). */
  const askWho: Addressee = { participant: 'ask-mentis', alias: 'Ask Mentis', dispatch: true, ...(draft.askMentis ?? {}) }
  const askShown = permissionsHere && !closed && words.action === 'ask-mentis'
  useEffect(() => { if (!askShown && askPerm) setAskPerm(false) }, [askShown, askPerm])
  /** ONE COMPACT ENTRY, saying what this Ask Mentis will carry: the Permission
   *  Mode, anything said about authority, and the side-work permission. In the
   *  attention colour where a setting widens what the work may do, as a pill's
   *  warnings are. The same entry on both composers -- Quiet Chat's line of
   *  pills and the older one a workspace's ask is drawn in -- because the
   *  controls and what they carry must not differ between two surfaces that
   *  both start new Work. */
  /* ON A REPLY NOTHING CHOSEN IS "UNCHANGED": the work it follows up keeps
     what was recorded for it, so the entry does not claim the defaults. */
  const askSaid = !freshWork && !draft.askMentis?.decided?.length && !draft.askMentis?.consent
    && draft.askMentis?.coordinate === undefined && draft.askMentis?.followUp === undefined
    ? 'Unchanged' : chosenWords(draft.askMentis ?? {})
  const permEntry = askShown && (
    <span className="fc-chip fc-perm" data-warn={draft.askMentis?.consent || draft.askMentis?.coordinate ? 'permissions' : undefined}>
      <button ref={askAt} className="fc-perm-open" aria-expanded={askPerm} aria-haspopup="dialog"
        title={`What this Ask Mentis carries: ${askSaid}. Opens the same permission controls a named request uses.`}
        aria-label={`Permissions for Ask Mentis: ${askSaid}`}
        onClick={() => { setOpened(null); setAskPerm((p) => !p) }}>
        <span className="fc-perm-name">Permissions</span>
        <span className="fc-perm-says">{askSaid}</span>
      </button>
    </span>
  )
  /* WHOSE OPERATIONS ALT+O OPENS: the pill last opened, else the first asked
     to work, else the first addressed (the rule the round-3 summary had). */
  const altTarget = operations ? altTargetOf(draft.to, opened ?? lead) : undefined
  const openOps = (id: Id) => { setLead(id); setAskPerm(false); setOpened(opened === id ? null : id) }
  /* CLOSING OPERATIONS: by Esc or its ×, focus goes back to the pill that
     opened it; a press outside leaves it where the composer always put it. */
  const closeOps = (how?: 'escape' | 'outside') => {
    const id = opened
    setOpened(null)
    if (how === 'outside') box.current?.focus()
    else refocus.current = id ?? 'box'
  }
  /* REMOVING ONE ADDRESSEE removes it and its settings -- they live on it --
     and nobody else's; focus moves to the next pill, else the previous, else
     the words. */
  const unaddress = (id: Id) => {
    const at = draft.to.findIndex((a) => a.participant === id)
    const next = draft.to[at + 1] ?? draft.to[at - 1]
    if (opened === id) setOpened(null)
    if (lead === id) setLead(null)
    refocus.current = next?.participant ?? 'box'
    setDraft((d) => withoutAddressee(d, id))
  }
  return (
    <section ref={section} className={'fw-composer fx-composer' + (closed ? ' fw-quiet' : '') + (foldedNow ? ' fc-folded' : '') + (dragging ? ' fc-dragging' : '') + (dragging === 'ref' ? ' ld-over' : '') + (thread ? ' fc-thread' : '')}
      aria-label={thread ? `composer for the thread of ${num(thread)}` : 'composer'} data-where={where}
      onFocus={() => setOpen(true)}
      onBlur={(e) => {
        const next = e.relatedTarget as Node | null
        if (next && (e.currentTarget.contains(next) || (next as Element).closest?.('.fx-float'))) return
        if (opened || floating || activeHelper || askPerm) return
        setOpen(false); setMenu(false)
      }}
      data-drop-caption={dragging === 'ref' ? 'Insert reference' : undefined}
      onDragOver={(e) => { e.preventDefault(); const k = e.dataTransfer.types.includes(DRAG) || e.dataTransfer.types.includes(POST) ? 'ref' : 'file'; if (dragging !== k) setDragging(k) }}
      onDragLeave={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node)) setDragging(false) }}
      onDrop={onDrop}
      onKeyDown={operations ? (e) => {
        /* ALT+O OPENS OPERATIONS for the pill last opened (else the first
           asked to work, else the first addressed), as named in that pill's
           title. By the key's code, so an Option-modified letter on a Mac
           still counts. */
        if (e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && e.code === 'KeyO' && altTarget) {
          e.preventDefault()
          setOpen(true)
          setOpened(opened === altTarget.participant ? null : altTarget.participant)
        }
      } : undefined}>
      {foldedNow ? (
        /* COLLAPSED: one line saying what the draft holds; activating it
           opens the composer on the draft exactly as it was */
        <button type="button" ref={unfoldAt} className="fc-unfold" aria-expanded="false"
          aria-label={`Open the draft. ${placeName ? `${replyTo ? 'A reply' : 'A post'} to ${placeName}` : ''}${draft.text.trim() ? `: ${draft.text.trim().slice(0, 120)}` : ''}${draft.to.length ? `; to ${to}` : ''}${draft.attached.length ? `; ${draft.attached.length} attached` : ''}`}
          title="Open the draft" onClick={() => unfold(true)}>
          <span className="fc-unfold-where">{heading}</span>
          <span className="fc-unfold-words">{draft.text.trim().split(/\r?\n/).find((l) => l.trim()) ?? ''}</span>
          {(draft.to.length > 0 || draft.attached.length > 0) && (
            <span className="fc-unfold-meta">{[draft.to.length ? `to ${to}` : '', draft.attached.length ? `${draft.attached.length} attached` : ''].filter(Boolean).join(' · ')}</span>
          )}
          <span className="fc-unfold-open" aria-hidden="true">
            <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round"><path d="m3 7.5 3-3 3 3" /></svg>
            Open draft
          </span>
        </button>
      ) : <>
      {operations ? <>
      {/* ONE LINE ABOVE THE WRITING AREA: where the post goes on the left;
          on the right, a pill per addressee. A pill IS the way into that
          participant's Operations (Enter, Space or a click), and its × removes
          that addressee alone. What widens the work -- Authority, Permission
          and Execution Mode off their defaults -- is said on the pill in the
          attention colour; the rest is read in Operations. A reply's default
          addressee has no pill and is said. */}
      <header className="fw-composer-head fx-lbl fc-topline">
        <span className="fw-composer-where" data-destination>{heading}{byDefault ? (
          <span className="fc-default-to" title="A reply is addressed to whoever wrote what it answers, unless you @ somebody">, to @{byDefault.author_name.replace(/^@/, '')}</span>
        ) : null}</span>
        {thread && replyTo && replyTo !== thread && (
          <button className="fw-close" aria-label="reply to the thread instead" title="Reply to the thread itself instead" onClick={onClearReply}>×</button>
        )}
        {!thread && replyTo && <button className="fw-close" aria-label="not a reply" title="Post on its own instead" onClick={onClearReply}>×</button>}
        {!closed && draft.topics.map((t) => (
          <span key={t} className="fc-chip fc-topic">
            <span className="fc-under">under #{topicName(t)}</span>
            <button aria-label={`not under ${topicName(t)}`} onClick={() => setDraft((d) => ({ ...d, topics: d.topics.filter((x) => x !== t) }))}>×</button>
          </span>
        ))}
        {permEntry}
        {!closed && draft.to.length > 0 && (
          <span className="fc-pills" role="group" aria-label="addressed">
            {draft.to.map((a) => {
              const warns = pillWarnings(a)
              const token = tokenOf(a, declared, personaName, designated, ex.data)
              const alt = altTarget?.participant === a.participant ? ' (Alt+O)' : ''
              return (
                <span key={a.participant} className={'fc-chip fc-pill' + (a.dispatch ? ' working' : '')} data-participant={a.participant}
                  data-warn={warns.length ? warns.join(' ') : undefined}>
                  <button ref={(el) => { pills.current[a.participant] = el }} className="fc-pill-open"
                    aria-expanded={opened === a.participant} aria-haspopup="dialog"
                    title={`${a.alias}: ${token}.${warns.length ? ` Not the defaults: ${warns.join(', ')}.` : ''} ${a.dispatch ? 'Opens Operations: runtime, model, effort, Persona, authority, permission and execution' : 'Only addressed: open Operations to ask them to work'}${alt}`}
                    aria-label={`Operations for ${a.alias}${alt}: ${token}${warns.length ? `; not the defaults: ${warns.join(', ')}` : ''}`}
                    onClick={() => openOps(a.participant)}>
                    <span className="fc-pill-name">{a.alias}</span>
                    {warns.map((w) => <span key={w} className="fc-pill-warn">{w}</span>)}
                    {/* WHERE THE LINE IS NARROW the words give way to this count
                        (operations.css, container query): still a marker in
                        the attention colour, its meaning in the title and the
                        accessible name. */}
                    {warns.length > 0 && <span className="fc-pill-count" aria-hidden="true">{warns.length}</span>}
                  </button>
                  <button className="fc-pill-x" aria-label={`remove ${a.alias}`} title={`Remove ${a.alias} and their settings from this message`}
                    onClick={() => unaddress(a.participant)}>×</button>
                </span>
              )
            })}
          </span>
        )}
        {collapseButton}
      </header>
      {!closed && waiting.length > 0 && (
        <p className="fw-meta fc-later fc-topline-note" data-later={waiting.length}>
          With your first post: {waiting.join(', ')}. Nothing is written before it.
        </p>
      )}
      </> : <>
      <header className="fw-composer-head fx-lbl">
        <span className="fw-composer-where" data-destination>{heading}{to ? <>, to {to}</> : byDefault ? (
          <span className="fc-default-to" title="A reply is addressed to whoever wrote what it answers, unless you @ somebody">, to @{byDefault.author_name.replace(/^@/, '')}</span>
        ) : null}</span>
        {thread && replyTo && replyTo !== thread && (
          <button className="fw-close" aria-label="reply to the thread instead" title="Reply to the thread itself instead" onClick={onClearReply}>×</button>
        )}
        {!thread && replyTo && <button className="fw-close" aria-label="not a reply" title="Post on its own instead" onClick={onClearReply}>×</button>}
        {/* A WORKSPACE'S ASK IS NEW WORK TOO, drawn in this older composer:
            the same permission entry, in the same words, opening the same
            panel (`permEntry`). Nothing else on this line changes, and the
            conversation composer here is offered none of it. */}
        {permEntry}
        {collapseButton}
      </header>
      {!closed && (draft.to.length > 0 || draft.topics.length > 0) && (
        <div className="fw-composer-to">
          {draft.to.map((a) => (
            <span key={a.participant} className={'fw-addressee' + (a.dispatch ? ' working' : '')}>
              <button ref={(el) => { anchors.current[a.participant] = el }} aria-expanded={opened === a.participant}
                title={a.dispatch ? 'Will be asked to work: open to choose runtime, model, effort, persona, permission and execution' : 'Only addressed: open to ask them to work'}
                aria-label={`${a.alias}: ${tokenOf(a, declared, personaName, designated, ex.data)}`} onClick={() => setOpened(opened === a.participant ? null : a.participant)}>
                {a.alias}<span className="fc-token"> · {tokenOf(a, declared, personaName, designated, ex.data)}</span> ▾
              </button>
              <button aria-label={`remove ${a.alias}`} onClick={() => setDraft((d) => ({ ...d, to: d.to.filter((x) => x.participant !== a.participant) }))}>×</button>
            </span>
          ))}
          {draft.topics.map((t) => (
            <span key={t} className="fw-addressee fc-topic">
              <span className="fc-under">under #{topicName(t)}</span>
              <button aria-label={`not under ${topicName(t)}`} onClick={() => setDraft((d) => ({ ...d, topics: d.topics.filter((x) => x !== t) }))}>×</button>
            </span>
          ))}
          {/* HOW PERMISSION IS ENFORCED, where it matters (outside the
              sandbox a runtime may not ask): the server's one sentence. */}
          {draft.to.filter((a) => a.dispatch).map((a) => {
            const note = enforcementNote(a, whereOf(a, declared).runtime, ex.data)
            return note ? <p key={'en' + a.participant} className="fw-meta fc-later" data-enforcement>{a.alias}: {note}</p> : null
          })}
          {waiting.length > 0 && (
            <p className="fw-meta fc-later" data-later={waiting.length}>
              With your first post: {waiting.join(', ')}. Nothing is written before it.
            </p>
          )}
        </div>
      )}
      </>}
      {/* ATTACHMENTS ABOVE THE WORDS, IN ONE BOUNDED ROW (#568 2.3; production's
          order, composer/Composer.tsx). Below the text area they wrapped
          without limit and pushed the place to write out of reach; now
          however many there are, they scroll sideways in one row and the
          text area stays beside Send. */}
      {draft.attached.length > 0 && !closed && (
        <div className="fw-composer-attached fc-attached" role="group" aria-label={`${draft.attached.length} attached`}>
          {(draft.attached.length > 3 || attachedParts(draft.attached).length !== draft.attached.length) && (
            <span className="fw-meta fc-att-count">
              {draft.attached.length}{attachedParts(draft.attached).length !== draft.attached.length ? ' · staging…' : ''}
            </span>
          )}
          <div className="fc-att-strip">
            {draft.attached.map((a) => (
              <span key={a.id} className={'fw-chip' + (a.state === 'failed' ? ' failed' : '')} title={a.error ?? (a.state === 'held' ? `${a.name} · held by Mentis · ${a.ref}` : `${a.name} · ${a.state}`)} data-attached={a.state}>
                {a.preview && <img src={a.preview} alt="" className="fc-thumb" />}
                <span className="fc-att-name">{a.name}</span>{a.state === 'sending' ? ' …' : a.state === 'failed' ? ' (failed)' : ''}
                <button aria-label={`remove ${a.name}`} onClick={() => setDraft((d) => ({ ...d, attached: d.attached.filter((x) => x.id !== a.id) }))}>×</button>
              </span>
            ))}
          </div>
        </div>
      )}
      {/* REFERENCES IN THE DRAFT (W4): each the original, small, saying it is
          added when you send; an agent asked to work is given each object
          the draft references, and nothing else of its post. */}
      {(draft.refs?.length ?? 0) > 0 && !closed && (
        <div className="fw-composer-attached fc-refs-wrap">
          <div className="fc-refs" role="group" aria-label={`${draft.refs!.length} ${draft.refs!.length === 1 ? 'reference' : 'references'}, added when you send`}>
            {draft.refs!.map((r, i) => {
              const remove = () => setDraft((d) => ({ ...d, refs: (d.refs ?? []).filter((_, k) => k !== i) }))
              return r.part.type === 'object'
                ? <ObjectRefCard key={`${r.part.ref}:${String(r.part.key)}`} part={r.part as unknown as ObjectRefPart} draft onRemove={remove} />
                : (
                  <span key={r.part.ref} className="or-card or-draft or-turn" title={`a reference to ${r.part.text}: added when you send`}>
                    ↗ {r.part.text}<small className="or-draft-status">added when you send</small>
                    <button type="button" className="or-remove" aria-label={`remove the reference to ${r.part.text}`} onClick={remove}>×</button>
                  </span>
                )
            })}
          </div>
          {draft.to.filter((a) => a.dispatch).slice(0, 1).flatMap((a) => (draft.refs ?? []).filter((r) => r.part.type === 'object').map((r) => (
            <p key={`${a.participant}:${r.part.ref}:${String(r.part.key)}`} className="fc-agent-line">{agentLine(a.alias, r.part as unknown as ObjectRefPart)}</p>
          )))}
        </div>
      )}
      {preview && !closed
        ? <div className="fw-composer-preview turn-body" aria-label="preview"><Prose src={draft.text || ' '} scope={`fluid-draft:${where}`} /></div>
        : (
          <textarea
            ref={box}
            className="fw-composer-field fx-in"
            rows={closed ? 1 : rows}
            placeholder={closed ? (thread ? `Reply in the thread of ${num(thread)}…` : conversation ? `Message ${placeName}…` : asking ? 'Ask from this workspace…' : 'Start a new conversation…') : 'Write in Markdown… @ to address, # to refer'}
            aria-label={thread ? `write a reply in the thread of ${num(thread)}` : 'write a post'}
            value={draft.text}
            onChange={onChange}
            onSelect={reprobe}
            onClick={reprobe}
            /* A PASTE WITH FILES attaches them; its WORDS still land in the
               text. Office and some browsers put an image of copied text on
               the clipboard beside the text itself, and taking only the files
               dropped every word of the paste (instr-integrity repro). */
            onPaste={(e) => { const fs = [...e.clipboardData.files]; if (!fs.length) return; if (pasteTakesOver(fs.length, e.clipboardData.getData('text/plain'))) e.preventDefault(); attach(fs) }}
            onKeyDown={onKeyDown}
          />
        )}
      {(workflowChoice !== 'automatic' || !!workflow || otherGoverned.length > 0) && !closed && (
        <div className="fw-composer-attached">
          {(workflowChoice !== 'automatic' || workflow) && (
            <span className="fw-chip" data-workflow-config={workflowChoice}>
              <button className="fc-use-chip" aria-label="Change Workflow selection" aria-haspopup="dialog"
                title="Inspect or change the Workflow (or type /workflows)" onClick={() => openWorkflow()}>
                {words.action === 'record-only' ? 'not sent (record only): ' : 'Workflow: '}
                {workflow ? draft.use?.said?.[workflow] ?? workflow : 'Automatic'} ▾
              </button>
              <button aria-label="Clear Workflow selection" title="Return to Automatic / default"
                onClick={() => setDraft((d) => ({ ...d, use: withWorkflow(d.use, 'automatic') }))}>×</button>
            </span>
          )}
          {otherGoverned.map((g) => {
            const label = draft.use?.said?.[g] ?? g
            const prefix = words.action === 'record-only' ? 'not sent (record only): ' : 'uses '
            return (
              <span key={g} className="fw-chip" data-use={g}>
                {prefix}{label}
                <button aria-label={`stop using ${label}`} onClick={() => setDraft((d) => ({ ...d, use: without(d.use, g) }))}>×</button>
              </span>
            )
          })}
        </div>
      )}
      {dragging && <div className="fc-drop" aria-hidden="true">Drop to attach</div>}
      {/* FORMATTING IS A STRIP IN THE COMPOSER, between the words and the
          tools: drawn over them it covered the text and the "Posting to"
          line in a narrow conversation. Aa or Esc puts it away. */}
      {floating === 'format' && !closed && (
        <div className="fc-format-strip" role="group" aria-label="formatting">
          <div className="fc-format" role="toolbar" aria-label="formatting tools">
            {MARKS.map((m) => (
              <button key={m.key} aria-label={m.label} title={`${m.label} · ${m.chord}`} onMouseDown={(e) => e.preventDefault()}
                onClick={() => mark(m.apply)}>{m.glyph}</button>
            ))}
            <span className="fc-rule" />
            <button aria-pressed={preview} className={preview ? 'on' : ''} aria-label={preview ? 'Back to writing' : 'Preview'} title={preview ? 'Back to writing' : 'Preview the Markdown'}
              onMouseDown={(e) => e.preventDefault()} onClick={() => { setPreview((p) => !p); setFloating(null) }}>{preview ? '✎' : '👁'}</button>
          </div>
          <p className="fc-hint"><kbd>ctrl B</kbd> bold · <kbd>ctrl I</kbd> italic · <kbd>ctrl shift K</kbd> link · <kbd>@</kbd> someone · <kbd>#</kbd> a topic</p>
        </div>
      )}
      {!closed && (
        <>{asking?.magnetAuthorization && <MagnetAuthorization value={outside} change={setOutside}
          allowed={asking.magnetAuthorization.allowed()} busy={busy} />}
        <div className="fw-composer-row">
          <div className="fw-tools" role="toolbar" aria-label="tools">
            <button className={floating === 'format' || preview ? 'on' : ''} aria-expanded={floating === 'format'} aria-label="format" title="Formatting and preview"
              onMouseDown={(e) => e.preventDefault()} onClick={() => setFloating(floating === 'format' ? null : 'format')}>Aa</button>
            <button aria-label="attach" title="Attach a file (or drop one here)" onClick={() => files.current?.click()}>+</button>
            <button className={trigger?.sigil === '@' ? 'on' : ''} aria-label="address" title="Address somebody (or type @)" onMouseDown={(e) => e.preventDefault()} onClick={() => openSigil('@')}>@</button>
            <button className={trigger?.sigil === '#' ? 'on' : ''} aria-label="reference" title="Refer to a topic, a post or a conversation (or type #)" onMouseDown={(e) => e.preventDefault()} onClick={() => openSigil('#')}>#</button>
            <button className={activeHelper === 'timer' || trigger?.sigil === '/' ? 'on' : ''} aria-label="timer" title="Insert timer: Pomodoro, Stopwatch, Timebox (or type /timer)" onMouseDown={(e) => e.preventDefault()} onClick={openTimer}>⏱</button>
            <button ref={workflowAt} className={floating === 'workflow' ? 'on' : ''} aria-expanded={floating === 'workflow'} aria-label="Workflow"
              title="Choose the Workflow for this request (or type /workflows)" onClick={() => openWorkflow(true)}>Workflow</button>
            <input ref={files} type="file" multiple hidden onChange={(e) => { attach([...(e.target.files ?? [])]); e.target.value = '' }} />
          </div>
          {err && <span className="fw-error" role="status">{err}</span>}
          <div className={'fw-send' + (words.action === 'ask-participant' ? ' live' : '') + (words.action === 'record-only' ? ' fc-record' : '')} data-action={words.action}>
            <button className="fw-send-main" disabled={busy || nothingToSend || !me}
              title={`${words.why} Ctrl/⌘ Enter sends; Alt+Enter: record only.`}
              onMouseDown={(e) => e.preventDefault()} onClick={() => void go()}>
              {busy ? 'Sending…' : words.label}
            </button>
            <button ref={caretAt} className="fw-send-caret" aria-label="Choose what sending does" title="Choose what sending does" aria-haspopup="menu" aria-expanded={menu}
              onKeyDown={(e) => {
                if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return
                e.preventDefault(); menuEdge.current = e.key === 'ArrowUp' ? 'last' : 'first'; setMenu(true)
              }}
              onMouseDown={(e) => e.preventDefault()} onClick={() => { menuEdge.current = 'first'; setMenu((m) => !m) }}>▾</button>
            {/* In the frame's layer, like the composer's other panels: a
                thread's sheet clipped it, "Record only" cut off below. */}
            {menu && (
              <Float at={caretAt.current} width={360} align="end" label="ways to send" onClose={() => { setMenu(false); caretAt.current?.focus() }}>
              <SendMenu edge={menuEdge.current} opener={caretAt.current} close={() => setMenu(false)}>
                <p className="fw-meta fc-menu-head">What sending this does</p>
                <SendRow on={words.action === 'ask-mentis'} name="Ask Mentis" why="Mentis records what is owed and assigns it; you pick no runtime"
                  pick={() => { setDraft((d) => ({ ...d, action: 'ask-mentis', to: d.to.map((a) => ({ ...a, dispatch: false })) })); setMenu(false) }} />
                {draft.to.length > 0 && (() => {
                  const w = sendWords({ ...draft, action: undefined, to: draft.to.map((a, i) => (draft.to.some((x) => x.dispatch) ? a : i === 0 ? { ...a, dispatch: true } : a)) }, fallback, declared)
                  return <SendRow on={words.action === 'ask-participant'} name={w.label} why={w.why}
                    pick={() => { setDraft((d) => ({ ...d, action: undefined, to: d.to.some((a) => a.dispatch) ? d.to : d.to.map((a, i) => (i === 0 ? { ...a, dispatch: true } : a)) })); setMenu(false) }} />
                })()}
                <SendRow on={false} name="Ask someone…" why="type @ to choose who, and where their work runs"
                  pick={() => { setMenu(false); openSigil('@') }} />
                <SendRow on={words.action === 'record-only'} name="Record only" why="nobody is asked, nothing runs (Alt+Enter)"
                  pick={() => { setDraft((d) => ({ ...d, action: 'record-only' })); setMenu(false) }} />
                <p className="fw-meta">This choice is for this message only.</p>
              </SendMenu>
              </Float>
            )}
          </div>
        </div></>
      )}
      {((trigger?.sigil === '/' && !activeHelper) || activeHelper) && !closed && (
        <Float at={box.current} width={activeHelper === 'form' ? 500 : 380} label={activeHelper ? `${activeHelper} helper` : 'slash commands'} keepOpenOn={box.current}
          onClose={() => {
            if (trigger?.sigil === '/') {
              answered.current = { start: trigger.start, name: trigger.query, exact: true }
              setTrigger(null)
            }
            setActiveHelper(null)
          }}>
          {activeHelper === 'timer' ? (
            <TimerDialog
              query={trigger?.sigil === '/' ? trigger.query : 'timer'}
              conversation={conversation ?? made.current}
              convName={conv?.name ?? placeName}
              replyTo={replyTo}
              parent={parent}
              existingText={draft.text}
              onInsert={(block) => insertBlock(trigger?.sigil === '/' ? trigger : null, block)}
              onClose={() => {
                if (trigger?.sigil === '/') {
                  answered.current = { start: trigger.start, name: trigger.query, exact: true }
                  setTrigger(null)
                }
                setActiveHelper(null)
                box.current?.focus()
              }}
              bind={(h) => { paletteKeys.current = h }}
            />
          ) : activeHelper === 'form' ? (
            <FormDialog
              conversation={conversation ?? made.current}
              convName={conv?.name ?? placeName}
              replyTo={replyTo}
              parent={parent}
              existingText={draft.text}
              onInsert={(block) => insertBlock(trigger?.sigil === '/' ? trigger : null, block)}
              onClose={() => {
                if (trigger?.sigil === '/') {
                  answered.current = { start: trigger.start, name: trigger.query, exact: true }
                  setTrigger(null)
                }
                setActiveHelper(null)
                box.current?.focus()
              }}
              bind={(h) => { paletteKeys.current = h }}
            />
          ) : (
            <SlashPalette
              query={trigger?.query ?? ''}
              onSelect={(cmdId) => {
                if (cmdId === 'timer') setActiveHelper('timer')
                else if (cmdId === 'form') setActiveHelper('form')
                else if (cmdId === 'workflows') openWorkflow()
              }}
              selector
              onDismiss={() => {
                if (trigger?.sigil === '/') {
                  answered.current = { start: trigger.start, name: trigger.query, exact: true }
                  setTrigger(null)
                }
                setActiveHelper(null)
                box.current?.focus()
              }}
              bind={(h) => { paletteKeys.current = h }}
            />
          )}
        </Float>
      )}
      {trigger && trigger.sigil !== '/' && !closed && (
        <Float at={box.current} width={380} label={trigger.sigil === '@' ? 'address someone' : 'refer to something'} keepOpenOn={box.current}
          onClose={() => { answered.current = { start: trigger.start, name: trigger.query, exact: true }; setTrigger(null) }}>
          <Palette sigil={trigger.sigil} query={trigger.query} conversation={conversation ?? made.current} here={here} everyone={everyone.data} me={me}
            topics={facts.data?.topics ?? []} execution={ex} capacity={cap} onChoose={(p) => void choose(p)}
            canCreate={!!me} creating={creating}
            onDismiss={() => { answered.current = { start: trigger.start, name: trigger.query, exact: true }; setTrigger(null) }}
            bind={(h) => { paletteKeys.current = h }} />
        </Float>
      )}
      {who && operations && (
        /* THE OPERATIONS LIST, lined up with the composer's right edge and
           opening above it: its pull-outs then land on the reading column's
           own left edge (README of the round-3 mockups). */
        <Float at={section.current} width={380} align="end" className="fc-ops-float" label={`Operations for ${who.alias}`}
          onClose={closeOps}>
          <Operations key={who.participant} who={who} declared={declared} execution={ex} capacity={cap}
            preference={preferenceFor(savedOf(who))} inherited={inherited} continuation={continuation} onReread={() => setReread((n) => n + 1)}
            onClose={() => closeOps('escape')}
            onChange={(next) => setDraft((d) => ({ ...withAddressee(d, next), action: d.action === 'record-only' && next.dispatch ? undefined : d.action }))} />
        </Float>
      )}
      {askPerm && askShown && (
        /* THE SAME PANEL, over Ask Mentis's own selections. Choosing here
           marks the draft as settled (`seeded`) and marks it with the scope
           it was settled in, so a saved default never arrives later and
           overwrites what the owner just chose -- and WHICH fields they
           decided travels with it (`askOf`), so a decision that is an
           absence ("Ask", "asks before side work") is not filled in either. */
        <Float at={section.current} width={380} align="end" className="fc-ops-float" label="Permissions for Ask Mentis"
          onClose={() => { setAskPerm(false); box.current?.focus() }}>
          <Operations ask who={askWho} declared={declared} execution={ex} capacity={cap} inherited={inherited} continuation={continuation}
            preference={preferenceFor(draft.askMentis ?? {})}
            onClose={() => { setAskPerm(false); askAt.current?.focus() }}
            onChange={(next) => setDraft((d) => ({ ...d, seeded: true, seededIn: scope ?? undefined, askMentis: askOf(next) }))} />
        </Float>
      )}
      {who && !operations && (
        <Float at={anchors.current[who.participant] ?? null} width={380} label={`${who.alias}: how the work runs`}
          onClose={() => { setOpened(null); box.current?.focus() }}>
          <Settings who={who} declared={declared} execution={ex} capacity={cap}
            onChange={(next) => setDraft((d) => ({ ...d, action: d.action === 'record-only' && next.dispatch ? undefined : d.action,
              to: d.to.map((a) => (a.participant === next.participant ? next : a)) }))} />
        </Float>
      )}
      {floating === 'workflow' && (
        <Float at={workflowAt.current ?? box.current} width={500} label="Workflows"
          onClose={(how) => { setFloating(null); if (how === 'escape') box.current?.focus() }}>
          <WorkflowSelector use={draft.use} conversation={conversation ?? made.current}
            participant={workflowPerson?.participant ?? null} persona={workflowPersona}
            onChange={(use) => setDraft((d) => ({ ...d, use }))}
            onDone={() => { setFloating(null); box.current?.focus() }} />
        </Float>
      )}
      </>}
    </section>
  )
}

/** Roving focus; Tab resumes from the opener even though Float draws in the frame's layer. */
function SendMenu({ edge, opener, close, children }: {
  edge: 'first' | 'last'; opener: HTMLButtonElement | null; close: () => void; children: React.ReactNode
}) {
  const menu = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    const rows = menu.current?.querySelectorAll<HTMLButtonElement>('[role^="menuitem"]')
    const row = edge === 'last' ? rows?.[rows.length - 1] : rows?.[0]
    if (row) { row.tabIndex = 0; row.focus() }
  }, [edge])
  return <div ref={menu} className="fw-send-menu" role="menu" aria-label="Ways to send"
    onClick={() => { if (menu.current?.contains(document.activeElement)) opener?.focus() }}
    onBlur={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) close() }}
    onKeyDown={(e) => {
      if (e.key === 'Tab') { opener?.focus(); close(); return }
      if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(e.key)) return
      e.preventDefault(); e.stopPropagation()
      const rows = [...e.currentTarget.querySelectorAll<HTMLButtonElement>('[role^="menuitem"]')]
      const at = rows.indexOf(document.activeElement as HTMLButtonElement)
      const next = e.key === 'Home' ? 0 : e.key === 'End' ? rows.length - 1
        : (at + (e.key === 'ArrowDown' ? 1 : -1) + rows.length) % rows.length
      rows.forEach((r, i) => { r.tabIndex = i === next ? 0 : -1 })
      rows[next]?.focus()
    }}>{children}</div>
}

function SendRow({ on, name, why, pick }: { on: boolean; name: string; why: string; pick: () => void }) {
  return (
    <button tabIndex={-1} role="menuitemradio" aria-checked={on} className={'fw-send-row' + (on ? ' on' : '')} onClick={pick}>
      <span className="fw-send-name">{on ? '✓ ' : ''}{name}</span>
      <span className="fw-meta">{why}</span>
    </button>
  )
}
