/* Ops board definitions (Part A): built-ins, swimlanes from evidence only,
 * and local persistence that never throws and never loses the scope field
 * Part F builds on. Drives the shipped `src/ops/boards.ts`. */
import assert from 'node:assert/strict'
import test from 'node:test'

import {
  BOARDS_KEY, BUILT_IN_BOARDS, laneOf, lanesOf, loadBoards, newBoard,
  saveBoards, sanitizeBoard, UNASSIGNED_LANE, UNKNOWN_LANE,
  type BoardDef, type BoardStorage,
} from '../src/ops/boards'
import { SCHEMES } from '../src/ops/columns'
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

let n = 0
const item = (over: Partial<WorkItem> = {}): WorkItem => ({
  expectation: `opr-board${(n += 1).toString().padStart(7, '0')}`,
  title: 'A piece of work',
  group: 'in_flight',
  status_words: 'In flight',
  state: 'in_flight',
  state_source: 'recorded',
  objective_met: null,
  met_at: null,
  decisions_open: 0,
  executions: executions(),
  agents: ['@Builder', '@Reviewer'],
  origin: { turn: 'ent-turn00000001', number: 1, conversation: 'ent-conv00000001', conversation_name: 'Ops' },
  replies: null,
  last_activity_at: null,
  why_unknown: null,
  ...over,
})

test('three built-in boards, unique ids, each on a real scheme', () => {
  assert.equal(BUILT_IN_BOARDS.length, 3)
  assert.equal(new Set(BUILT_IN_BOARDS.map((b) => b.id)).size, 3)
  for (const b of BUILT_IN_BOARDS) {
    assert.ok(b.scheme in SCHEMES, `${b.id} names scheme ${b.scheme}`)
    assert.ok(b.builtIn)
  }
})

test('no storage, empty storage and corrupt storage all answer the built-ins', () => {
  assert.deepEqual(loadBoards(null), BUILT_IN_BOARDS)
  assert.deepEqual(loadBoards(memory()), BUILT_IN_BOARDS)
  assert.deepEqual(loadBoards(memory({ [BOARDS_KEY]: '{not json' })), BUILT_IN_BOARDS)
  assert.deepEqual(loadBoards(memory({ [BOARDS_KEY]: '"a string"' })), BUILT_IN_BOARDS)
})

test('a custom board round-trips, after the built-ins, with its scope intact for Part F', () => {
  const store = memory()
  const custom: BoardDef = {
    id: 'custom-1', name: 'Magnet work', scheme: 'wait', lane: 'owner',
    scope: { conversations: ['ent-conv00000001', 'ent-conv00000002'] },
  }
  saveBoards([...BUILT_IN_BOARDS, custom], store)
  const loaded = loadBoards(store)
  assert.equal(loaded.length, 4)
  assert.deepEqual(loaded.slice(0, 3).map((b) => b.id), BUILT_IN_BOARDS.map((b) => b.id))
  const back = loaded[3]
  assert.equal(back.id, 'custom-1')
  assert.equal(back.builtIn, false)
  assert.deepEqual(back.scope, { conversations: ['ent-conv00000001', 'ent-conv00000002'] })
})

test('an overridden built-in keeps its place and stays built-in', () => {
  const store = memory()
  const over = BUILT_IN_BOARDS.map((b) => (b.id === 'sdlc' ? { ...b, lane: 'owner' as const } : b))
  saveBoards(over, store)
  const loaded = loadBoards(store)
  assert.equal(loaded[0].id, 'sdlc')
  assert.equal(loaded[0].lane, 'owner')
  assert.equal(loaded[0].builtIn, true)
  // Untouched built-ins were not stored at all.
  const stored = JSON.parse(store.map.get(BOARDS_KEY) ?? '[]') as unknown[]
  assert.equal(stored.length, 1)
})

test('sanitizeBoard repairs what it can and refuses what cannot name itself', () => {
  assert.equal(sanitizeBoard(null), null)
  assert.equal(sanitizeBoard('words'), null)
  assert.equal(sanitizeBoard({ name: 'no id' }), null)
  const repaired = sanitizeBoard({ id: 'x', scheme: 'no-such-scheme', lane: 'sideways' })
  assert.deepEqual(repaired, { id: 'x', name: 'x', scheme: 'general', lane: 'none', scope: null })
  // An empty scope list is no scope.
  assert.equal(sanitizeBoard({ id: 'y', scope: { conversations: [] } })?.scope, null)
  // Non-string entries are dropped, honest ones kept.
  assert.deepEqual(
    sanitizeBoard({ id: 'z', scope: { conversations: ['ent-a', 7, 'ent-b'] } })?.scope,
    { conversations: ['ent-a', 'ent-b'] },
  )
})

test('newBoard never reuses an id', () => {
  const first = newBoard(BUILT_IN_BOARDS, 'sdlc')
  const second = newBoard([...BUILT_IN_BOARDS, first], 'sdlc')
  assert.notEqual(first.id, second.id)
})

test('owner lanes come from the carrier; missing evidence is an explicit lane', () => {
  assert.equal(laneOf(item(), 'owner'), '@Builder')
  assert.equal(laneOf(item({ agents: [] }), 'owner'), UNASSIGNED_LANE)
  assert.equal(laneOf(item(), 'conversation'), 'Ops')
  const unnamed = item({
    origin: { turn: 'ent-t', number: null, conversation: 'ent-conv00000009', conversation_name: null },
  })
  assert.equal(laneOf(unnamed, 'conversation'), 'ent-conv00000009')
  assert.equal(laneOf(item(), 'none'), null)
})

test('lanesOf puts each item in exactly one lane; none is one unnamed lane', () => {
  const a = item({ agents: ['@A'] })
  const b = item({ agents: ['@B'] })
  const c = item({ agents: ['@A'] })
  const d = item({ agents: [] })
  const lanes = lanesOf([a, b, c, d], 'owner')
  assert.deepEqual(lanes.map((l) => l.name), ['@A', '@B', UNASSIGNED_LANE])
  assert.deepEqual(lanes.map((l) => l.items.length), [2, 1, 1])
  const flat = lanes.flatMap((l) => l.items)
  assert.equal(flat.length, 4)

  const none = lanesOf([a, b], 'none')
  assert.equal(none.length, 1)
  assert.equal(none[0].name, '')
  assert.equal(none[0].items.length, 2)
})

test('an item whose origin an older server omitted lands in a visible unknown lane', () => {
  const bare = { ...item(), origin: undefined } as unknown as WorkItem
  assert.equal(laneOf(bare, 'conversation'), UNKNOWN_LANE)
})
