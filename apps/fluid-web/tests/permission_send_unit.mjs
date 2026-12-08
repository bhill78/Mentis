/* ------------------------------------------------------------------------ *
 * WHAT ACTUALLY LEAVES THE PAGE, AND WHEN -- the captured request.
 *
 * WHY THIS EXISTS. The focused independent re-review of the composer
 * correction (adm-871e7b570a26) reproduced a permission escalation that every
 * check about the draft passed: the Brain a page is bound to is answered
 * AFTER the composer mounts, so Send can be pressed while the answer is
 * pending, and the body is built and serialised THEN. Quiet's real write
 * guard (`guardWrites`) does not save it -- it waits for the binding and sets
 * `X-Mentis-Brain` on a body that already exists -- so the write left naming
 * one Brain while carrying another's Allow All, "may coordinate" and
 * side-work depth. A workspace's ask, which is not guarded at all, left at
 * once.
 *
 * So this does not read a draft: it presses Send in that window, through the
 * REAL lifecycle, the REAL workspace request client and the REAL write guard,
 * and looks at the request that arrives at `fetch` -- its JSON body, its
 * headers, and whether it left before the page could say where it was going.
 *
 * WHAT IT DOES NOT CLAIM. No browser, no pixels, no server: `fetch` is a
 * recorder here, and the record end of it (what intake does with such a body)
 * is the server's own tests. What this establishes is what the client emits.
 * ------------------------------------------------------------------------ */

import assert from 'node:assert/strict'
import { registerHooks } from 'node:module'
import { readFileSync, existsSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import ts from '../node_modules/typescript/lib/typescript.js'

const stub = new URL('./space_react_stub.mjs', import.meta.url).href

registerHooks({
  resolve(specifier, context, next) {
    if (specifier === 'react' || specifier === 'react/jsx-runtime') return { url: stub, shortCircuit: true }
    if (specifier.startsWith('.')) {
      for (const suffix of ['.ts', '.tsx', '/index.ts']) {
        const url = new URL(specifier + suffix, context.parentURL)
        if (existsSync(fileURLToPath(url))) return { url: url.href, shortCircuit: true }
      }
    }
    return next(specifier, context)
  },
  load(url, context, next) {
    if (url.endsWith('.css')) return { format: 'module', source: '', shortCircuit: true }
    if (/\.tsx?$/.test(url))
      return {
        format: 'module',
        shortCircuit: true,
        source: ts.transpileModule(readFileSync(fileURLToPath(url), 'utf8'), {
          compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX },
        }).outputText,
      }
    return next(url, context)
  },
})

/* ---- the little of a browser this needs, BEFORE the page's modules load -- */

const ORIGIN = 'http://localhost:5173'
globalThis.window = globalThis
globalThis.location = { origin: ORIGIN, pathname: '/', search: '', hash: '' }
globalThis.sessionStorage = undefined

/** EVERY REQUEST THAT LEAVES, in order, as the network would see it. */
const left = []
/** WHAT THE SERVER IS, when a write gets there. Set per case: a Brain whose name
 *  does not match what the write names is the server having come to serve another
 *  one between the asking and the writing, and it answers as Mentis's own check
 *  does (`mentis/web/__init__.py`, `_other_brain`: 409 `BrainChanged`, nothing
 *  written). Null is a server that answers every write. */
let serving = null
/** A canned answer for the next write, where a case needs the server to refuse. */
let refuseWith = null
globalThis.fetch = async (input, init) => {
  const url = typeof input === 'string' ? input : String(input)
  const headers = new Headers(init?.headers ?? undefined)
  const method = (init?.method ?? 'GET').toUpperCase()
  const named = headers.get('X-Mentis-Brain')
  left.push({
    url,
    method,
    brain: named,
    body: typeof init?.body === 'string' ? JSON.parse(init.body) : null,
  })
  if (refuseWith && method !== 'GET') {
    const { status, body } = refuseWith
    return new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } })
  }
  if (serving && method !== 'GET' && named && named !== serving)
    return new Response(JSON.stringify({ error: 'Nothing was recorded: this server serves another Brain.', kind: 'BrainChanged' }),
      { status: 409, headers: { 'Content-Type': 'application/json' } })
  return new Response(JSON.stringify({ conversation: 'ent-conversation', turn: 'ent-turn', number: 1 }),
    { status: 200, headers: { 'Content-Type': 'application/json' } })
}

const R = await import('./space_react_stub.mjs')
const { usePermissionDefault, UNPLACED_SEND } = await import('../src/fluid/composer/useDefault.ts')
const { createBinding, guardWrites, guarding, page } = await import('../src/brainBinding.ts')
const { saveDefault, seedAddressees } = await import('../src/fluid/composer/permissionDefault.ts')
const { bodyOf, emptyDraft } = await import('../src/composer/draft.ts')
const { sendRequest, workspaceRequest } = await import('../src/fluid/workspaces/client.ts')
const { MANAGED_POST, UNNAMED_POST, sendPost, unnamed } = await import('../src/fluid/composer/post.ts')

let checks = 0
const is = (a, b, what) => { assert.strictEqual(a, b, what); checks += 1 }
const eq = (a, b, what) => { assert.deepEqual(a, b, what); checks += 1 }
const ok = (a, what) => { assert.ok(a, what); checks += 1 }
const no = (a, what) => { assert.ok(!a, what); checks += 1 }

const bag = (seed = {}) => {
  const held = { ...seed }
  return {
    get length() { return Object.keys(held).length },
    clear() { for (const k of Object.keys(held)) delete held[k] },
    getItem: (k) => (k in held ? held[k] : null),
    key: (i) => Object.keys(held)[i] ?? null,
    removeItem: (k) => { delete held[k] },
    setItem: (k, v) => { held[k] = String(v) },
  }
}

const BRAIN_A = 'corpus-1@a1b2c3d4e5f60718'
const BRAIN_B = 'corpus-1@9f8e7d6c5b4a3921'
const OWNER = 'ent-owner-a'
const SCOPE_A = `${BRAIN_A}|${OWNER}`
const ALL = { consent: { mode: 'all', workspaces: ['C:\\Work\\Mentis'] }, coordinate: true, followUp: 1 }
const WORDS = 'look at the overnight run'

/** THE DRAFT THE TAB KEPT, filled in on Brain A: words of the owner's own,
 *  and the three concrete permission values the saved default put there. */
const keptOnA = (over = {}) => ({
  ...emptyDraft(), text: WORDS, restored: true, seeded: true, seededIn: SCOPE_A, askMentis: { ...ALL }, ...over,
})

/** A Brain answer this test releases itself: asks are pending until `answer`,
 *  and asks made after it are answered at once. */
const heldAnswer = (binding, brain) => {
  let open = false
  let waiting = []
  const say = () => { if (brain) binding.saw(brain); return brain ? true : null }
  const confirm = () => {
    if (open) return Promise.resolve(say())
    return new Promise((res) => { waiting.push(() => res(say())) })
  }
  return { confirm, answer: () => { open = true; const w = waiting; waiting = []; w.forEach((f) => f()) } }
}

/** The composer around the lifecycle, as Composer.tsx is: a draft in state,
 *  every change to it through the one seam, and the real `sending` the send
 *  path submits through. */
function mount({ draft, storage, binding, confirm }) {
  const seen = {}
  const Composing = (props) => {
    const [held, setHeld] = R.useState(() => props.draft)
    const setDraft = (fn) => setHeld((d) => seedAddressees(typeof fn === 'function' ? fn(d) : fn, true))
    const got = usePermissionDefault({
      enabled: true, fresh: true, owner: OWNER, draft: held, setDraft,
      binding: props.binding, confirm: props.confirm, storage: props.storage,
    })
    seen.draft = held
    seen.place = got.sending
    return null
  }
  R.act(() => { R.render(R.createElement(Composing, { draft, storage, binding, confirm })) })
  return seen
}

/** PRESSING SEND ON A WORKSPACE'S ASK, exactly as Composer.tsx does it: the
 *  draft is placed against the scope this submission resolves to, the body is
 *  built from what came back, and that is what goes through the real request
 *  client (`workspaceRequest` / `sendRequest`, POST /fluid/api/requests). */
const press = async (seen, draft) => {
  const ready = await seen.place(draft ?? seen.draft)
  if (!ready.ok) return { sent: false, why: ready.why }
  const post = bodyOf(ready.draft, OWNER, ready.draft.topics, 'ask-mentis')
  /* `ready.brain` goes to the write, as Composer.tsx hands it to `asking.send`
     and workspaces/Column.tsx hands it on: the write names what the submission
     was placed against. */
  try {
    const got = await sendRequest(workspaceRequest(post, 'wsp-1', 'op-1'), ready.brain)
    return { sent: true, got }
  } catch (e) {
    return { sent: false, refused: e.refusal, why: e.message }
  }
}

/** PRESSING SEND ON AN ORDINARY CONVERSATION COMPOSER, exactly as
 *  Composer.tsx's other branch does it: the draft is placed, the naming rule
 *  is asked before anything is written, the body is built with the
 *  conversation it goes into, and that is what goes through the REAL ordinary
 *  write (`sendPost`, POST /fluid/api/posts). This is the path R1 found: it
 *  used to build its own headers and name no Brain. */
const CONV = 'ent-conversation'
const pressPost = async (seen, draft) => {
  const ready = await seen.place(draft ?? seen.draft)
  if (!ready.ok) return { sent: false, why: ready.why }
  if (unnamed(ready.draft, ready.brain)) return { sent: false, why: UNNAMED_POST, wrote: false }
  const d = ready.draft
  const body = { ...bodyOf(d, OWNER, d.topics, 'ask-mentis'), conversation: CONV, op: 'op-post-1' }
  try {
    return { sent: true, got: await sendPost(body, d, ready.brain) }
  } catch (e) {
    return { sent: false, why: e.message }
  }
}

/** let every pending microtask run, so "nothing has left yet" means it. */
const settle = () => new Promise((res) => setImmediate(res))

/* ======================================================================== *
 * 1. A WORKSPACE'S ASK, WHICH NOTHING GUARDS, DOES NOT LEAVE BEFORE THE
 *    PAGE CAN SAY WHERE IT IS GOING
 * ======================================================================== */
{
  no(guarding(), 'the older Fluid shell guards none of its writes, as it never did')
  const storage = bag()
  saveDefault(SCOPE_A, ALL, storage, 1000)
  const binding = createBinding()
  const brain = heldAnswer(binding, BRAIN_B)
  const seen = mount({ draft: keptOnA(), storage, binding, confirm: brain.confirm })
  eq(seen.draft.askMentis, ALL, 'the kept draft still holds what was filled in on the Brain it was written on')
  const sending = press(seen)
  await settle()
  is(left.length, 0, 'pressing Send while the Brain is still being asked sends nothing at all')
  /* the server answers now: another Brain than the draft was filled in on */
  brain.answer()
  const out = await sending
  R.act(() => {})
  ok(out.sent, 'and once it has answered, the ask goes')
  const req = left.find((r) => r.url.endsWith('/fluid/api/requests'))
  ok(req, 'to the workspace request door')
  is(req.method, 'POST', 'as a write')
  eq(req.body.from, { workspace: 'wsp-1' }, 'started in the workspace it was asked from')
  is(req.body.text, WORDS, 'carrying the words the owner wrote')
  no('ask_mentis' in req.body, 'and no permission selection of the other Brain\'s: no Allow All')
  is(JSON.stringify(req.body).includes('"mode":"all"'), false, 'nothing in the body says Allow All')
  is(JSON.stringify(req.body).includes('"coordinate":true'), false, 'nothing in it coordinates')
  is(JSON.stringify(req.body).includes('follow_up'), false, 'and nothing in it carries side-work depth')
  no('seededIn' in req.body, 'nor any of the composer\'s own bookkeeping')
  is(req.brain, null, 'and it names no Brain: it carries nothing scoped to one, as this page\'s writes never did')
  left.length = 0
}

/* ======================================================================== *
 * 2. THE SAME SCOPE IS NOT NARROWED: what the owner has been looking at is
 *    what the request carries, once the answer names that same Brain
 * ======================================================================== */
{
  const storage = bag()
  saveDefault(SCOPE_A, ALL, storage, 1000)
  const binding = createBinding()
  const brain = heldAnswer(binding, BRAIN_A)
  serving = BRAIN_A
  const seen = mount({ draft: keptOnA(), storage, binding, confirm: brain.confirm })
  const sending = press(seen)
  await settle()
  brain.answer()
  const out = await sending
  R.act(() => {})
  ok(out.sent, 'the ask goes once the Brain answers')
  const req = left.find((r) => r.url.endsWith('/fluid/api/requests'))
  eq(req.body.ask_mentis,
    { consent: { mode: 'all', workspaces: ['C:\\Work\\Mentis'] }, coordinate: true, follow_up: { depth: 1 } },
    'carrying the three concrete values the owner chose, for the Brain they chose them on')
  is(req.brain, BRAIN_A, 'and naming the Brain those values belong to, on the write itself')
  serving = null
  left.length = 0
}

/* ======================================================================== *
 * 3. A PAGE THAT CANNOT SAY AT ALL SENDS NOTHING, AND LOSES NOTHING
 * ======================================================================== */
{
  const storage = bag()
  saveDefault(SCOPE_A, ALL, storage, 1000)
  const binding = createBinding()
  const brain = heldAnswer(binding, null)
  const seen = mount({ draft: keptOnA(), storage, binding, confirm: brain.confirm })
  const sending = press(seen)
  await settle()
  brain.answer()
  const out = await sending
  R.act(() => {})
  no(out.sent, 'a submission the page cannot place is not sent')
  is(out.why, UNPLACED_SEND, 'and says why, in words about what was taken out of it')
  is(left.filter((r) => r.method === 'POST').length, 0, 'nothing was written')
  is(seen.draft.text, WORDS, 'the owner\'s words are still in the draft')
  is(seen.draft.askMentis, undefined, 'and what was filled in is out of it, so the controls say what a send would carry')
  /* pressing Send again sends what the controls now say, and nothing else */
  const again = await press(seen)
  R.act(() => {})
  ok(again.sent, 'the next press goes')
  const req = left.find((r) => r.url.endsWith('/fluid/api/requests'))
  is(req.body.text, WORDS, 'with the words intact')
  no('ask_mentis' in req.body, 'and no permission selection at all')
  left.length = 0
}

/* ======================================================================== *
 * 3a. B1-F1: A FRESH CONFIRMATION THAT FAILED IS NOT THE OLD BINDING
 *
 * The re-review's first blocking finding. The page IS bound -- to A, where the
 * saved configuration was filled in -- and the server has since come to serve
 * B (a copy, or a copy restored in place: the ordinary case). Send asks afresh,
 * which is the only thing on an unguarded page that would notice, and that ask
 * fails: unreachable, a 503, an answer naming no Brain. Falling back to the
 * binding it already had resolved A|owner, kept Allow All in the body, and sent
 * it unnamed to B. So a failed fresh ask places nothing.
 * ======================================================================== */
{
  const storage = bag()
  saveDefault(SCOPE_A, ALL, storage, 1000)
  const binding = createBinding()
  binding.saw(BRAIN_A)
  /* the Brain read fails while the write door still works */
  let asks = 0
  const cannotSay = async () => { asks += 1; return null }
  serving = BRAIN_B
  const seen = mount({ draft: keptOnA(), storage, binding, confirm: cannotSay })
  R.act(() => {})
  eq(seen.draft.askMentis, ALL, 'the draft holds what was filled in on the Brain this page is bound to')
  const out = await press(seen)
  R.act(() => {})
  no(out.sent, 'a submission whose fresh confirmation failed is not sent')
  is(out.why, UNPLACED_SEND, 'and says why, rather than being placed against a binding nobody confirmed')
  ok(asks >= 1, 'the server was asked afresh')
  is(left.filter((r) => r.method === 'POST').length, 0, 'nothing was written anywhere')
  is(seen.draft.text, WORDS, 'the owner\'s words are still in the draft')
  is(seen.draft.askMentis, undefined, 'and what was filled in is out of it, so the controls say what the next send carries')
  is(binding.bound(), BRAIN_A, 'the binding itself is untouched: a read that failed is not a move')
  no(binding.moved(), '')
  /* and the next press, with the read still failing, carries nothing of A's */
  const again = await press(seen)
  R.act(() => {})
  ok(again.sent, 'the next press goes, since the draft now holds nothing of any Brain\'s default')
  const req = left.find((r) => r.url.endsWith('/fluid/api/requests'))
  is(req.body.text, WORDS, 'with the words intact')
  no('ask_mentis' in req.body, 'no Allow All')
  is(req.brain, null, 'and naming no Brain, carrying nothing scoped to one')
  serving = null
  left.length = 0
}

/* ======================================================================== *
 * 3b. B1-F2: THE RESOLVED BRAIN IS BOUND TO THE WRITE ITSELF
 *
 * The re-review's second blocking finding. The fresh ask answered A, truly --
 * and the server came to serve B between that answer and the POST. A check
 * before a write cannot say where the write is committed, so the write names
 * what it was placed against, and Mentis's own check (`_other_brain`) refuses
 * it: 409 `BrainChanged`, nothing recorded, rather than A's Allow All,
 * coordination and side-work depth landing in B's Work.
 * ======================================================================== */
{
  const storage = bag()
  saveDefault(SCOPE_A, ALL, storage, 1000)
  const binding = createBinding()
  binding.saw(BRAIN_A)
  /* the ask says A; the server is B by the time the write gets there */
  const saysA = async () => binding.saw(BRAIN_A)
  serving = BRAIN_B
  const seen = mount({ draft: keptOnA(), storage, binding, confirm: saysA })
  R.act(() => {})
  const out = await press(seen)
  R.act(() => {})
  no(out.sent, 'the write is refused rather than recorded in the Brain it was not placed against')
  is(out.refused, 'moved', 'as the server having moved on, which is what it is')
  const req = left.find((r) => r.url.endsWith('/fluid/api/requests'))
  ok(req, 'the request did leave')
  is(req.brain, BRAIN_A, 'naming the Brain its values were placed against, which is how the server could refuse it')
  eq(req.body.ask_mentis,
    { consent: { mode: 'all', workspaces: ['C:\\Work\\Mentis'] }, coordinate: true, follow_up: { depth: 1 } },
    'the body carried A\'s own three values, and nothing accepted them')
  is(seen.draft.text, WORDS, 'the owner\'s words are kept: nothing of theirs is lost by the refusal')
  serving = null
  left.length = 0
}

/* ======================================================================== *
 * 3c. R1: THE ORDINARY CONVERSATION WRITE CARRIES THE CONFIRMED BRAIN
 *
 * The residual the focused re-review blocked on (ent-427a0f9ea610). A draft
 * filled in on A, restored into a conversation composer on a page that
 * installs NO write guard (legacy Fluid, still served at /fluid), goes out by
 * `POST /fluid/api/posts` -- which built its own headers and named no Brain.
 * The same scope, the ordinary case first: what the owner has been looking at
 * is what the post carries, and the write names the Brain it belongs to.
 * ======================================================================== */
{
  const storage = bag()
  saveDefault(SCOPE_A, ALL, storage, 1000)
  const binding = createBinding()
  binding.saw(BRAIN_A)
  const saysA = async () => binding.saw(BRAIN_A)
  serving = BRAIN_A
  no(guarding(), 'the page guards none of its writes, as legacy Fluid never did')
  const seen = mount({ draft: keptOnA(), storage, binding, confirm: saysA })
  R.act(() => {})
  const out = await pressPost(seen)
  R.act(() => {})
  ok(out.sent, 'the ordinary post goes to the Brain it was placed against')
  const req = left.find((r) => r.url.endsWith('/fluid/api/posts'))
  ok(req, 'to the conversation door, as it always did')
  is(req.method, 'POST', 'as a write')
  is(req.body.conversation, CONV, 'into the conversation it was written in')
  is(req.body.text, WORDS, 'carrying the owner\'s words')
  eq(req.body.ask_mentis,
    { consent: { mode: 'all', workspaces: ['C:\\Work\\Mentis'] }, coordinate: true, follow_up: { depth: 1 } },
    'and the three concrete values the owner chose on this Brain')
  is(req.brain, BRAIN_A, 'and the write NAMES that Brain, which is what R1 found missing')
  serving = null
  left.length = 0
}

/* ======================================================================== *
 * 3d. R1: THE SERVER COMING TO SERVE ANOTHER BRAIN AFTER THE CONFIRMATION
 *
 * The race itself, through the real write: the fresh ask answered A truly, and
 * the server was B by the time the post got there. Mentis's own check refuses
 * it (`_other_brain`: 409 `BrainChanged`, nothing read of the body and nothing
 * written) instead of recording A's Allow All, coordination and side-work
 * depth in B's Work -- and the refusal costs the owner nothing: the words, the
 * held attachment and the choice they made by hand are all still in the draft.
 * ======================================================================== */
{
  const storage = bag()
  saveDefault(SCOPE_A, ALL, storage, 1000)
  const binding = createBinding()
  binding.saw(BRAIN_A)
  const saysA = async () => binding.saw(BRAIN_A)
  serving = BRAIN_B
  const attached = [{ id: 'att-1', name: 'overnight.log', mime: 'text/plain', size: 9, ref: 'adm-held1', state: 'held' }]
  /* a choice of the owner's own beside what was filled in: "this work only" */
  const held = keptOnA({ attached, askMentis: { ...ALL, coordinate: false, decided: ['coordinate'] } })
  const seen = mount({ draft: held, storage, binding, confirm: saysA })
  R.act(() => {})
  const out = await pressPost(seen)
  R.act(() => {})
  no(out.sent, 'the post is refused rather than recorded in the Brain it was not placed against')
  ok(/another Brain/.test(out.why), 'and the owner is told that is what happened')
  const req = left.find((r) => r.url.endsWith('/fluid/api/posts'))
  ok(req, 'the post did leave, naming what it was placed against')
  is(req.brain, BRAIN_A, 'which is how the server could refuse it before reading the body')
  is(req.body.ask_mentis.consent.mode, 'all', 'the body carried A\'s own values, and nothing accepted them')
  ok(page.moved(), 'the page is moved: nothing scoped goes again until it is reloaded')
  is(seen.draft.text, WORDS, 'the owner\'s words are kept')
  is(seen.draft.attached.length, 1, 'the held attachment is kept')
  is(seen.draft.attached[0].ref, 'adm-held1', 'as it was')
  is(seen.draft.askMentis.coordinate, false, 'and the choice they made by hand is untouched')
  serving = null
  left.length = 0
}

/* ======================================================================== *
 * 3e. AND A POST CARRYING NOTHING SCOPED NAMES NO BRAIN, AS IT ALWAYS DID
 *
 * Two ways a body comes to carry nothing of anybody's default: nothing was
 * ever filled in, and what was filled in was placed against another scope and
 * left out. Neither names a Brain, and neither asks the server anything extra.
 * ======================================================================== */
{
  const storage = bag()
  const binding = createBinding()
  binding.saw(BRAIN_A)
  const saysA = async () => binding.saw(BRAIN_A)
  serving = BRAIN_A
  /* nothing saved, nothing filled in */
  const plain = mount({ draft: { ...emptyDraft(), text: WORDS }, storage, binding, confirm: saysA })
  R.act(() => {})
  const out = await pressPost(plain)
  R.act(() => {})
  ok(out.sent, 'a draft nothing was filled into is sent exactly as it was')
  let req = left.find((r) => r.url.endsWith('/fluid/api/posts'))
  is(req.brain, null, 'naming no Brain')
  no('ask_mentis' in req.body, 'and carrying no permission selection')
  is(left.filter((r) => r.method === 'GET').length, 0, 'and the server was asked nothing to establish that')
  left.length = 0
  /* filled in on A, now on B: placed against B, A's values left out */
  const other = bag()
  saveDefault(SCOPE_A, ALL, other, 1000)
  const toB = createBinding()
  const seen = mount({ draft: keptOnA(), storage: other, binding: toB, confirm: async () => toB.saw(BRAIN_B) })
  R.act(() => {})
  serving = BRAIN_B
  const next = await pressPost(seen)
  R.act(() => {})
  ok(next.sent, 'and a draft placed against another scope goes without what was filled in')
  req = left.find((r) => r.url.endsWith('/fluid/api/posts'))
  is(req.body.text, WORDS, 'with the words intact')
  no('ask_mentis' in req.body, 'no Allow All of the other Brain\'s')
  is(req.brain, null, 'and naming no Brain, since it carries nothing scoped to one')
  serving = null
  left.length = 0
}

/* ======================================================================== *
 * 3f. AND IT FAILS CLOSED: a body still carrying placed values, with no Brain
 *     to name them, is NOT SENT -- rather than left to leave unnamed, which is
 *     the shape the defect had. The write boundary's own rule, asked of the
 *     draft the body was built from.
 * ======================================================================== */
{
  const scoped = keptOnA()
  ok(unnamed(scoped, null), 'a draft that was filled in, with no Brain, is a write that must not leave')
  no(unnamed(scoped, BRAIN_A), 'placed against a Brain, it may')
  no(unnamed({ ...emptyDraft(), text: WORDS }, null), 'and a draft nothing was filled into never needed one')
  const body = { ...bodyOf(scoped, OWNER, [], 'ask-mentis'), conversation: CONV, op: 'op-closed' }
  await assert.rejects(() => sendPost(body, scoped, null),
    (e) => e.message === UNNAMED_POST, 'the write itself refuses it, whatever asked for it')
  checks += 1
  is(left.filter((r) => r.method === 'POST').length, 0, 'and nothing left the page')
  left.length = 0
}

/* ======================================================================== *
 * 4. QUIET'S REAL WRITE GUARD: the header and the body are the same Brain's
 *
 *    This is the re-review's step 5. The guard holds the write until the page
 *    is bound and then names that Brain -- so the body it names must have
 *    been built against the same answer, not before it.
 * ======================================================================== */
{
  const storage = bag()
  saveDefault(SCOPE_A, ALL, storage, 1000)
  const binding = createBinding()
  const brain = heldAnswer(binding, BRAIN_B)
  guardWrites(binding)
  ok(guarding(), 'the page guards its writes, as Quiet Chat does')
  const seen = mount({ draft: keptOnA(), storage, binding, confirm: brain.confirm })
  const sending = press(seen)
  await settle()
  is(left.filter((r) => r.method === 'POST').length, 0, 'no write leaves before the page is bound')
  brain.answer()
  const out = await sending
  R.act(() => {})
  ok(out.sent, 'the write goes once it is')
  const req = left.find((r) => r.url.endsWith('/fluid/api/requests'))
  is(req.brain, BRAIN_B, 'naming the Brain the server actually serves')
  no('ask_mentis' in req.body, 'and carrying nothing that was filled in for the other one')
  left.length = 0
}

/* ======================================================================== *
 * 5. A NAMED REQUEST, GUARDED, CARRIES NO COPY OF THE OTHER BRAIN'S EITHER
 * ======================================================================== */
{
  const storage = bag()
  saveDefault(SCOPE_A, ALL, storage, 1000)
  const binding = createBinding()
  const brain = heldAnswer(binding, BRAIN_B)
  const worker = { participant: 'ent-worker', alias: '@Worker', dispatch: true, ...ALL, seeded: true }
  const seen = mount({ draft: keptOnA({ to: [worker] }), storage, binding, confirm: brain.confirm })
  const sending = press(seen)
  await settle()
  brain.answer()
  const out = await sending
  R.act(() => {})
  ok(out.sent, 'the named request goes once the page is bound')
  const req = left.find((r) => r.url.endsWith('/fluid/api/requests'))
  is(req.brain, BRAIN_B, 'naming the Brain it is recorded in')
  is(req.body.dispatch.length, 1, 'asking the one recipient to work')
  no('consent' in req.body.dispatch[0], 'with no Permission Mode of the other Brain\'s')
  no('follow_up' in req.body.dispatch[0], 'no side-work permission')
  is(req.body.dispatch[0].coordinate, false, 'and no authority to coordinate')
  is(req.body.dispatch[0].participant, 'ent-worker', 'while who was asked is untouched')
  left.length = 0
}

/* ======================================================================== *
 * 6. AND THE ORDINARY POST ON A GUARDED PAGE IS NAMED ONCE, THE SAME BRAIN
 *
 * Quiet Chat's conversation composer makes the same ordinary write, on a page
 * whose guard names every write. The Brain the submission was placed against
 * and the Brain the guard names are the one answer -- the guard sets the
 * header last and sets it to what the page is bound to -- so nothing here
 * sends the body one Brain's name and the header another's.
 * ======================================================================== */
{
  ok(guarding(), 'this page guards its writes, as Quiet Chat does')
  const storage = bag()
  const SCOPE_B = `${BRAIN_B}|${OWNER}`
  saveDefault(SCOPE_B, ALL, storage, 1000)
  /* the guard installed above resolves through its own binding, bound to B;
     this draft was filled in on B, which is the same Brain and same scope */
  const binding = createBinding()
  binding.saw(BRAIN_B)
  serving = BRAIN_B
  const seen = mount({
    draft: { ...emptyDraft(), text: WORDS, restored: true, seeded: true, seededIn: SCOPE_B, askMentis: { ...ALL } },
    storage, binding, confirm: async () => binding.saw(BRAIN_B),
  })
  R.act(() => {})
  const out = await pressPost(seen)
  R.act(() => {})
  ok(out.sent, 'the ordinary post goes')
  const posts = left.filter((r) => r.url.endsWith('/fluid/api/posts'))
  is(posts.length, 1, 'once')
  is(posts[0].brain, BRAIN_B, 'naming the Brain the page is bound to and the body was placed against')
  is(posts[0].body.ask_mentis.consent.mode, 'all', 'carrying that Brain\'s own values')
  serving = null
  left.length = 0
}

/* ======================================================================== *
 * 7. A MAGNET'S CONVERSATION IS NOT THE COMPOSER'S TO ROUTE (owner report
 *    2026-12-08). Ask Mentis, an @-addressed ask and a plain post all go to
 *    the one conversation write, naming the Conversation, exactly as in any
 *    other Conversation: the server answers it as that Conversation's managed
 *    request. And a refusal by the managed door's code is said in words the
 *    owner can act on -- never a route.
 * ======================================================================== */
{
  const binding = createBinding()
  binding.saw(BRAIN_B)
  const storage = bag()
  const worker = { participant: 'ent-worker', alias: '@Worker', dispatch: true }
  for (const [what, draft] of [
    ['Ask Mentis', { ...emptyDraft(), text: WORDS }],
    ['an @-addressed ask', { ...emptyDraft(), text: WORDS, to: [worker] }],
    ['a plain post', { ...emptyDraft(), text: WORDS, action: 'record-only' }],
  ]) {
    const seen = mount({ draft, storage, binding, confirm: async () => binding.saw(BRAIN_B) })
    R.act(() => {})
    const out = await pressPost(seen)
    R.act(() => {})
    ok(out.sent, `${what} goes`)
    const sent = left.filter((r) => r.method === 'POST')
    is(sent.length, 1, `${what}: one write`)
    ok(sent[0].url.endsWith('/fluid/api/posts'), `${what}: through the one conversation write`)
    is(sent[0].body.conversation, CONV, `${what}: naming the Conversation`)
    no('from' in sent[0].body, `${what}: with no route of the client's choosing`)
    left.length = 0
  }
  const seen = mount({ draft: { ...emptyDraft(), text: WORDS }, storage, binding,
    confirm: async () => binding.saw(BRAIN_B) })
  R.act(() => {})
  refuseWith = { status: 422, body: { error: 'send managed Magnet messages through /fluid/api/requests',
    code: 'managed-request-door', refused: true } }
  const refused = await pressPost(seen)
  R.act(() => {})
  no(refused.sent, 'a managed-door refusal is a refusal')
  is(refused.why, MANAGED_POST, "said in the composer's own words")
  no(/\/(fluid|api)\//.test(refused.why), 'which name no route')
  refuseWith = { status: 422, body: { error: 'Choose an agent participant before asking.', refused: true } }
  const other = await pressPost(seen)
  R.act(() => {})
  is(other.why, 'Choose an agent participant before asking.', "any other refusal keeps the server's words")
  refuseWith = null
  left.length = 0
}

R.unmount()
console.log(`permission send, captured: ${checks} checks ok`)
