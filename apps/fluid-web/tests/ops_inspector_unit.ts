/* Card inspector logic (Part B): active/wait timing said only when the
 * record supports it, runtime/model per execution, open decisions only,
 * forward lineage and what the record left unsaid. Drives the shipped
 * `src/ops/inspector-logic.ts`. */
import assert from 'node:assert/strict'
import test from 'node:test'

import {
  laterFindings, missingNotes, openDecisions, presentationOf, runtimeLines, timingOf,
} from '../src/ops/inspector-logic'
import type {
  Agent, Decision, ExecutionState, WorkDetail,
} from '../src/work/contract'

const executions = (over: Partial<Record<ExecutionState | 'total', number>> = {}) => ({
  finished: 0, failed: 0, running: 0, not_started: 0, unknown: 0, total: 0, ...over,
})

let n = 0
const detail = (over: Partial<WorkDetail> = {}): WorkDetail => ({
  expectation: `opr-insp${(n += 1).toString().padStart(7, '0')}`,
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
  heading: 'WORK IN FLIGHT — NOT COMPLETE',
  completes_when: null,
  completes_when_why: null,
  executions_words: '0 finished',
  agents_detail: [],
  decisions: [],
  outcome: null,
  started_at: null,
  ...over,
})

const agent = (over: Partial<Agent> = {}): Agent => ({
  participant: 'ent-part00000001',
  alias: 'Builder',
  state_words: 'running',
  executions: [],
  ...over,
})

const decision = (over: Partial<Decision> = {}): Decision => ({
  expectation: `opr-dec${(n += 1).toString().padStart(7, '0')}`,
  question: 'Deploy now?',
  options: ['Yes', 'No'],
  answered: false,
  owed_by: 'ent-owner0000001',
  owed_by_alias: 'brian',
  origin: { turn: 'ent-turn00000002', number: 2, conversation: 'ent-conv00000001', conversation_name: 'Ops' },
  ...over,
})

test('presentation: inspecting a card on the desktop is BOUNDED, never a full-screen sheet', () => {
  const open = presentationOf(true, false)
  assert.equal(open.sheet, false) // owner ent-93530d9fbc43 §2: not the default
  assert.equal(open.insetBoard, true) // the board keeps the room it needs
  assert.equal(open.expandLabel, 'Expand')
  assert.equal(open.expandPressed, false)
})

test('presentation: full screen only when the reader asks for it, and it stops insetting', () => {
  const wide = presentationOf(true, true)
  assert.equal(wide.sheet, true)
  assert.equal(wide.insetBoard, false) // a sheet covers the board anyway
  assert.equal(wide.expandLabel, 'Narrow') // and can always be put back
  assert.equal(wide.expandPressed, true)
})

test('presentation: nothing inspected changes nothing — the board keeps its full width', () => {
  for (const expanded of [false, true]) {
    const shut = presentationOf(false, expanded)
    assert.equal(shut.sheet, false)
    assert.equal(shut.insetBoard, false)
  }
})

test('timing: a running execution is active — whatever the stage — and timing needs a timestamp', () => {
  const running = detail({ executions: executions({ running: 1, total: 1 }) })
  const t1 = timingOf(running, Date.parse('2026-12-07T03:00:00Z'))
  assert.equal(t1.label, 'Active')
  assert.equal(t1.tone, 'live')
  assert.equal(t1.ago, null) // no last_activity_at: unsupported, not guessed

  const withAgo = detail({
    executions: executions({ running: 1, total: 1 }),
    last_activity_at: '2026-12-07T02:58:00Z',
  })
  const t2 = timingOf(withAgo, Date.parse('2026-12-07T03:00:00Z'))
  assert.equal(t2.ago, '2m')
})

test('timing: blocked/owner/review precedence matches the triage board, one rule for both', () => {
  assert.equal(timingOf(detail({ stage: 'blocked', stage_words: 'w' })).label, 'Blocked')
  assert.equal(timingOf(detail({ stage: 'awaiting_owner', stage_words: 'w' })).label, 'Waiting on you')
  assert.equal(timingOf(detail({ decisions_open: 1 })).label, 'Waiting on you')
  assert.equal(timingOf(detail({ stage: 'awaiting_review', stage_words: 'w' })).label, 'Waiting on review')
  assert.equal(timingOf(detail({ stage: 'not_started', stage_words: 'w' })).label, 'Waiting to start')
  assert.equal(timingOf(detail({ stage: 'deployed', stage_words: 'w' })).label, 'Not waiting')
  assert.equal(timingOf(detail()).label, 'Unknown') // no stage at all: said, not guessed
})

test('runtimeLines: carrier first, one line per execution, runtime said only when the record gave it', () => {
  const groups = runtimeLines([
    agent({
      alias: '@Builder',
      executions: [
        { expectation: 'opr-a', execution: 'ent-ex1', runtime: 'claude/claude-fable-5', task: 'Implement', state: 'running', summary: null, started_at: null, ended_at: null, exit_code: null, origin: null },
        { expectation: 'opr-a', execution: 'ent-ex2', runtime: null, task: 'Review', state: 'finished', summary: 'PASS', started_at: null, ended_at: null, exit_code: 0, origin: null },
      ],
    }),
  ])
  assert.equal(groups.length, 1)
  assert.equal(groups[0].agent, '@Builder')
  assert.equal(groups[0].executions.length, 2)
  assert.equal(groups[0].executions[0].runtime, 'claude/claude-fable-5')
  assert.equal(groups[0].executions[1].runtime, null)
})

test('openDecisions keeps only unanswered, never flattening answered and open together', () => {
  const open = decision({ answered: false })
  const closed = decision({ answered: true })
  assert.deepEqual(openDecisions([open, closed]), [open])
  assert.deepEqual(openDecisions([closed]), [])
})

test('laterFindings passes through id/kind/at untouched, empty when the record has none', () => {
  assert.deepEqual(laterFindings(detail()), [])
  const d = detail({ later_findings: [{ id: 'ent-f1', kind: 'review', at: '2026-12-07T03:00:00Z' }] })
  assert.deepEqual(laterFindings(d), [{ id: 'ent-f1', kind: 'review', at: '2026-12-07T03:00:00Z' }])
})

test('missingNotes names what the record left unsaid, empty when it answered everything drawn', () => {
  assert.deepEqual(missingNotes(detail({ replies: 0 })), [])
  const notes = missingNotes(detail({
    completes_when: null,
    completes_when_why: 'the request named no completion test',
    why_unknown: 'stage could not be computed',
    replies: null,
    agents_detail: [agent({
      executions: [
        { expectation: 'opr-a', execution: 'ent-ex1', runtime: null, task: 't', state: 'finished', summary: null, started_at: null, ended_at: null, exit_code: 0, origin: null },
      ],
    })],
  }))
  assert.deepEqual(notes, [
    'Completes when: the request named no completion test',
    'stage could not be computed',
    'Reply count not reported',
    '1 execution with no runtime reported',
  ])
})
