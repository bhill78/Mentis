/* Operations Monitor wallboard (Part H), the pure half: wait-state buckets
 * are total and reuse Part A's assignment; the glanceable tiles say a number
 * only where a read evidences it ('—' and '?' otherwise, never an invented
 * zero); the decision split reuses Part C's triage; freshness is truthful;
 * and the preserved M/F key intent yields to fields, modifiers and anything
 * that already handled the key. Items are shaped exactly as /api/work and
 * /fluid/api/needs-you/items answer them (work/contract.ts, needsItems.ts). */
import assert from 'node:assert/strict'
import test from 'node:test'

import {
  freshnessWords, keyIntent, MONITOR_WAITS, monitorBuckets, monitorTiles,
  rowWords, splitNeeds, type KeyFacts,
} from '../src/ops/monitor-logic'
import type { NeedsItem, NeedsItems } from '../src/needsItems'
import type { ExecutionState, WorkItem, WorkOverview, WorkStage } from '../src/work/contract'

const ALL_STAGES: WorkStage[] = [
  'blocked', 'awaiting_owner', 'building', 'awaiting_review', 'parked',
  'ready_to_deploy', 'deployed', 'ended', 'not_started', 'unknown',
]

const executions = (over: Partial<Record<ExecutionState | 'total', number>> = {}) => ({
  finished: 0, failed: 0, running: 0, not_started: 0, unknown: 0, total: 0, ...over,
})

let n = 0
const item = (over: Partial<WorkItem> = {}): WorkItem => ({
  expectation: `opr-mon${(n += 1).toString().padStart(8, '0')}`,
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
  origin: { turn: 'ent-1', number: 1, conversation: 'ent-c', conversation_name: 'Ops' },
  replies: null,
  last_activity_at: null,
  why_unknown: null,
  stage: 'building',
  ...over,
})

const overview = (items: WorkItem[]): WorkOverview => ({
  viewer: 'ent-owner',
  counts: { needs_you: 0, in_flight: items.length, completed: 0, returned: 0, unknown: 0, all: items.length },
  items,
  omitted: { needs_you: 0, in_flight: 0, completed: 0, returned: 0, unknown: 0 },
  runtime_why_not: null,
})

const nitem = (kind: NeedsItem['kind'], asks: string[], key: string): NeedsItem => ({
  key, kind, expects: null, form: null, asks, question: 'Deploy?', questions: null,
  block: null, anchor: null, post: null, post_number: null, lead: null,
  conversation: null, conversation_name: null, asked_by: 'ent-b', asked_by_name: 'brian',
  because: null, at: null,
})

const queue = (items: NeedsItem[]): NeedsItems =>
  ({ items, counts: null, words: null, owner: null })

/* ------------------------------- buckets --------------------------------- */

test('every item lands in exactly one bucket, by Part A\'s own assignment', () => {
  const items = [
    ...ALL_STAGES.map((stage) => item({ stage })),
    item({ stage: undefined }),
    item({ stage: 'blocked', executions: executions({ running: 1, total: 1 }) }),
  ]
  const buckets = monitorBuckets(items)
  const flat = MONITOR_WAITS.flatMap((k) => buckets[k])
  assert.equal(flat.length, items.length)
  assert.equal(new Set(flat.map((i) => i.expectation)).size, items.length)
})

test('a recorded running execution is active, not waiting', () => {
  const running = item({ stage: 'blocked', executions: executions({ running: 2, total: 2 }) })
  const buckets = monitorBuckets([running])
  assert.equal(buckets.active[0], running)
  assert.equal(buckets.blocked.length, 0)
})

test('open decisions put un-staged work with the owner', () => {
  const owed = item({ stage: undefined, decisions_open: 1 })
  assert.equal(monitorBuckets([owed]).owner[0], owed)
})

/* -------------------------------- tiles ---------------------------------- */

test('before a first settled read every tile declines to claim a number', () => {
  const tiles = monitorTiles(null, monitorBuckets([]), splitNeeds(null, null))
  for (const t of tiles) assert.equal(t.value, t.id === 'decisions' ? '?' : '—')
  assert.match(tiles[0].sub, /No settled Work read yet/)
  assert.match(tiles[4].sub, /No successful queue read yet/)
})

test('with settled reads the tiles say the buckets\' and triage\'s own counts', () => {
  const items = [
    item({ stage: 'building', executions: executions({ running: 2, total: 2 }) }),
    item({ stage: 'not_started' }),
    item({ stage: 'awaiting_review' }),
    item({ stage: 'awaiting_review' }),
    item({ stage: 'blocked' }),
    item({ stage: 'awaiting_owner' }),
  ]
  const needs = splitNeeds(queue([nitem('decision', ['a'], 'k1'), nitem('input', ['b'], 'k2')]), null)
  const tiles = monitorTiles(overview(items), monitorBuckets(items), needs)
  assert.deepEqual(tiles.map((t) => [t.id, t.value]), [
    ['active', '1'], ['queued', '1'], ['review', '2'], ['blocked', '1'], ['decisions', '2'],
  ])
  assert.match(tiles[0].sub, /2 recorded running executions/)
  assert.match(tiles[4].sub, /0 parked · 1 work item waits on you/)
})

test('an unknown decision queue is a stated unknown, never zero', () => {
  const said = splitNeeds({ ...queue([]), unknown: true, why: 'nobody is looking' }, null)
  assert.equal(said.unknown, true)
  const tiles = monitorTiles(overview([]), monitorBuckets([]), said)
  assert.equal(tiles[4].value, '?')
  assert.match(tiles[4].sub, /nobody is looking/)
})

/* ------------------------------ needs split ------------------------------ */

test('the monitor parks exactly what Part C\'s triage parks', () => {
  const kept = { decisions: { a: { deferred: true }, b: { deferred: false } }, discussions: {} }
  const wholly = nitem('decision', ['a'], 'k1')
  const partly = nitem('decision', ['a', 'b'], 'k2')
  const split = splitNeeds(queue([wholly, partly]), kept)
  assert.deepEqual(split.parked.map((i) => i.key), ['k1'])
  assert.deepEqual(split.actionable.map((i) => i.key), ['k2'])
  assert.equal(splitNeeds(queue([wholly]), null).actionable.length, 1)
})

/* ------------------------------ freshness -------------------------------- */

test('freshness words are the read\'s own clock, and say when a newer read failed', () => {
  const now = 1_000_000_000
  assert.equal(freshnessWords('Work', null, false, now), 'Work: no successful read yet')
  assert.equal(freshnessWords('Work', now - 5_000, false, now), 'Work: as of 5s ago')
  assert.equal(freshnessWords('Work', now - 120_000, true, now), 'Work: as of 2m ago · a newer read failed')
})

/* ------------------------------- keyboard -------------------------------- */

test('M toggles and F fullscreens; fields, modifiers and handled keys keep their own', () => {
  const facts = (over: Partial<KeyFacts>): KeyFacts =>
    ({ key: 'm', ctrl: false, alt: false, meta: false, typing: false, prevented: false, ...over })
  assert.equal(keyIntent(facts({})), 'toggle')
  assert.equal(keyIntent(facts({ key: 'M' })), 'toggle')
  assert.equal(keyIntent(facts({ key: 'f' })), 'fullscreen')
  assert.equal(keyIntent(facts({ key: 'F' })), 'fullscreen')
  assert.equal(keyIntent(facts({ key: 'x' })), null)
  assert.equal(keyIntent(facts({ typing: true })), null)
  assert.equal(keyIntent(facts({ prevented: true })), null)
  assert.equal(keyIntent(facts({ ctrl: true })), null)
  assert.equal(keyIntent(facts({ key: 'f', meta: true })), null)
})

/* --------------------------------- rows ---------------------------------- */

test('a row says the carrier, the server\'s stage words, and no invented age', () => {
  const now = Date.parse('2026-12-07T06:00:00Z')
  const said = rowWords(item({ agents: ['@Carrier', '@Helper'], stage_words: 'Building',
    last_activity_at: '2026-12-07T05:57:00Z' }), now)
  assert.deepEqual(said, { who: '@Carrier', words: 'Building', ago: '3m' })
  const bare = rowWords(item({ agents: [], stage_words: undefined, last_activity_at: null }), now)
  assert.deepEqual(bare, { who: 'Unassigned', words: 'In flight', ago: null })
})
