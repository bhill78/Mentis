import assert from 'node:assert/strict'
import { COLUMN_SCHEMES, CUSTOM_COLUMN_CATALOG, columnsForBoard, groupSwimlanes, itemMatchesBoard, columnItems, columnFoot } from '../src/quiet2/ops/columns'
import { defaultBoard } from '../src/quiet2/ops/Board'
import type { OpsProjection, OpsWorkItem } from '../src/quiet2/ops/contract'

let checks = 0
const eq = (a: unknown, b: unknown) => { assert.deepEqual(a, b); checks++ }
const item = (extra: Partial<OpsWorkItem> = {}): OpsWorkItem => ({ expectation: 'opr-fixture', title: 'Fixture', column: 'pending', column_reason: 'fixture', wait_category: 'queued_parked', wait_label: 'Queued', stage: 'not_started', state_duration: null, is_stale_work: false, ...extra })
const board = (extra: Partial<OpsProjection> = {}): OpsProjection => ({ ...defaultBoard, ...extra })
const expected = {
  sdlc: ['pending', 'in_development', 'awaiting_review', 'in_review', 'verification', 'blocked', 'completed'],
  wait_ops: ['queued_parked', 'active_execution', 'dependency_waiting', 'review_waiting', 'owner_intervention', 'infra_blocker', 'completed_ended'],
  general_ops: ['inbox', 'active', 'waiting', 'attention', 'resolved'],
  mentis_stage: ['not_started', 'building', 'awaiting_review', 'awaiting_owner', 'blocked', 'parked', 'ready_deployed', 'ended'],
}
for (const scheme of Object.keys(expected) as (keyof typeof expected)[]) {
  const cols = columnsForBoard(board({ scheme }))
  eq(cols.map((c) => c.id), [...expected[scheme], 'other'])
  // Every documented input value belongs to exactly one column, including unknowns.
  const field = scheme === 'sdlc' ? 'column' : scheme === 'mentis_stage' ? 'stage' : 'wait_category'
  const values = scheme === 'general_ops' ? expected.wait_ops : scheme === 'mentis_stage' ? [...expected.mentis_stage, 'unknown', 'ready_to_deploy', 'deployed'] : expected[scheme]
  for (const value of [...values, 'future-value', '']) eq(cols.filter((c) => c.match(item({ [field]: value }))).length, 1)
  eq(cols.at(-1)!.match(item({ [field]: 'future-value' })), true)
}
eq(COLUMN_SCHEMES.general_ops.columns[2].match(item({ wait_category: 'dependency_waiting' })), true)
eq(COLUMN_SCHEMES.general_ops.columns[2].match(item({ wait_category: 'review_waiting' })), true)
eq(COLUMN_SCHEMES.general_ops.columns[3].match(item({ wait_category: 'owner_intervention' })), true)
eq(COLUMN_SCHEMES.general_ops.columns[3].match(item({ wait_category: 'infra_blocker' })), true)
eq(CUSTOM_COLUMN_CATALOG, COLUMN_SCHEMES.wait_ops.columns)
eq(columnsForBoard(board({ scheme: 'custom', customCols: ['infra_blocker', 'active_execution'] })).map((c) => c.id), ['active_execution', 'infra_blocker', 'other'])
for (const customCols of [[], ['invalid']]) eq(columnsForBoard(board({ scheme: 'custom', customCols })).map((c) => c.id), [...expected.wait_ops, 'other'])
eq(itemMatchesBoard(board({ scheme: 'custom', customCols: ['active_execution'] }), item()), false)
eq(itemMatchesBoard(board({ scheme: 'custom', customCols: ['active_execution'] }), item({ wait_category: 'future-value' })), true)
eq(itemMatchesBoard(board({ scheme: 'custom', customCols: ['invalid'] }), item()), true)
eq(itemMatchesBoard(board({ conversations: ['ent-other'] }), item()), false)
eq(itemMatchesBoard(board({ conversations: ['ent-conv'] }), item({ origin: { conversation: 'ent-conv' } })), true)
eq(itemMatchesBoard(board({ participants: ['sam'] }), item({ agents: ['sam'] })), true)
eq(itemMatchesBoard(board({ participants: ['sam'] }), item({ agents: ['pat'] })), false)
eq(itemMatchesBoard(board({ workflow: '__none__' }), item({ workflows: [] })), true)
// D2: a workflow that was never read is unknown, not "no named workflow", for either kind of board.
eq(itemMatchesBoard(board({ workflow: '__none__' }), item()), false)
eq(itemMatchesBoard(board({ workflow: '__none__' }), item({ workflows: null })), false)
eq(itemMatchesBoard(board({ workflow: 'Build' }), item({ workflows: null })), false)
eq(itemMatchesBoard(board(), item({ workflows: null })), true)
eq(itemMatchesBoard(board({ workflow: '__none__' }), item({ workflows: ['Build'] })), false)
eq(itemMatchesBoard(board({ workflow: 'Build' }), item({ detail: { workflow_names: ['Build'] } })), true)
eq(itemMatchesBoard(board({ hideTestMarked: true }), item({ is_test_marked: true })), false)
eq(itemMatchesBoard(board(), item({ is_load_harness: true })), false)
for (const scheme of ['sdlc', 'wait_ops', 'general_ops', 'mentis_stage'] as const) {
  const b = board({ scheme, onlyMetCompleted: true }), cols = columnsForBoard(b)
  const c = cols.find((col) => ['completed', 'completed_ended', 'resolved', 'ended'].includes(col.id))!
  const it = item({ column: 'completed', wait_category: 'completed_ended', stage: 'ended' })
  eq(columnItems(c, [it], b).length, 0)
  eq(columnItems(c, [{ ...it, objective_met: true }], b).length, 1)
  if (scheme !== 'mentis_stage') eq(columnItems(c, [{ ...it, stage: 'deployed' }], b).length, 1)
}
const rows = [item({ owner: 'sam', origin: { conversation_name: 'Two' }, workflows: ['Build'], is_test_marked: true }), item({ owner: 'pat', origin: { conversation_name: 'One' } }), item({ owner: 'sam', origin: { conversation_name: 'Two' }, workflows: ['Build', 'Review'] })]
eq(groupSwimlanes(rows, 'owner').map(([k, v]) => [k, v.length]), [['@sam', 2], ['@pat', 1]])
eq(groupSwimlanes(rows, 'conversation').map(([k]) => k), ['Two', 'One'])
eq(groupSwimlanes(rows, 'wait_category').map(([k, v]) => [k, v.length]), [['Queued', 3]])
eq(groupSwimlanes(rows, 'workflow').map(([k]) => k), ['Build', 'No Named Workflow', 'Build, Review'])
eq(groupSwimlanes(rows, 'hygiene').map(([k, v]) => [k, v.length]), [['Operational / Unmarked', 2], ['Explicitly Test-Marked', 1]])
eq(groupSwimlanes(rows, 'none').map(([k, v]) => [k, v.length]), [['All Work', 3]])
eq(groupSwimlanes([item()], 'owner')[0][0], 'Unassigned')
eq(groupSwimlanes([item()], 'conversation')[0][0], '(Unknown)')
eq(groupSwimlanes([], 'owner'), [])
eq(columnFoot(COLUMN_SCHEMES.sdlc.columns[0], { not_started: 71, discovered_unassigned: 1721 }), 'Outside window: 71 not_started · 1721 unassigned')
eq(columnFoot(COLUMN_SCHEMES.sdlc.columns[6], { completed_earlier: 4 }), 'Earlier completed: 4')
eq(columnFoot(COLUMN_SCHEMES.sdlc.columns[0], {}), '')
eq(columnFoot(COLUMN_SCHEMES.sdlc.columns[0]), '')
console.log(`ops_columns_unit: ${checks} passed, 0 failed, 0 skipped, 0 errors`)
