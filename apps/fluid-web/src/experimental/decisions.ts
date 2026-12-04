/* WHAT A DECISION FORM IS DRAWN FROM, AND WHAT ANSWERING IT SENDS
 * (forms build P9; design revision 3, section 9B).
 *
 * ONE FORM, EVERY VIEW. Classic's Turn, Fluid's conversation column, its
 * thread sheet and full screen, and the Needs You zone all draw a decision
 * with ./types/decision.tsx from this. What it is drawn from is what the
 * record says (`GET /fluid/api/decisions?post=`, or Classic's own Turn view,
 * which carries the same fields): every decision form on the post with each
 * of its questions, and each ask recorded on the post itself -- every
 * decision asked before P7, drawn as a one-question form.
 *
 * ANSWERING IS TODAY'S ANSWER. Each question is answered by one reply that
 * names it, posted to `POST /api/conversations/<id>/turns` exactly as the
 * decision cards posted it: a choice is its label then anything added, with
 * `chose: {expectation, option, label}`; a withdrawal is the reason with
 * `chose: {expectation, withdraw: true}`; an answer in the owner's own words
 * is the words, and on a question of a form also `chose: {expectation}`, so
 * it closes that question and no other (P7). The bodies are built here, not
 * imported from the composer, so this module reaches nothing production's
 * pages do not already share; `tests/test_decision_form_ui.py` runs them
 * beside `chosenBody` and `withdrawBody` and requires the same output.
 *
 * WHAT WAS SENT is kept by question (./decisionOutbox.ts), in the browser's
 * storage, under an operation key the server records a post once for. So
 * every copy of a form -- the post, its thread, full screen, a zone, another
 * tab -- locks while it is sent; a refresh still knows what was sent; and
 * sending the same answer again cannot make a second post. Recorded is what
 * THE SERVER said it wrote, or what the record read shows; never the request
 * having been made.
 * ------------------------------------------------------------------------ */
import { useEffect, useSyncExternalStore } from 'react'
import { fluidFetch } from '../fluid/http'
import * as O from './decisionOutbox'
import * as BOUND from '../brainBinding'
import { CLARIFICATION_HOLDS_RESEND as P_HOLDS } from './decisionPresentation'
import type { Presentation, PresentationStatus } from './decisionPresentation'

export type { Presentation, PresentationStatus, PresentationRef, PresentationType, Stage } from './decisionPresentation'

/** Why a reread is not shown, on a page bound to a Brain. */
export const BOUND_OTHER = 'the server now serves another Brain than this page was opened on; reload the page'
export const BOUND_UNSURE = 'the server could not say which Brain it serves, so this was not reread'

const API = '/fluid/api/decisions'
/** the same, with the Brain that read it, in one answer: what a page bound to a Brain reads */
const BOUND_API = '/fluid/api/needs-you/decisions'
const HEADERS = { 'X-Mentis-Client': '1', 'Content-Type': 'application/json' }
/** How often a form with an open question on screen rereads. */
export const REREAD_MS = 5000

export interface Option {
  label: string
  consequence?: string
  per_finding?: boolean
  /** each finding: what it says, why it was set aside where that was
   *  recorded, and its exact reference (shown on demand, never as its words) */
  findings?: { ref: string; label: string; why?: string }[]
  /** what choosing this does to each finding, on work found along the way */
  selections?: Record<string, string>
}

export type FindingChoice = 'pursue' | 'defer' | 'dismiss'

export interface StoppedWork {
  request: string
  request_number: number | null
  request_said: string | null
  requester_alias: string | null
  run: string
  execution: string | null
  runtime: string | null
  carrier_alias: string | null
  run_state: string | null
  stopped_at: number | null
}

/** One ask as the Turn view states it (`mentis.web._expectation_view`). */
export interface Ask {
  id: string
  expects: string
  of: string | null
  of_alias?: string | null
  by?: string
  by_alias: string
  because?: string | null
  options?: Option[] | null
  response_present: boolean
  withdrawn?: { act: string; by: string; by_alias?: string | null; at: number; because?: string | null; reply?: string | null } | null
  /** a run's permission question its run can no longer take an answer to */
  lapsed?: { act: string; by: string; by_alias?: string | null; at: number; because?: string | null; reason?: string | null; run?: string | null } | null
  answered_by?: {
    turn: string
    number: number | null
    said: string
    author: string
    chose: { expectation: string; option: number; label: string; withdraw?: boolean } | null
    withdrawn?: boolean
  } | null
  continues_work?: boolean
  stopped_work?: StoppedWork | null
  /** a question of a decision form (P7): its form, place and own words */
  form?: string
  index?: number
  question?: string | null
  /* WHAT THIS QUESTION ASKS, AS ITS AUTHOR DECLARED IT (contract
     ent-40166218c575 §3): the normalised presentation object stored in this
     question's own expectation, and the derived, read-only status of it. PER
     QUESTION, never pooled across a form: one question's primary source must
     never appear to belong to another. Absent on every decision recorded
     before the creation contract, and on a read from a server too old to
     project it -- then ./decisionPresentation reads the earlier format. */
  presentation?: Presentation | null
  presentation_status?: PresentationStatus | null
  /** what this question names that Mentis did not hold when it was asked
   *  (C7): a path, a commit, an id this Brain lacks. Absent where none. */
  unheld?: string[] | null
}

/** One decision form as the record holds it (`Conversations.decision_form`). */
export interface FormRow {
  form: string
  post: string | null
  pending: boolean
  conversation: string
  asked_by: string
  because?: string | null
  questions: { expectation: string }[]
  /** a permission form's operation (docs/run-consent.md §3); absent otherwise */
  operation?: Operation | null
  /** the record says this form was produced from an agent's prose, not asked
   *  through the ordinary validated path */
  from_prose?: boolean | null
  /** the record says this form carries an approval generated over this
   *  material at a run's end. The one older shape whose missing authorisation
   *  boundary is identified as missing -- from this field, never from wording */
  approval_artifacts?: string[] | null
}

/** WHAT A RUN ASKS PERMISSION FOR, described: what it would do, what it
 *  affects, why it belongs to the task, and whether it is inside the task's
 *  boundary. The question is this description, never the raw command, which
 *  is kept for Details. Every field may be absent. */
export interface Operation {
  summary?: string
  action?: string
  category?: string
  resources?: string[]
  workspace?: string | null
  why?: string | null
  agent_says?: string | null
  tool?: string
  tool_label?: string
  within?: boolean
  outside?: string[]
  command?: string | null
  cwd?: string | null
  kind?: string
}

/** The post a form is on, as answering it needs it. */
export interface PostHead {
  id: string
  number: number | null
  author: string
  author_alias: string | null
  topics: string[]
  conversation: string | null
  deleted?: boolean
}

export interface Read {
  post: PostHead | null
  you: string | null
  expectations: Ask[]
  decision_forms: FormRow[]
}

/** What one drawn form holds: a decision form, or one ask on its own post. */
export interface Group {
  key: string
  form: string | null
  asks: Ask[]
  post: PostHead | null
  conversation: string | null
  because: string | null
  /** what a permission form asks about, from its form row */
  operation: Operation | null
  /** what the form row says about how it was produced, for reading an earlier
   *  format faithfully (./decisionPresentation `Asking`) */
  from_prose?: boolean | null
  approval_artifacts?: string[] | null
}

/** The forms on this read, in order: each ask asked as its own post first
 *  (the post is its question), then each decision form on it. `only`
 *  keeps the forms holding any of these asks (a Needs You entry). */
export function groupsOf(r: Read, only?: string[]): Group[] {
  const byId = new Map(r.expectations.map((e) => [e.id, e]))
  const inForm = new Set(r.decision_forms.flatMap((f) => f.questions.map((q) => q.expectation)))
  const conv = r.post?.conversation ?? null
  /* INPUT ON A BLOCK (`request_input`) IS ANSWERED BY DONE AT THAT BLOCK, never
     by a reply, so it is not drawn as something a reply could answer. */
  const out: Group[] = r.expectations
    .filter((e) => !inForm.has(e.id) && !e.form && e.expects !== 'input')
    .map((e) => ({ key: e.id, form: null, asks: [e], post: r.post, conversation: conv, because: null, operation: null }))
  for (const f of r.decision_forms) {
    const asks = f.questions.map((q) => byId.get(q.expectation)).filter((e): e is Ask => !!e)
    if (asks.length) out.push({
      key: f.form, form: f.form, asks, post: r.post, conversation: f.conversation ?? conv,
      because: f.because ?? null, operation: f.operation ?? null,
      from_prose: f.from_prose ?? null, approval_artifacts: f.approval_artifacts ?? null,
    })
  }
  return only ? out.filter((g) => g.asks.some((a) => only.includes(a.id))) : out
}

/** Classic's Turn view carries what the read does: drawn from it as is. */
export function fromTurn(
  turn: { id: string; number: number; author: string; author_alias: string; topics: string[]; expectations: Ask[]; decision_forms?: FormRow[]; deleted?: unknown },
  conversation: string,
  you: string | null,
): Read {
  return {
    post: { id: turn.id, number: turn.number, author: turn.author, author_alias: turn.author_alias, topics: turn.topics, conversation, deleted: !!turn.deleted },
    you,
    expectations: turn.expectations,
    decision_forms: turn.decision_forms ?? [],
  }
}

/* ------------------------------------------------------------------ bodies */

/** What the owner is told when they withdraw without saying why. */
export const WITHDRAW_NEEDS_REASON =
  'Withdraw needs a reason. Write why in the field below, then press Withdraw.'

const SAID: Record<FindingChoice, string> = { pursue: 'Pursue', defer: 'Keep deferred', dismiss: 'Dismiss' }

/** What is chosen for one question before it is sent. */
export type Pick =
  | { kind: 'option'; option: number; findings?: Record<string, FindingChoice> }
  | { kind: 'own' }
  | { kind: 'withdraw' }

/** The reply that answers one question, as the decision cards posted it.
 *  Throws, saying why, when it cannot be sent: a withdrawal with no reason,
 *  own words with no words. `continueWith` hands the work back to the
 *  post's author, which only an ask on its own post offers (a form's work
 *  resumes by itself when its last question closes). */
export function replyFor({ ask, pick, text, me, post, continueWith }: {
  ask: Ask
  pick: Pick
  text: string
  me: string | null
  post: PostHead | null
  continueWith?: string | null
}) {
  const added = text.trim()
  const topics = post?.topics ?? []
  const to = post?.author ?? ask.by ?? null
  const base = (words: string, parts: { type: string; text: string }[]) => ({
    author: me,
    parts,
    text: words,
    addressed_to: [] as string[],
    topics,
    because: null as string | null,
    action: 'record-only' as string,
    dispatch: [] as unknown[],
  })
  let body: ReturnType<typeof base> & { chose?: unknown }
  if (pick.kind === 'withdraw') {
    if (!added) throw new Error(WITHDRAW_NEEDS_REASON)
    body = { ...base(added, [{ type: 'text', text: added }]), chose: { expectation: ask.id, withdraw: true } }
  } else if (pick.kind === 'option') {
    const o = (ask.options ?? [])[pick.option]
    if (!o) throw new Error('that is not one of the options offered')
    const selections = o.per_finding && o.findings
      ? Object.fromEntries(o.findings.map((f) => [f.ref, pick.findings?.[f.ref] ?? 'defer']))
      : undefined
    const each = selections && o.findings ? o.findings.map((f) => `${SAID[selections[f.ref]]}: ${f.label}`) : []
    const head = [o.label, ...each].join('\n')
    body = {
      ...base(head + (added ? '\n\n' + added : ''),
        [{ type: 'text', text: head + (added ? '\n\n' : '') }, ...(added ? [{ type: 'text', text: added }] : [])]),
      chose: { expectation: ask.id, option: pick.option, label: o.label, ...(selections ? { selections } : {}) },
    }
  } else {
    if (!added) throw new Error('Write your answer in the field below, or choose one of the options.')
    body = { ...base(added, [{ type: 'text', text: added }]), ...(ask.form ? { chose: { expectation: ask.id } } : {}) }
  }
  if (continueWith && pick.kind !== 'withdraw') {
    body.action = 'ask-participant'
    body.dispatch = [{ participant: continueWith, runtime: null, model: null, effort: null, persona: null, new_instance: false, coordinate: false }]
  }
  return {
    ...body,
    replies_to: post?.id ?? null,
    addressed_to: to ? [to] : [],
    because: `${pick.kind === 'withdraw' ? 'withdrawing' : 'answering'} expectation ${ask.id}`,
  }
}

/* ------------------------------------------------------------------- store */

interface Entry { read?: Read; error?: string; at: number }
const entries = new Map<string, Entry>()
const subs = new Map<string, Set<() => void>>()
const inflight = new Map<string, Promise<void>>()

function notify(key: string) { subs.get(key)?.forEach((f) => f()) }
function subscribe(key: string, f: () => void) {
  let s = subs.get(key)
  if (!s) subs.set(key, (s = new Set()))
  s.add(f)
  return () => { s!.delete(f) }
}

/** The key a read is held under: a post, or asks by id. */
export const keyOf = (q: { post?: string | null; ids?: string[] }) => (q.post ? 'post:' + q.post : 'ids:' + (q.ids ?? []).join(','))

/** Read (or reread) what is held under this key. */
export function load(key: string): Promise<void> {
  const going = inflight.get(key)
  if (going) return going
  const at = BOUND.guarding() ? BOUND_API : API
  const url = key.startsWith('post:') ? `${at}?post=${encodeURIComponent(key.slice(5))}` : `${at}?ids=${encodeURIComponent(key.slice(4))}`
  const p = fluidFetch(url, { headers: HEADERS })
    .then(async (r) => {
      const got = await r.json().catch(() => null)
      if (!r.ok || !got) throw new Error(got?.error ?? r.statusText)
      /* A PAGE BOUND TO A BRAIN (Quiet Chat, ../brainBinding) draws a form only from that
         Brain: the form and the Brain that read it come in ONE answer, so they are one Brain's.
         The first such answer binds a page not yet bound; one from another Brain is never
         shown, what was shown stays, and the page has moved. */
      if (BOUND.guarding()) {
        const brain = BOUND.brainKeyOf((got as { brain?: BOUND.BrainId }).brain)
        if (brain === null) throw new Error(BOUND_UNSURE)
        if (!BOUND.page.saw(brain)) throw new Error(BOUND_OTHER)
      }
      entries.set(key, { read: got as Read, at: Date.now() })
      settle(got as Read)
    })
    .catch((e) => { entries.set(key, { ...(entries.get(key) ?? { at: 0 }), error: String((e as Error)?.message ?? e) }) })
    .finally(() => { inflight.delete(key); notify(key) })
  inflight.set(key, p)
  return p
}

/** Forget and immediately reread one post's decision forms. A permission can
 *  be recorded after this post was already drawn; its Answer action uses this
 *  instead of waiting for the five-second open-question refresh. */
export function invalidateDecisions(post: string): Promise<void> {
  const key = keyOf({ post })
  entries.delete(key)
  notify(key)
  const going = inflight.get(key)
  return going
    ? going.then(() => { entries.delete(key); return load(key) })
    : load(key)
}

/** What is held under a key now, read or not (the Needs You inbox reads many at once). */
export const heldOf = (key: string): Entry | undefined => entries.get(key)
/** Be told when what is held under a key changes. */
export const onHeld = (key: string, f: () => void): (() => void) => subscribe(key, f)
/** Post one owner's post as the decision forms post an answer, under an operation key. */
export async function postAsOwner(conversation: string, body: Record<string, unknown>): Promise<{ status: number; body: Record<string, unknown> | null }> {
  return net.post(conversation, body) as Promise<{ status: number; body: Record<string, unknown> | null }>
}

/** Reread every post's forms that is held, after an answer lands. */
export function reloadAll() { return Promise.all([...entries.keys()].map(load)) }

/** What is held for a post (or asks), read on first use, on focus, and
 *  every few seconds while one of its questions is open. Off: nothing. */
export function useDecisions(key: string | null): Entry | undefined {
  const read = () => (key ? entries.get(key) : undefined)
  const got = useSyncExternalStore((f) => (key ? subscribe(key, f) : () => {}), read, read)
  /* Only what is owed by the person answering here keeps it rereading: an
     agent's open request on the same post is not this form's to watch. */
  const you = got?.read?.you
  const open = !!got?.read?.expectations.some((e) => !e.response_present && !!you && e.of === you)
  useEffect(() => {
    if (!key) return
    if (!entries.has(key)) void load(key)
    const onFocus = () => void load(key)
    window.addEventListener('focus', onFocus)
    const t = open ? window.setInterval(() => { if (document.visibilityState === 'visible') void load(key) }, REREAD_MS) : 0
    return () => { window.removeEventListener('focus', onFocus); if (t) window.clearInterval(t) }
  }, [key, open])
  return got
}

/* -------------------------------------------------------------- what was sent */

export type Sent = O.Sent

const storage = (() => {
  try {
    return typeof window !== 'undefined' && window.localStorage ? window.localStorage : null
  } catch {
    return null
  }
})()
/* WHAT WAS SENT, KEPT PER BRAIN on a page bound to one (Quiet Chat, ../brainBinding): an
   answer is held under the Brain it was made on, and only that Brain's are read, asked about,
   sent again, given up, or let lock a question here. Another Brain's -- a restored copy, the
   Brain this address served before -- and the unscoped ones a page bound to no Brain keeps,
   are never acted on from here. A page bound to no Brain (Fluid) keeps them as it always did. */
const unscoped = O.createOutbox(storage)
const nowhere = O.createOutbox(null, 'not-bound-yet')     // a bound page's, before it is bound: sends nothing
const byBrain = new Map<string, O.Outbox>()
const boxTold = new Set<() => void>()
const tellBox = () => boxTold.forEach((f) => f())
unscoped.subscribe(tellBox)
function boxNow(): O.Outbox {
  if (!BOUND.guarding()) return unscoped
  const b = BOUND.page.bound()
  if (b === null) return nowhere
  let x = byBrain.get(b)
  if (!x) { x = O.createOutbox(storage, b); x.subscribe(tellBox); byBrain.set(b, x) }
  return x
}
const box: O.Outbox = {
  all: () => boxNow().all(),
  get: (ask) => boxNow().get(ask),
  put: (s) => boxNow().put(s),
  drop: (ask) => boxNow().drop(ask),
  subscribe: (f) => { boxTold.add(f); return () => { boxTold.delete(f) } },
  refresh: () => boxNow().refresh(),
}

const net: O.Net = {
  async post(conversation, body) {
    const res = await fluidFetch(`/api/conversations/${encodeURIComponent(conversation)}/turns`, { method: 'POST', headers: HEADERS, body: JSON.stringify(body) })
    return { status: res.status, body: await res.json().catch(() => null) }
  },
  async lookup(op, author) {
    const res = await fluidFetch(`/api/operations?op=${encodeURIComponent(op)}&author=${encodeURIComponent(author)}`, { headers: HEADERS })
    const got = await res.json().catch(() => null)
    if (!res.ok || !got || got.error || typeof got.recorded !== 'boolean') return null
    return got as { recorded: boolean; voided?: boolean; result?: Record<string, unknown> }
  },
  async void(op, author) {
    const res = await fluidFetch('/api/operations/void', { method: 'POST', headers: HEADERS, body: JSON.stringify({ op, author }) })
    const got = await res.json().catch(() => null)
    if (!res.ok || !got || got.error || typeof got.recorded !== 'boolean' || typeof got.voided !== 'boolean') return null
    return got as { recorded: boolean; voided: boolean; result?: Record<string, unknown> }
  },
}

const SENT = 'sent'
let snapshot = new Map(box.all().map((x) => [x.ask, x]))
/* The snapshot follows the box itself, not whoever happens to be drawn: what
   is learned before any form is on the page (a refresh asking the server) is
   what the first form to draw sees. */
box.subscribe(() => { snapshot = new Map(box.all().map((x) => [x.ask, x])); notify(SENT) })
/* the page binding to its Brain changes which answers are this page's */
BOUND.page.subscribe(() => { snapshot = new Map(box.all().map((x) => [x.ask, x])); notify(SENT) })
/** Every answer that was sent and that the record does not yet show, by question. */
export function useSent(): Map<string, Sent> {
  return useSyncExternalStore((f) => subscribe(SENT, f), () => snapshot, () => snapshot)
}
export const sentFor = (ask: string): Sent | undefined => box.get(ask)

/** The record was read: a kept answer the record now shows has done its job,
 *  and from here the form is drawn from the record alone. */
function settle(r: Read) {
  for (const e of r.expectations) {
    const kept = box.get(e.id)
    if (kept && O.settledBy(kept, e)) {
      if (e.response_present) freshly.set(e.id, kept)
      box.drop(e.id)
    }
  }
}
/** Answers this page sent that the record has since shown closed their
 *  question: drawn as just-recorded here, and gone with the page. */
const freshly = new Map<string, Sent>()
export const freshOf = (ask: string): Sent | undefined => freshly.get(ask)
export const WITHDRAWN = O.WITHDRAWN
export const NOT_HELD_YET = O.NOT_HELD_YET

/* AFTER A REFRESH, OR IN ANOTHER TAB: an answer that was being sent when its
   page went away is asked about (a read), never sent again by itself. */
if (typeof window !== 'undefined') {
  /* each Brain's kept answers are asked about once, by the page bound to it (reads only) */
  const resumed = new Set<string>()
  const resumeNow = () => {
    const b = BOUND.guarding() ? BOUND.page.bound() : ''
    if (b === null || resumed.has(b)) return
    resumed.add(b)
    void O.resume(box, net).then(() => reloadAll())
  }
  resumeNow()
  BOUND.page.subscribe(resumeNow)
  window.addEventListener('storage', (ev) => { if (!ev.key || ev.key.startsWith(O.STORE_PREFIX)) box.refresh() })
}

/** What a send came to, for the form: nothing here is thrown for an
 *  ambiguous ending, because the owner's words are kept and shown with it. */
export interface SendResult { sent: string[]; refused: { ask: string; why: string } | null; unknown: string[] }

/** Post each chosen question's reply, one after another, each under its own
 *  operation key and kept before it leaves. Stops at the first that is
 *  refused or whose outcome is unknown; the rest stay chosen. */
export async function send(group: Group, picks: { ask: Ask; pick: Pick; text: string }[], me: string | null, continueWith?: string | null): Promise<SendResult> {
  const conv = group.conversation
  const out: SendResult = { sent: [], refused: null, unknown: [] }
  /* ONE ANSWER, HOWEVER MANY COPIES OR TABS. A question with an answer
     already sent -- on its way, recorded and not yet shown by the record, or
     of unknown outcome -- is not answered again from here
     (opr-6848904b24ec). */
  box.refresh()
  const now = picks.filter((p) => !box.get(p.ask.id))
  for (const { ask, pick, text } of now) {
    let body
    try {
      body = replyFor({ ask, pick, text, me, post: group.post, continueWith })
    } catch (e) {
      throw Object.assign(new Error(String((e as Error).message)), { ask: ask.id })
    }
    const op = O.newOp(ask.id)
    const label = pick.kind === 'option' ? (ask.options ?? [])[pick.option]?.label ?? null : null
    const kept: Sent = {
      ask: ask.id, op, conversation: conv ?? '', author: me, body: { ...body, op }, pick, text, label,
      brain: BOUND.guarding() ? BOUND.page.bound() : null,
      continued: body.action === 'ask-participant', phase: 'sending', at: Date.now(),
      turn: null, number: null, dispatched: null, did: null, why: null, kept: true,
    }
    const got = await O.deliver(box, net, kept)
    if (got.kind === 'recorded') { out.sent.push(ask.id); continue }
    if (got.kind === 'refused') { out.refused = { ask: ask.id, why: got.why }; break }
    out.unknown.push(ask.id)
    /* NOT KNOWN IS ASKED ABOUT AT ONCE, by a read: when only the answer was
       lost, this finds the post and the form says Recorded; when the server
       cannot be reached either, it stays not confirmed, with the words. */
    void O.ask(box, net, ask.id).then((got) => { if (got === 'recorded') void reloadAll() })
    break
  }
  void reloadAll()
  return out
}

/** Kept by a page from before answers named their Brain: never sent again or withdrawn. */
export const isLegacySent = (ask: string): boolean => { const k = box.get(ask); return !!k && O.isLegacy(k) }
export const LEGACY = O.LEGACY

/** ON A PAGE BOUND TO A BRAIN, the answers kept from before answers named their Brain, still
 *  unconfirmed: shown with their words, so none of them disappears without a word. Never sent
 *  again or withdrawn: Check asks this Brain (a read), Forget removes the note from this browser
 *  only. (A page bound to no Brain shows them on their own forms, as always.) */
export function useLegacySent(): Sent[] {
  useSent()
  return BOUND.guarding() ? unscoped.all().filter((s) => O.isLegacy(s) && s.phase !== 'recorded') : []
}
export async function checkLegacy(ask: string): Promise<'recorded' | 'absent' | 'voided' | null> {
  const got = await O.ask(unscoped, net, ask)
  if (got === 'recorded') { unscoped.drop(ask); void reloadAll() }
  return got
}
export const forgetLegacy = (ask: string) => unscoped.drop(ask)

/** Ask the server what a kept answer came to (a read). */
export async function checkSent(ask: string): Promise<'recorded' | 'absent' | 'voided' | null> {
  const got = await O.ask(box, net, ask)
  if (got === 'recorded') void reloadAll()
  return got
}

/** THE PAGE'S BRAIN MOVED UNDER A KEPT ANSWER: it names a Brain this page is
 *  no longer bound to, so sending it again from here could write to another
 *  Brain. Asking about it is a read and stays allowed. */
export const BRAIN_MOVED =
  'this page is bound to a different Brain than the one that answer was sent to, so it is never sent again from here. '
  + 'Check again asks this Brain whether it holds it.'

/** WHY A KEPT ANSWER OF UNKNOWN OUTCOME IS NOT SENT AGAIN, or null where it
 *  may be. `clarify` is whether the question, AS THE RECORD READS NOW, needs
 *  clarifying before one of its choices could be an answer
 *  (./decisionPresentation `clarifyNeeded`): an attempted CHOICE on such a
 *  question is held, so recovery cannot become the one path that records an
 *  ambiguous answer after the page knows better (review finding F3,
 *  ent-4ca09a1119c8). An attempted answer in the owner's own words is not a
 *  choice and is unaffected, and nothing here drops the kept answer, its words,
 *  its operation key or anything the record already holds. */
export function resendHeld(ask: string, clarify = false): string | null {
  const kept = box.get(ask)
  if (!kept) return null
  if (O.isLegacy(kept)) return O.LEGACY
  if (BOUND.guarding() && kept.brain !== BOUND.page.bound()) return BRAIN_MOVED
  if (clarify && (kept.pick as Pick | undefined)?.kind === 'option') return P_HOLDS
  return null
}

/** Send a kept answer of unknown outcome again: the SAME request under the
 *  SAME key, so if the first did land this is answered with that post and
 *  nothing is written twice. Held answers (`resendHeld`) are not sent, and
 *  nothing about them changes. */
export async function resend(ask: string, clarify = false): Promise<O.Outcome | null> {
  const kept = box.get(ask)
  if (!kept || kept.phase !== 'unknown') return null
  if (resendHeld(ask, clarify)) return null
  const got = await O.deliver(box, net, kept)
  void reloadAll()
  return got
}

/** Give a kept answer of unknown outcome up for good, ON THE SERVER'S WORD
 *  (one transaction there): either it was never recorded and now never will
 *  be, and its words come back as a draft to change or send as a new answer;
 *  or it had landed after all, and the form says Recorded. Until the server
 *  says one of those, nothing is handed back: "not recorded yet" is not
 *  "will not be recorded". */
export async function giveUp(ask: string): Promise<{ outcome: 'voided'; pick: Pick; text: string } | { outcome: 'recorded' } | null> {
  const got = await O.giveUp(box, net, ask)
  if (!got) return null
  void reloadAll()
  return got.outcome === 'voided' ? { outcome: 'voided', pick: got.pick as Pick, text: got.text } : got
}

/** Whether a question's choices carry what happens to findings: such a
 *  decision is made by a choice, and words alone leave it open. */
export const decidesFindings = (e: Ask): boolean => (e.options ?? []).some((o) => !!o.selections || !!o.per_finding)
