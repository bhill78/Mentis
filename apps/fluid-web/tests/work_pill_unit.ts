/* Quiet's Work pill says what is owed once (integration of the Ops pass, 2026-12-07): running
   Work with an open decision is staged "Building · 1 decision open for you" by the server, and
   the pill already says "1 decision" in coral, so the stage's detail is not repeated. */
import assert from 'node:assert/strict'
import { formatPillText } from '../src/surfaces/WorkPill'
import type { WorkItem } from '../src/work/contract'

let checks = 0
const eq = (a: unknown, b: unknown) => { assert.deepEqual(a, b); checks++ }
const item = (over: Partial<WorkItem>): WorkItem => ({
  expectation: 'opr-1', title: 'T', group: 'in_flight', status_words: 'In flight', state: 'running', state_source: 'computed',
  objective_met: null, met_at: null, decisions_open: 0, executions: { finished: 0, failed: 0, running: 1, not_started: 0, unknown: 0, total: 1 },
  agents: [], origin: { turn: 'ent-t', number: 1, conversation: 'ent-c', conversation_name: null }, replies: 0, last_activity_at: null, why_unknown: null,
  ...over,
}) as WorkItem

// the case the review found: once, not twice
eq(formatPillText(item({ decisions_open: 1, group: 'needs_you', stage: 'building', stage_words: 'Building · 1 decision open for you' })),
  { status: 'building', decisions: '1 decision', extra: null })
eq(formatPillText(item({ decisions_open: 2, group: 'needs_you', stage: 'building', stage_words: 'Building · 2 decisions open for you' })),
  { status: 'building', decisions: '2 decisions', extra: null })
// waiting on the owner: as before, said once
eq(formatPillText(item({ decisions_open: 1, group: 'needs_you', stage: 'awaiting_owner', stage_words: 'Needs your decision' })),
  { status: 'needs your decision', decisions: '1 decision', extra: null })
// other stage details are kept
eq(formatPillText(item({ stage: 'building', stage_words: 'Building · waiting on a decision' })),
  { status: 'building', decisions: null, extra: 'waiting on a decision' })
eq(formatPillText(item({ stage: 'blocked', stage_words: 'Blocked: the review found problems to fix' })),
  { status: 'blocked', decisions: null, extra: 'the review found problems to fix' })
// a detail naming a decision with nothing owed by the viewer stays (nothing else says it)
eq(formatPillText(item({ stage: 'building', stage_words: 'Building · 1 decision open for you', decisions_open: 0, group: 'in_flight' })),
  { status: 'building', decisions: null, extra: '1 decision open for you' })

console.log(`work_pill_unit: ${checks} passed, 0 failed, 0 skipped, 0 errors`)
