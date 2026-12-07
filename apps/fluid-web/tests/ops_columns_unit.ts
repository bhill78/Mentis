/* Ops board column schemes (Part A): every item lands in exactly one column
 * of every scheme, nothing is dropped, and unknown is a visible column —
 * never a guess. Drives the shipped `src/ops/columns.ts` with items shaped
 * exactly as `/api/work` answers them (work/contract.ts). */
import assert from 'node:assert/strict'
import test from 'node:test'

import {
  agoWords, columnsOf, SCHEMES, SCHEME_IDS, stageOf, waitColumnOf,
} from '../src/ops/columns'
import type { ExecutionState, WorkGroup, WorkItem, WorkStage } from '../src/work/contract'

const ALL_STAGES: WorkStage[] = [
  'blocked', 'awaiting_owner', 'building', 'awaiting_review', 'parked',
  'ready_to_deploy', 'deployed', 'ended', 'not_started', 'unknown',
]
const ALL_GROUPS: WorkGroup[] = ['needs_you', 'in_flight', 'completed', 'returned', 'unknown']

const executions = (over: Partial<Record<ExecutionState | 'total', number>> = {}) => ({
  finished: 0, failed: 0, running: 0, not_started: 0, unknown: 0, total: 0, ...over,
})

let n = 0
const item = (over: Partial<WorkItem> = {}): WorkItem => ({
  expectation: `opr-item${(n += 1).toString().padStart(8, '0')}`,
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

test('every stage lands in exactly one declared column of every scheme', () => {
  for (const id of SCHEME_IDS) {
    const scheme = SCHEMES[id]
    const declared = new Set(scheme.columns.map((c) => c.id))
    for (const stage of ALL_STAGES) {
      for (const group of ALL_GROUPS) {
        const col = scheme.assign(item({ stage, stage_words: 'words', group }))
        assert.ok(declared.has(col), `${id}: stage ${stage} / group ${group} -> undeclared column ${col}`)
      }
    }
  }
})

test('sdlc maps each server stage to its own column', () => {
  const expected: Record<WorkStage, string> = {
    not_started: 'pending', building: 'building', awaiting_review: 'review',
    awaiting_owner: 'owner', blocked: 'blocked', ready_to_deploy: 'ready',
    deployed: 'done', parked: 'parked', ended: 'ended', unknown: 'unknown',
  }
  for (const stage of ALL_STAGES) {
    assert.equal(SCHEMES.sdlc.assign(item({ stage, stage_words: 'w' })), expected[stage])
  }
})

test('a missing stage (older server) is said as unknown, not guessed', () => {
  const it = item() // no stage at all
  assert.equal(stageOf(it), 'unknown')
  assert.equal(SCHEMES.sdlc.assign(it), 'unknown')
  assert.equal(waitColumnOf(it), 'unknown')
})

test('wait triage: a running execution is active, not waiting — whatever the stage', () => {
  for (const stage of ALL_STAGES) {
    const it = item({ stage, stage_words: 'w', executions: executions({ running: 2, total: 2 }) })
    assert.equal(waitColumnOf(it), 'active', `stage ${stage}`)
  }
})

test('wait triage precedence: blocked > owner > review; open decisions pull to you', () => {
  assert.equal(waitColumnOf(item({ stage: 'blocked', stage_words: 'w', decisions_open: 2 })), 'blocked')
  assert.equal(waitColumnOf(item({ stage: 'awaiting_owner', stage_words: 'w' })), 'owner')
  assert.equal(waitColumnOf(item({ stage: 'building', stage_words: 'w', decisions_open: 1 })), 'owner')
  assert.equal(waitColumnOf(item({ stage: 'awaiting_review', stage_words: 'w' })), 'review')
  assert.equal(waitColumnOf(item({ stage: 'building', stage_words: 'w' })), 'active')
  assert.equal(waitColumnOf(item({ stage: 'not_started', stage_words: 'w' })), 'start')
  assert.equal(waitColumnOf(item({ stage: 'parked', stage_words: 'w' })), 'parked')
  for (const stage of ['ready_to_deploy', 'deployed', 'ended'] as WorkStage[]) {
    assert.equal(waitColumnOf(item({ stage, stage_words: 'w' })), 'settled')
  }
})

test('general is the server grouping passed through untouched', () => {
  for (const group of ALL_GROUPS) {
    assert.equal(SCHEMES.general.assign(item({ group })), group)
  }
  const odd = { ...item(), group: 'something-new' } as unknown as WorkItem
  assert.equal(SCHEMES.general.assign(odd), 'unknown')
})

test('columnsOf keeps core columns visible when empty, draws aux only while occupied, drops nothing', () => {
  const items = [
    item({ stage: 'building', stage_words: 'w' }),
    item({ stage: 'building', stage_words: 'w' }),
    item({ stage: 'ended', stage_words: 'w' }),
  ]
  const cols = columnsOf(SCHEMES.sdlc, items)
  const ids = cols.map((c) => c.id)
  // All seven core columns are there even when empty; of the aux only 'ended'.
  for (const core of ['pending', 'building', 'review', 'owner', 'blocked', 'ready', 'done']) {
    assert.ok(ids.includes(core), `core ${core} missing`)
  }
  assert.ok(ids.includes('ended'))
  assert.ok(!ids.includes('parked'))
  assert.ok(!ids.includes('unknown'))
  // Nothing dropped, nothing doubled.
  const flat = cols.flatMap((c) => c.items.map((i) => i.expectation))
  assert.equal(flat.length, items.length)
  assert.deepEqual(new Set(flat), new Set(items.map((i) => i.expectation)))
  const building = cols.find((c) => c.id === 'building')
  assert.equal(building?.items.length, 2)
})

test('agoWords says nothing where the record said nothing, and never invents', () => {
  const now = Date.parse('2026-12-07T03:00:00Z')
  assert.equal(agoWords(null, now), null)
  assert.equal(agoWords(undefined, now), null)
  assert.equal(agoWords('not a time', now), null)
  assert.equal(agoWords('2026-12-07T02:59:30Z', now), '30s')
  assert.equal(agoWords('2026-12-07T02:55:00Z', now), '5m')
  assert.equal(agoWords('2026-12-07T00:00:00Z', now), '3h')
  assert.equal(agoWords('2026-12-05T03:00:00Z', now), '2d')
  // A clock skewed into the future never answers a negative age.
  assert.equal(agoWords('2026-12-07T03:05:00Z', now), '0s')
})
