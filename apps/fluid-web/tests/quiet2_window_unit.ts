/* THE CONVERSATION WINDOW, CLIENT SIDE (M5, docs/rust/M5-conversation-window.md).
 *
 * A conversation opens from a bounded window: the latest 20 drawn top-level
 * posts and the first replies of each, folded roots as stubs, the rest of
 * what a post shows read afterwards. These are the decisions that make it,
 * without React or a browser:
 *
 *   - a window answer held in the store and as the flow (`flowOfWindow`);
 *   - an answer with no `window` key read exactly as before (`answerOf`);
 *   - folded stubs: counted by the fold, never taking a whole post's place;
 *   - a root's reply page: "N more replies", exact, and the next page read;
 *   - earlier pages put ahead in order, and a reread of the newest window
 *     never dropping them (`withEarlier`, `keepingEarlier`);
 *   - the secondary read laid over a light post (`mergeSecondary`), read from the
 *     conversation's secondary form where it answers and Python's Turn read of
 *     just those keys for the rest (`readSecondary`);
 *   - what the requests ask for, so the legacy answer is the one asked before;
 *   - scrolling up asking for earlier posts, and the reader's place kept. */
import assert from 'node:assert/strict'
import {
  answerOf, childrenOf, flowOfWindow, isWindowed, keepingEarlier, mergeSecondary, postOf, readEarlier, readFlow,
  readMoreReplies, readStubs, readThread, replyPageOf, threadSize, wantSecondary, withEarlier,
  type FlowRead, type LightView, type WindowAnswer,
} from '../src/quiet2/real'
import { correction, settlingAnchor, wantsEarlier } from '../src/quiet2/earlier'
import type { Turn } from '../src/api'

let checks = 0
const ok = async (what: string, fn: () => void | Promise<void>) => {
  try { await fn() } catch (e) { console.error('FAILED: ' + what); throw e }
  checks++
}

/* -- fixtures --------------------------------------------------------------- */

const light = (id: string, number: number, o: Partial<LightView> = {}): LightView => ({
  id, number, parts: [{ type: 'text', text: `words of ${id}` }], author: 'ent-p', author_alias: 'Owner', written_by: null,
  at: 1_800_000_000 + number, topics: [], answering: null, replies: [], agent_work: null, revision: null, deleted: null,
  root: id, answering_number: null, parent_in_scope: null, thread_replies: 0, thread_repliers: [],
  ...o,
} as unknown as LightView)

const answer = (c: string, o: Omit<Partial<WindowAnswer>, 'window'> & { window?: Partial<WindowAnswer['window']> } = {}): WindowAnswer => ({
  id: c, name: 'A conversation', about: '', participants: [{ participant: 'ent-p', alias: 'Owner' }], topics: [],
  turns: [], folded: [], pending: [],
  ...o,
  window: { mode: 'recent', size: 20, replies: 20, first: null, last: null, older: 0, newer: 0, turns_total: 0, ...(o.window ?? {}) },
})

/* A mocked server: each GET answered by the first rule whose test matches. */
type Rule = { test: (url: string) => boolean; body: (url: string) => unknown }
let rules: Rule[] = []
const asked: string[] = []
globalThis.fetch = (async (input: RequestInfo | URL) => {
  const url = String(input)
  asked.push(url)
  const r = rules.find((x) => x.test(url))
  if (!r) return { ok: false, status: 404, statusText: 'Not Found', json: async () => ({}) } as Response
  const body = r.body(url)
  return { ok: true, status: 200, statusText: 'OK', json: async () => body } as Response
}) as typeof fetch
const tick = (ms = 120) => new Promise((r) => setTimeout(r, ms))
/** The ids a `?ids=` URL names. */
const idsOf = (url: string) => (new URL(url, 'http://x').searchParams.get('ids') ?? '').split(',').filter(Boolean)

/* -- a window answer, held -------------------------------------------------- */

const C = 'ent-conv-a'
await ok('A WINDOW ANSWER IS THE FLOW: roots in order with the folded stubs between them, '
  + 'replies under their roots, the counts the window states', async () => {
  const w = answer(C, {
    window: { first: 101, last: 104, older: 100, turns_total: 140 },
    turns: [
      light('t101', 101, { replies: ['t102'], thread_replies: 1, reply_page: { shown: 1, more: 0 } }),
      light('t102', 102, { answering: 't101', root: 't101', answering_number: 101 }),
      light('t104', 104, { replies: ['t105'], thread_replies: 3, reply_page: { shown: 1, more: 2 } }),
      light('t105', 105, { answering: 't104', root: 't104', answering_number: 104 }),
    ],
    folded: [{ id: 't103', number: 103, at: 1_800_000_103, author: 'ent-b', author_alias: 'Builder',
      agent_work: { kind: 'brief', why: 'brief to @Builder', to: null, to_name: null }, thread_replies: 4 }],
  })
  const f = await flowOfWindow(w, C)
  assert.deepEqual(f.top, ['t101', 't103', 't104'])
  assert.equal(f.windowed, true)
  assert.equal(f.total, 140)
  assert.equal(f.older, 100)
  assert.equal(f.first, 101)
  assert.equal(isWindowed(C), true)
  assert.deepEqual(childrenOf('t101').map((p) => p.id), ['t102'])
  assert.equal(postOf('t102')!.replyTo, 't101')
  assert.equal(postOf('t101')!.blocks.length > 0, true)
})

await ok('A FOLDED STUB is a post the fold counts (agent work, its replies counted), with no words', () => {
  const s = postOf('t103')!
  assert.equal(s.stub, true)
  assert.equal(s.agentWork?.kind, 'brief')
  assert.equal(s.by.name, 'Builder')
  assert.equal(s.blocks.length, 0)
  assert.equal(threadSize('t103'), 4)
})

await ok('A ROOT\'S REPLY PAGE says exactly how many replies are not read yet', () => {
  assert.deepEqual(replyPageOf('t104'), { shown: 1, more: 2 })
  assert.deepEqual(replyPageOf('t101'), { shown: 1, more: 0 })
  assert.equal(threadSize('t104'), 3)
})

await ok('A LIGHT VIEW SEEDS NO STATUS: it carries no addressees, so it says nothing about them', () => {
  assert.equal(postOf('t101')!.status, undefined)
})

/* -- folded stubs never replace whole posts --------------------------------- */

await ok('A STUB NEVER TAKES A WHOLE POST\'S PLACE: a later window naming a post folded that is '
  + 'held whole leaves it whole', async () => {
  rules = [{ test: (u) => u.includes('window=ids'), body: () => answer(C, { window: { mode: 'ids' },
    turns: [light('t103', 103, { author: 'ent-b', author_alias: 'Builder', agent_work: { kind: 'brief', why: 'brief to @Builder', to: null, to_name: null } as never, thread_replies: 4 })] }) }]
  await readStubs(C, ['t103'])
  assert.ok(asked.some((u) => u.includes('window=ids&ids=t103')), asked.join('\n'))
  assert.equal(postOf('t103')!.stub, undefined)
  assert.ok(postOf('t103')!.blocks.length > 0)
  await flowOfWindow(answer(C, { window: { first: 101, older: 100, turns_total: 140 },
    folded: [{ id: 't103', number: 103, at: 1, author: 'ent-b', author_alias: 'Builder', agent_work: { kind: 'brief', why: 'x', to: null, to_name: null }, thread_replies: 4 }] }), C)
  assert.equal(postOf('t103')!.stub, undefined)
})

await ok('STUBS ARE READ 64 A READ', async () => {
  asked.length = 0
  const many = Array.from({ length: 70 }, (_, i) => ({ id: `s${i}`, number: 1000 + i, at: 1, author: 'ent-b', author_alias: 'Builder',
    agent_work: { kind: 'brief' as const, why: 'x', to: null, to_name: null }, thread_replies: 0 }))
  await flowOfWindow(answer('ent-conv-s', { folded: many }), 'ent-conv-s')
  rules = [{ test: (u) => u.includes('window=ids'), body: (u) => {
    const ids = decodeURIComponent(/ids=([^&]*)/.exec(u)![1]).split(',')
    return answer('ent-conv-s', { window: { mode: 'ids' }, turns: ids.map((id) => light(id, 1000 + Number(id.slice(1)))) })
  } }]
  await readStubs('ent-conv-s', many.map((s) => s.id))
  const reads = asked.filter((u) => u.includes('window=ids'))
  assert.equal(reads.length, 2)
  assert.equal(decodeURIComponent(/ids=([^&]*)/.exec(reads[0])![1]).split(',').length, 64)
  assert.ok(many.every((s) => !postOf(s.id)!.stub))
})

/* -- pending ------------------------------------------------------------------ */

await ok('A PENDING POST is read whole and placed: a root in order, a reply under its held parent', async () => {
  const full = (id: string, number: number, answering: string | null) =>
    ({ ...light(id, number, { answering }), root: undefined, addressees: [], expectations: [] }) as unknown as Turn
  const f = await flowOfWindow(answer('ent-conv-p', {
    turns: [light('p1', 1, { replies: ['p2'] }), light('p3', 3)],
    pending: ['p2', 'p4'],
  }), 'ent-conv-p', async (ids) => ids.map((id) => id === 'p2' ? full('p2', 2, 'p1') : full('p4', 4, null)))
  assert.deepEqual(f.top, ['p1', 'p3', 'p4'])
  assert.equal(postOf('p2')!.root, 'p1')
  assert.deepEqual(childrenOf('p1').map((p) => p.id), ['p2'])
})

/* -- the legacy answer ------------------------------------------------------- */

await ok('AN ANSWER WITH NO WINDOW (the server forwarded to its legacy read) is read as before', async () => {
  const L = 'ent-conv-legacy'
  const legacy = {
    id: L, name: 'Legacy', about: '', participants: [{ participant: 'ent-p', alias: 'Owner' }], topics: [],
    turns: [
      { ...light('l1', 1, { replies: ['l2'] }), addressees: [], expectations: [] },
      { ...light('l2', 2, { answering: 'l1', root: 'l1' }), addressees: [], expectations: [] },
      { ...light('l3', 3), addressees: [], expectations: [] },
    ],
    turns_total: 3, batch: { units_total: 2, older: 7, first: 1 },
  }
  const f = await answerOf(legacy, L)
  assert.equal(f.windowed, false)
  assert.equal(isWindowed(L), false)
  assert.deepEqual(f.top, ['l1', 'l3'])
  assert.equal(f.older, 7)
  assert.equal(f.units, 2)
})

await ok('A CONVERSATION ONCE WINDOWED AND THEN ANSWERED LEGACY is no longer read by window', async () => {
  const X = 'ent-conv-x'
  await answerOf(answer(X), X)
  assert.equal(isWindowed(X), true)
  await answerOf({ id: X, name: 'x', participants: [], topics: [], turns: [], turns_total: 0 }, X)
  assert.equal(isWindowed(X), false)
})

/* -- what is asked ----------------------------------------------------------- */

await ok('THE FIRST READ asks the window and the legacy batch it falls back to; earlier asks before '
  + 'the first; around asks around; a topic asks the window of its posts, flat, beside its legacy batch', async () => {
  rules = [{ test: (u) => u.startsWith('/api/conversations/'), body: () => answer('ent-q') }]
  asked.length = 0
  await readFlow('ent-q')
  await readEarlier('ent-q', 57)
  await readFlow('ent-q', 88)
  await readFlow('ent-q', undefined, 'ent-topic')
  await readEarlier('ent-q', 57, 'ent-topic')
  assert.equal(asked[0], '/api/conversations/ent-q?window=20&replies=20&batch=30')
  assert.equal(asked[1], '/api/conversations/ent-q?window=20&replies=20&batch=30&before=57')
  assert.equal(asked[2], '/api/conversations/ent-q?window=6&replies=20&batch=6&around=88')
  assert.equal(asked[3], '/api/conversations/ent-q?window=20&replies=0&batch=30&topic=ent-topic')
  assert.equal(asked[4], '/api/conversations/ent-q?window=20&replies=0&batch=30&before=57&topic=ent-topic')
  assert.ok(asked.every((u) => !u.includes('batch=all')))
})

await ok('A TOPIC IN FORCE, WINDOWED: its posts flat, a filed reply standing where its thread is not held, '
  + 'and its count and older posts counted in the topic posts', async () => {
  const T = 'ent-conv-topic'
  rules = [{
    test: (u) => u.startsWith(`/api/conversations/${T}?`) && u.includes('topic=ent-t'),
    body: () => answer(T, {
      topics: [{ id: 'ent-t', name: 'Plans', about: '', turns: 6 }],
      turns: [
        light('t3', 3, { answering: 't1', root: 't1', parent_in_scope: false, topics: ['ent-t'] }),
        light('t5', 5, { topics: ['ent-t'] }),
        light('t6', 6, { answering: 't5', root: 't5', parent_in_scope: true, topics: ['ent-t'] }),
      ],
      folded: [{ id: 't7', number: 7, at: 1_800_000_007, author: 'ent-a', author_alias: 'Agent',
        agent_work: { kind: 'follow-up', why: 'follow-up', to: null, to_name: null }, thread_replies: 0 }],
      window: { first: 3, last: 7, older: 2, newer: 0, turns_total: 40, topic: 'ent-t', unit: 'turn', units_total: 6 },
    }),
  }]
  const f = await readFlow(T, undefined, 'ent-t')
  assert.equal(f.windowed, true)
  assert.deepEqual(f.top, ['t3', 't5', 't7'])
  assert.equal(f.units, 6)
  assert.equal(f.older, 2)
  assert.equal(f.first, 3)
  assert.deepEqual(postOf('t3')!.topics, ['Plans'])
})

await ok('A TOPIC READ ANSWERED LEGACY (the front forwarded it) is read as its batch, as before', async () => {
  const T = 'ent-conv-topic-legacy'
  rules = [{
    test: (u) => u.startsWith(`/api/conversations/${T}?`),
    body: () => ({
      id: T, name: 'Legacy topic', about: '', participants: [], topics: [{ id: 'ent-t', name: 'Plans', about: '', turns: 2 }],
      turns: [{ ...light('u1', 4, { topics: ['ent-t'] }), addressees: [], expectations: [] }],
      turns_total: 9, batch: { unit: 'turn', units_total: 2, older: 1, first: 4 },
    }),
  }]
  const f = await readEarlier(T, 9, 'ent-t')
  assert.equal(f.windowed, false)
  assert.equal(isWindowed(T), false)
  assert.deepEqual(f.top, ['u1'])
  assert.equal(f.units, 2)
  assert.equal(f.older, 1)
})

/* -- "N more replies" ------------------------------------------------------- */

await ok('"N MORE REPLIES" READS THE NEXT PAGE from where the shown ones end, and the count after '
  + 'it is the server\'s, exact', async () => {
  asked.length = 0
  rules = [{ test: (u) => u.includes('window=thread'), body: () => answer(C, { window: { mode: 'thread', more: 0 },
    turns: [light('t106', 106, { answering: 't104', root: 't104' }), light('t107', 107, { answering: 't105', root: 't104' })] }) }]
  postOf('t104')!.replyIds!.push('t106')
  await readMoreReplies(C, 't104')
  assert.ok(asked[0].includes('window=thread&root=t104&skip=1&replies=64'), asked[0])
  assert.deepEqual(replyPageOf('t104'), { shown: 3, more: 0 })
  assert.ok(postOf('t106') && postOf('t107'))
})

await ok('A THREAD READ TO ONE POST pages until that post is held, and no further', async () => {
  asked.length = 0
  const T = 'ent-conv-t'
  await flowOfWindow(answer(T, { turns: [light('r', 1, { thread_replies: 150, reply_page: { shown: 0, more: 150 } })] }), T)
  rules = [{ test: (u) => u.includes('window=thread'), body: (u) => {
    const skip = Number(/skip=(\d+)/.exec(u)![1]), size = Number(/replies=(\d+)/.exec(u)![1])
    const turns = Array.from({ length: Math.min(size, 150 - skip) }, (_, i) => light(`r${skip + i}`, 2 + skip + i, { answering: 'r', root: 'r' }))
    return answer(T, { window: { mode: 'thread', more: Math.max(0, 150 - skip - turns.length) }, turns: skip === 0 ? [light('r', 1, { thread_replies: 150 }), ...turns] : turns })
  } }]
  await readThread(T, 'r', { to: 'r100' })
  assert.equal(asked.length, 2, asked.join('\n'))
  assert.ok(postOf('r100'))
  assert.deepEqual(replyPageOf('r'), { shown: 128, more: 22 })
})

await ok('A THREAD READ THE SERVER DECLINES falls back to the thread route', async () => {
  asked.length = 0
  rules = [
    { test: (u) => u.includes('window=thread'), body: () => ({ id: C, name: 'x', participants: [], topics: [], turns: [], turns_total: 0 }) },
    { test: (u) => u.includes('/thread/t101'), body: () => ({ conversation: C, root: 't101', turn: { ...light('t101', 101), addressees: [], expectations: [] }, replies_total: 0, replies: [] }) },
  ]
  await readThread(C, 't101')
  assert.ok(asked[1].endsWith('/thread/t101'), asked.join('\n'))
})

/* -- earlier pages and the pulse --------------------------------------------- */

const flow = (top: string[], o: Partial<FlowRead> = {}): FlowRead => ({
  name: 'n', total: 100, top, topics: [], participants: [], units: null, topic: null, conversation: C, older: 0, first: null, windowed: true, ...o,
})

await ok('AN EARLIER PAGE GOES AHEAD, in order, each post once, with how much is older still', () => {
  const g = flow(['e5', 'e6'], { older: 40, first: 50 })
  const got = withEarlier(g, { top: ['e3', 'e4', 'e5'], older: 20, first: 30, participants: [] }, () => undefined)
  assert.deepEqual(got.top, ['e3', 'e4', 'e5', 'e6'])
  assert.equal(got.older, 20)
  assert.equal(got.first, 30)
})

await ok('THE PULSE REREADS THE NEWEST WINDOW AND NEVER DROPS EARLIER PAGES: what is shown ahead of '
  + 'it is kept, and how much is older still stays as the earliest read left it', () => {
  const shown = flow(['e1', 'e2', 'e3', 'e4'], { older: 0, first: 1 })
  const got = flow(['e3', 'e4', 'e5'], { older: 30, first: 3 })
  const merged = keepingEarlier(shown, got, () => undefined)
  assert.deepEqual(merged.top, ['e1', 'e2', 'e3', 'e4', 'e5'])
  assert.equal(merged.first, 1)
  assert.equal(merged.older, 0)
})

/* -- secondary ---------------------------------------------------------------- */

await ok('THE SECONDARY READ IS LAID OVER THE LIGHT POST: its status and what its run returned '
  + 'arrive, its words and place stay', () => {
  const full = { ...light('t101', 101), root: undefined, thread_replies: undefined,
    addressees: [{ participant: 'ent-b', alias: 'Builder' }], expectations: [] } as unknown as Turn
  const p = mergeSecondary(full)!
  assert.ok(p.status?.addressees.length === 1)
  assert.equal(p.root, 't101')
  assert.equal(p.threadCount, 1)
  assert.equal(p.replyTo, undefined)
})

await ok('SECONDARY READS ARE BATCHED 64 A READ, ONE AT A TIME, and a post read is not read again', async () => {
  const S = 'ent-conv-sec'
  const ids = Array.from({ length: 70 }, (_, i) => `q${i}`)
  await flowOfWindow(answer(S, { turns: ids.map((id, i) => light(id, i + 1)) }), S)
  asked.length = 0
  rules = [{ test: (u) => u.startsWith('/api/turns?ids='), body: (u) => ({
    turns: idsOf(u).map((id) => ({ id, turn: { ...light(id, 1), addressees: [{ participant: 'ent-b', alias: 'B' }], expectations: [] } })),
  }) }]
  wantSecondary(ids)
  await tick(400)
  const reads = asked.filter((u) => u.startsWith('/api/turns'))
  assert.equal(reads.length, 2, reads.join('\n'))
  assert.ok(ids.every((id) => postOf(id)!.status?.addressees.length === 1))
  wantSecondary(ids)
  await tick(200)
  assert.equal(asked.filter((u) => u.startsWith('/api/turns')).length, 2)
  /* a later window of the same posts keeps what the secondary read said */
  await flowOfWindow(answer(S, { turns: ids.slice(0, 3).map((id, i) => light(id, i + 1)) }), S)
  assert.equal(postOf('q0')!.status?.addressees.length, 1)
})

await ok('THE SECONDARY READ IS THE CONVERSATION’S WHERE IT ANSWERS: what it names pending, or leaves out, '
  + 'is read from Python’s Turn read of just those keys', async () => {
  const S = 'ent-conv-sec2'
  const ids = ['s1', 's2', 's3', 's4']
  await flowOfWindow(answer(S, { turns: ids.map((id, i) => light(id, i + 1)) }), S)
  asked.length = 0
  const row = (id: string, who: string) => ({ id, addressees: [{ participant: who, alias: who }], expectations: [],
    returned_with: [{ ref: 'adm-1', state: 'held', name: 'out.txt', url: '/api/artifacts/adm-1', claimed_media_type: 'text/plain' }] })
  rules = [
    { test: (u) => u.startsWith(`/api/conversations/${S}?window=secondary`),
      body: () => ({ id: S, secondary: [row('s1', 'ent-r'), row('s3', 'ent-r'), row('elsewhere', 'ent-r')], pending: ['s2'] }) },
    { test: (u) => u.startsWith('/api/turns?ids='), body: (u) => ({ turns: idsOf(u).map((id) => ({ id, turn: row(id, 'ent-py') })) }) },
  ]
  wantSecondary(ids)
  await tick(300)
  const conv = asked.filter((u) => u.startsWith('/api/conversations/'))
  assert.equal(conv.length, 1)
  assert.match(conv[0], /window=secondary&ids=s1,s2,s3,s4&fields=name$/)
  const turns = asked.filter((u) => u.startsWith('/api/turns'))
  assert.equal(turns.length, 1)
  assert.deepEqual(idsOf(turns[0]), ['s2', 's4'])
  assert.match(turns[0], /&fields=addressees,expectations,returned_with$/)
  assert.equal(postOf('s1')!.status?.addressees[0].participant, 'ent-r')
  assert.equal(postOf('s2')!.status?.addressees[0].participant, 'ent-py')
  assert.equal(postOf('s4')!.status?.addressees[0].participant, 'ent-py')
  assert.equal(postOf('s1')!.attachments?.[0]?.name, 'out.txt', 'what its run returned is drawn')
})

await ok('A SECONDARY READ THE FRONT FORWARDS (Python answers `fields=name`) is read from the Turn read whole', async () => {
  const S = 'ent-conv-sec3'
  const ids = ['f1', 'f2']
  await flowOfWindow(answer(S, { turns: ids.map((id, i) => light(id, i + 1)) }), S)
  asked.length = 0
  rules = [
    { test: (u) => u.startsWith(`/api/conversations/${S}?`), body: () => ({ name: 'A conversation' }) },
    { test: (u) => u.startsWith('/api/turns?ids='), body: (u) => ({ turns: idsOf(u).map((id) => ({ id, turn: {
      ...light(id, 1), addressees: [{ participant: 'ent-b', alias: 'B' }], expectations: [], inspector: { operational: [] } } })) }) },
  ]
  wantSecondary(ids)
  await tick(300)
  assert.deepEqual(idsOf(asked.filter((u) => u.startsWith('/api/turns'))[0]), ['f1', 'f2'])
  assert.ok(ids.every((id) => postOf(id)!.status?.addressees.length === 1))
})

/* -- scrolling up -------------------------------------------------------------- */

await ok('ONLY AN UPWARD MOVE NEAR THE TOP ASKS FOR EARLIER POSTS', () => {
  assert.equal(wantsEarlier(true, 100, 80), true)       // the top is showing
  assert.equal(wantsEarlier(true, -300, 80), true)      // within reach above
  assert.equal(wantsEarlier(true, -2000, 80), false)    // far above
  assert.equal(wantsEarlier(false, 100, 80), false)     // moving down, or opening at the top
})

await ok('THE READER\'S PLACE IS KEPT EXACTLY: the post they were on moves back to where it was', () => {
  assert.equal(correction({ id: 'x', offset: 40 }, { offset: 1240, height: 9000 }), 1200)
  assert.equal(correction({ id: 'x', offset: 40 }, { offset: 40, height: 9000 }), 0)
  assert.equal(correction({ height: 3000 }, { height: 4200 }), 1200)
})

await ok('THE READER\'S PLACE STAYS HELD while inserted posts settle, and the quiet bound restarts on every change', () => {
  let puts = 0, settles = 0, next = 1
  const pending = new Map<number, () => void>()
  const cancelled = new Set<number>()
  const keep = settlingAnchor(
    () => { puts++ }, () => { settles++ }, 750,
    ((fn: () => void) => { const id = next++; pending.set(id, fn); return id }) as typeof setTimeout,
    ((id: ReturnType<typeof setTimeout>) => { cancelled.add(id as unknown as number) }) as typeof clearTimeout,
  )
  keep.changed()
  keep.changed()
  assert.equal(puts, 2, 'each async layout change restores the recorded post')
  assert.ok(cancelled.has(1), 'the first quiet bound was replaced by the second')
  pending.get(1)!()
  assert.equal(settles, 0, 'a replaced quiet bound cannot release the anchor')
  pending.get(2)!()
  assert.equal(settles, 1, 'the anchor is released after the final quiet bound')
  keep.changed()
  assert.equal(puts, 2, 'a released keeper cannot move the reader later')
})

console.log(`quiet2 window: ${checks} checks passed`)
