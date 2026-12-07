/* Ops operational-relevance filter (owner feedback ent-93530d9fbc43 §4):
 * the preserved prototype's window, load-harness and test-marker behavior
 * (reference/antigravity @ 3155da1e: server.py iso_since/is_load_harness_item/
 * TEST_MARKERS_RE, app.js:829–830, boards.local.json defaults), reproduced
 * as a pure, counted, never-silent filter. Drives `src/ops/boards.ts`. */
import assert from 'node:assert/strict'
import test from 'node:test'

import {
  BOARDS_KEY, BUILT_IN_BOARDS, DEFAULT_RELEVANCE, filterByRelevance,
  isLoadHarness, isTestMarked, loadBoards, relevanceOf, relevanceWords,
  sanitizeBoard, saveBoards, WINDOW_KEYS, windowSince,
  type BoardDef, type BoardStorage,
} from '../src/ops/boards'
import type { ExecutionState, WorkItem } from '../src/work/contract'

const memory = (initial: Record<string, string> = {}): BoardStorage & { map: Map<string, string> } => {
  const map = new Map(Object.entries(initial))
  return {
    map,
    getItem: (k) => map.get(k) ?? null,
    setItem: (k, v) => { map.set(k, v) },
  }
}

const executions = (over: Partial<Record<ExecutionState | 'total', number>> = {}) => ({
  finished: 0, failed: 0, running: 0, not_started: 0, unknown: 0, total: 0, ...over,
})

const NOW = Date.parse('2026-12-07T06:00:00Z')
const hoursAgo = (h: number): string => new Date(NOW - h * 3_600_000).toISOString()

let n = 0
const item = (over: Partial<WorkItem> = {}, conversationName: string | null = 'Ops'): WorkItem => ({
  expectation: `opr-rel${(n += 1).toString().padStart(7, '0')}`,
  title: 'A piece of work',
  group: 'in_flight',
  status_words: 'In flight',
  state: 'in_flight',
  state_source: 'recorded',
  objective_met: null,
  met_at: null,
  decisions_open: 0,
  executions: executions(),
  agents: ['@Builder'],
  origin: { turn: 'ent-turn0000001', number: 1, conversation: 'ent-conv0000001', conversation_name: conversationName },
  replies: null,
  last_activity_at: hoursAgo(1),
  why_unknown: null,
  ...over,
})

test('defaults are the prototype’s saved-board defaults: 48h, load-harness hidden, test-marked shown', () => {
  assert.deepEqual(DEFAULT_RELEVANCE, { window: '48h', hideLoadHarness: true, hideTestMarked: false })
  assert.deepEqual(relevanceOf({}), DEFAULT_RELEVANCE)
  assert.deepEqual(
    relevanceOf({ window: 'all', hideLoadHarness: false, hideTestMarked: true }),
    { window: 'all', hideLoadHarness: false, hideTestMarked: true },
  )
  // Every built-in means the defaults (no stored fields).
  for (const b of BUILT_IN_BOARDS) assert.deepEqual(relevanceOf(b), DEFAULT_RELEVANCE)
})

test('windowSince: the prototype’s iso_since hours, and null for all time', () => {
  assert.equal(windowSince('48h', NOW), new Date(NOW - 48 * 3_600_000).toISOString())
  assert.equal(windowSince('24h', NOW), new Date(NOW - 24 * 3_600_000).toISOString())
  assert.equal(windowSince('7d', NOW), new Date(NOW - 168 * 3_600_000).toISOString())
  assert.equal(windowSince('14d', NOW), new Date(NOW - 336 * 3_600_000).toISOString())
  assert.equal(windowSince('30d', NOW), new Date(NOW - 720 * 3_600_000).toISOString())
  assert.equal(windowSince('all', NOW), null)
  assert.deepEqual(WINDOW_KEYS, ['24h', '48h', '7d', '14d', '30d', 'all'])
})

test('load-harness detection: the prototype’s is_load_harness_item rules, nothing wider', () => {
  assert.ok(isLoadHarness(item({}, 'Load Harness LH202611 run 3')))
  assert.ok(isLoadHarness(item({}, 'R11: load harness lh202612')))
  assert.ok(isLoadHarness(item({ title: 'Probe [R11 load burst]' }, 'Ops')))
  assert.ok(!isLoadHarness(item({}, 'Operations Workspace')))
  // "load harness" mid-name without the lh form is NOT the lh rule (markers
  // still catch it as test-marked below).
  assert.ok(!isLoadHarness(item({}, 'About the load harness design')))
})

test('test markers: explicit wording only, load-harness items are test-marked too', () => {
  assert.ok(isTestMarked(item({ title: 'Disposable check of the gate' })))
  assert.ok(isTestMarked(item({}, 'NativeCoord E2E sweep')))
  assert.ok(isTestMarked(item({ title: 'boundary probe for dispatch' })))
  assert.ok(isTestMarked(item({ title: 'run lh2026120601' })))
  assert.ok(isTestMarked(item({}, 'About the load harness design')))
  assert.ok(isTestMarked(item({}, 'Load Harness LH202611 run 3'))) // lh implies test-marked
  assert.ok(!isTestMarked(item({ title: 'Correct the e2etc module' }))) // \be2e\b needs the boundary
  assert.ok(!isTestMarked(item({ title: 'Ship the release' }, 'Operations Workspace')))
})

test('filterByRelevance: each exclusion counted once by its reason; references and order kept', () => {
  const fresh = item({ title: 'Fresh operational work' })
  const old = item({ title: 'Old operational work', last_activity_at: hoursAgo(72) })
  const lhOld = item({ title: 'lh run', last_activity_at: hoursAgo(72) }, 'Load Harness LH202611')
  const tmFresh = item({ title: 'disposable sweep' })
  const rel = filterByRelevance([fresh, old, lhOld, tmFresh],
    { window: '48h', hideLoadHarness: true, hideTestMarked: true }, NOW)
  // lhOld is BOTH load-harness and outside the window: counted once, as load-harness.
  assert.deepEqual(rel.excluded, { loadHarness: 1, testMarked: 1, outsideWindow: 1, total: 3 })
  assert.deepEqual(rel.present, { loadHarness: 1, testMarked: 2 })
  assert.equal(rel.unknownAge, 0)
  assert.deepEqual(rel.items, [fresh])
  assert.equal(rel.items[0], fresh) // same reference, never a copy
  assert.equal(rel.items.length + rel.excluded.total, 4)
})

test('the window takes nothing without evidence: unknown age is kept and counted', () => {
  const unknown = item({ title: 'No recorded activity time', last_activity_at: null })
  const unreadable = item({ title: 'Unreadable time', last_activity_at: 'not-a-moment' })
  const rel = filterByRelevance([unknown, unreadable], DEFAULT_RELEVANCE, NOW)
  assert.deepEqual(rel.items, [unknown, unreadable])
  assert.equal(rel.unknownAge, 2)
  assert.equal(rel.excluded.total, 0)
})

test('the window never takes work that needs you or is moving (the server’s active_since rule)', () => {
  const oldDecision = item({ title: 'Old decision', group: 'needs_you', decisions_open: 1, last_activity_at: hoursAgo(120) })
  const oldOwed = item({ title: 'Owed answer, group says in_flight', decisions_open: 2, last_activity_at: hoursAgo(120) })
  const oldRunning = item({ title: 'Long run', executions: executions({ running: 1, total: 1 }), last_activity_at: hoursAgo(120) })
  const oldQuiet = item({ title: 'Quiet', last_activity_at: hoursAgo(120) })
  const rel = filterByRelevance([oldDecision, oldOwed, oldRunning, oldQuiet], DEFAULT_RELEVANCE, NOW)
  assert.deepEqual(rel.items, [oldDecision, oldOwed, oldRunning])
  assert.deepEqual(rel.excluded, { loadHarness: 0, testMarked: 0, outsideWindow: 1, total: 1 })
  // Hiding by marker stays explicit and counted even for work that needs you:
  // the control's label and the disclosure line carry the count.
  const lhNeedsYou = item({ title: 'lh decision', group: 'needs_you', decisions_open: 1 }, 'Load Harness LH202611')
  const hidden = filterByRelevance([lhNeedsYou], DEFAULT_RELEVANCE, NOW)
  assert.deepEqual(hidden.items, [])
  assert.equal(hidden.excluded.loadHarness, 1)
})

test('explicit controls undo every exclusion: all time + both toggles off shows everything', () => {
  const items = [
    item({ last_activity_at: hoursAgo(10_000) }),
    item({}, 'Load Harness LH202611'),
    item({ title: 'disposable sweep' }),
    item({ last_activity_at: null }),
  ]
  const rel = filterByRelevance(items, { window: 'all', hideLoadHarness: false, hideTestMarked: false }, NOW)
  assert.deepEqual(rel.items, items)
  assert.equal(rel.excluded.total, 0)
  // The "(N)" labels still say what is present even while nothing is hidden.
  assert.deepEqual(rel.present, { loadHarness: 1, testMarked: 2 })
})

test('relevanceWords: says what was filtered and what is of unknown age; silent only when there is nothing to say', () => {
  const lh = item({}, 'Load Harness LH202611')
  const old = item({ last_activity_at: hoursAgo(72) })
  const unknown = item({ last_activity_at: null })
  const words = relevanceWords(filterByRelevance([lh, old, unknown], DEFAULT_RELEVANCE, NOW), DEFAULT_RELEVANCE)
  assert.equal(words,
    'filtered here, still in the record: 1 load-harness · 1 with no recorded activity in 48h'
    + ' — widen the controls to see them · 1 of unknown age kept visible')
  const all: Parameters<typeof relevanceWords>[1] = { window: 'all', hideLoadHarness: false, hideTestMarked: false }
  assert.equal(relevanceWords(filterByRelevance([item()], all, NOW), all), null)
})

test('relevance fields persist per board and ill-typed storage falls back to the defaults', () => {
  const store = memory()
  const over: BoardDef[] = loadBoards(store).map((b) =>
    b.id === 'sdlc' ? { ...b, window: 'all' as const, hideLoadHarness: false } : b)
  saveBoards(over, store)
  const loaded = loadBoards(store)
  assert.deepEqual(relevanceOf(loaded[0]), { window: 'all', hideLoadHarness: false, hideTestMarked: false })
  // Only the changed built-in was stored.
  const stored = JSON.parse(store.map.get(BOARDS_KEY) ?? '[]') as unknown[]
  assert.equal(stored.length, 1)
  // Ill-typed fields are dropped, meaning the defaults — never a throw.
  const bad = sanitizeBoard({ id: 'x', window: '5000y', hideLoadHarness: 'yes', hideTestMarked: 1 })
  assert.ok(bad)
  assert.deepEqual(relevanceOf(bad), DEFAULT_RELEVANCE)
  const good = sanitizeBoard({ id: 'y', window: '7d', hideTestMarked: true })
  assert.ok(good)
  assert.deepEqual(relevanceOf(good), { window: '7d', hideLoadHarness: true, hideTestMarked: true })
})
