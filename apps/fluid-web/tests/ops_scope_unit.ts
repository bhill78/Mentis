/* Multi-conversation board scope (Part F): a pure filter over one existing
 * `/api/work` read's items, never a second source of truth and never a
 * fetch. Drives the shipped `src/ops/scope.ts`. */
import assert from 'node:assert/strict'
import test from 'node:test'

import { filterByScope } from '../src/ops/scope'
import type { ExecutionState, WorkItem, WorkOverview } from '../src/work/contract'

const executions = (over: Partial<Record<ExecutionState | 'total', number>> = {}) => ({
  finished: 0, failed: 0, running: 0, not_started: 0, unknown: 0, total: 0, ...over,
})

let n = 0
const item = (over: Partial<WorkItem> = {}): WorkItem => ({
  expectation: `opr-scope${(n += 1).toString().padStart(7, '0')}`,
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
  origin: { turn: 'ent-turn00000001', number: 1, conversation: 'ent-conv00000001', conversation_name: 'Ops' },
  replies: null,
  last_activity_at: null,
  why_unknown: null,
  ...over,
})

const noOmissions: WorkOverview['omitted'] = {
  needs_you: 0, in_flight: 0, completed: 0, returned: 0, unknown: 0,
}

test('no scope (whole Brain) answers every item unfiltered, same references', () => {
  const a = item()
  const b = item({ origin: { turn: 'ent-t2', number: 1, conversation: 'ent-conv00000002', conversation_name: null } })
  const r = filterByScope([a, b], null)
  assert.equal(r.scoped, false)
  assert.equal(r.items.length, 2)
  assert.equal(r.items[0], a)
  assert.equal(r.items[1], b)
  assert.deepEqual(r.matched, [])
  assert.deepEqual(r.unmatched, [])
  assert.equal(r.complete, true)

  const empty = filterByScope([a], { conversations: [] })
  assert.equal(empty.scoped, false)
  assert.equal(empty.items.length, 1)
})

test('a scope keeps only items from its conversations, in original order', () => {
  const a = item({ origin: { turn: 'ent-t1', number: 1, conversation: 'ent-conv00000001', conversation_name: 'A' } })
  const b = item({ origin: { turn: 'ent-t2', number: 1, conversation: 'ent-conv00000002', conversation_name: 'B' } })
  const c = item({ origin: { turn: 'ent-t3', number: 1, conversation: 'ent-conv00000003', conversation_name: 'C' } })
  const r = filterByScope([a, b, c], { conversations: ['ent-conv00000003', 'ent-conv00000001'] })
  assert.equal(r.scoped, true)
  assert.deepEqual(r.items, [a, c])
  assert.equal(r.items[0], a)
  assert.equal(r.items[1], c)
})

test('reusing the same scope across two boards never duplicates the underlying items', () => {
  const a = item()
  const b = item()
  const r1 = filterByScope([a, b], { conversations: ['ent-conv00000001'] })
  const r2 = filterByScope([a, b], { conversations: ['ent-conv00000001'] })
  assert.equal(r1.items.length, 2)
  assert.equal(r1.items[0], a)
  assert.equal(r2.items[0], a)
  // Not the same array instance, but the same underlying WorkItem objects —
  // no copy was made, so no duplicate record exists.
  assert.notEqual(r1.items, r2.items)
  assert.equal(r1.items[0] === r2.items[0], true)
})

test('a requested id with no matching item is reported unmatched, not silently dropped', () => {
  const a = item()
  const r = filterByScope([a], { conversations: ['ent-conv00000001', 'ent-conv-missing'] })
  assert.deepEqual(r.matched, ['ent-conv00000001'])
  assert.deepEqual(r.unmatched, ['ent-conv-missing'])
  assert.equal(r.complete, false)
  assert.equal(r.items.length, 1)
})

test('duplicate ids in the scope are de-duplicated in matched/unmatched', () => {
  const a = item()
  const r = filterByScope([a], { conversations: ['ent-conv00000001', 'ent-conv00000001', 'ent-conv-x'] })
  assert.deepEqual(r.matched, ['ent-conv00000001'])
  assert.deepEqual(r.unmatched, ['ent-conv-x'])
})

test('an item without a readable origin conversation is excluded from any named scope', () => {
  const bare = { ...item(), origin: undefined } as unknown as WorkItem
  const named = item({ origin: { turn: 'ent-t', number: 1, conversation: 'ent-conv00000001', conversation_name: null } })
  const r = filterByScope([bare, named], { conversations: ['ent-conv00000001'] })
  assert.deepEqual(r.items, [named])
  assert.deepEqual(r.matched, ['ent-conv00000001'])
})

test('a truncated source read (WorkOverview.omitted) is never reported complete', () => {
  const a = item()
  const truncated: WorkOverview['omitted'] = { ...noOmissions, in_flight: 3 }
  const scoped = filterByScope([a], { conversations: ['ent-conv00000001'] }, truncated)
  assert.equal(scoped.sourceOmitted, 3)
  assert.equal(scoped.complete, false)
  assert.deepEqual(scoped.unmatched, [])

  const whole = filterByScope([a], null, truncated)
  assert.equal(whole.sourceOmitted, 3)
  assert.equal(whole.complete, false)

  const clean = filterByScope([a], { conversations: ['ent-conv00000001'] }, noOmissions)
  assert.equal(clean.sourceOmitted, 0)
  assert.equal(clean.complete, true)
})
