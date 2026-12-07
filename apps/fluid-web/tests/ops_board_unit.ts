import assert from 'node:assert/strict'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import Board, { defaultBoard, selectBoardItems, type BoardProps } from '../src/quiet2/ops/Board'
import Card, { fmtDur, whoColor, stateTagClass } from '../src/quiet2/ops/Card'
import type { OpsProjection, OpsSnapshot, OpsWorkItem } from '../src/quiet2/ops/contract'

let checks = 0
const eq = (a: unknown, b: unknown) => { assert.deepEqual(a, b); checks++ }
const has = (text: string, part: string) => { assert.ok(text.includes(part), part); checks++ }
const item = (extra: Partial<OpsWorkItem> = {}): OpsWorkItem => ({ expectation: 'opr-fixture', title: 'Port the board <safely>', column: 'pending', column_reason: 'fixture', wait_category: 'queued_parked', wait_label: 'Queued', stage: 'not_started', state_duration: { seconds: 3660, basis: 'last_activity_at' }, is_stale_work: false, ...extra })
const rows = [item({ owner: 'sam', agents: ['sam'], origin: { conversation: 'ent-conv', conversation_name: 'Board implementation' } }), item({ expectation: 'opr-unknown', title: 'Future state', column: 'future', stage: 'future', wait_category: 'future' })]
const snapshot: OpsSnapshot = { meta: { fetched_at: '2026-12-07T15:00:00Z', instance_id: 'fixture', instance_name: 'Fixture', brain_id: 'fixture', brain_name: 'Fixture', instance_reachable: true, window: '48h', warnings: [], limitations: [] }, mentis: { items: rows, conversations: [], scope: { left_out_by: { not_started: 71, discovered_unassigned: 1721, completed_earlier: 12 } } } }
const props: BoardProps = { slot: 'primary', surface: 'board:board-sdlc-default', snapshot, filters: { search: '', participant: '', waitFilter: '', window: '48h', hideLoadHarness: false }, projection: defaultBoard, listView: false, totalPanes: 1, onInspect: () => {}, onOpenConversation: () => {}, onRecede: () => {}, onClose: () => {}, onEdit: () => {}, onClone: () => {} }
const render = (extra: Partial<BoardProps> = {}) => renderToStaticMarkup(createElement(Board, { ...props, ...extra }))
const html = render()
for (const text of ['Software Delivery', 'Projection', 'SDLC', 'Compact List', 'Edit', 'Clone', 'Pending', 'In Development', 'Awaiting Review', 'In Review', 'Verification', 'Blocked', 'Completed', 'Other', 'Outside window: 71 not_started · 1721 unassigned', 'Earlier completed: 12', 'Port the board &lt;safely&gt;', 'Future state', 'data-inspect="opr-unknown"']) has(html, text)
eq((html.match(/class="q-pane-head"/g) ?? []).length, 1)
eq((html.match(/class="q-col"/g) ?? []).length, 8)
for (const [scheme, expected] of [['wait_ops', 8], ['general_ops', 6], ['mentis_stage', 9], ['custom', 8]] as const) eq((render({ projection: { ...defaultBoard, scheme } }).match(/class="q-col"/g) ?? []).length, expected)
const list = render({ listView: true })
has(list, '>Kanban</button>')
eq((list.match(/class="q-list-group"/g) ?? []).length, 2)
eq(list.includes('q-kanban-wrap'), false)
has(list, 'data-inspect="opr-unknown"')
for (const swimlane of ['owner', 'conversation', 'wait_category', 'workflow', 'hygiene'] as const) {
  const lanes = render({ projection: { ...defaultBoard, swimlane } })
  has(lanes, 'class="q-swim-band" open=""')
  has(lanes, 'opr-unknown')
}
const three = render({ totalPanes: 3, slot: 's1' })
eq(three.includes('q-chip-row'), false)
eq(three.includes('>Clone</button>'), false)
has(three, 'Recede ⇥')
has(three, 'Close pane')
has(render({ totalPanes: 2, slot: 's1', side: 'right' }), '⇤ Recede')
eq(render({ totalPanes: 2, slot: 'primary' }).includes('Recede'), false)
has(render({ snapshot: null }), 'Native Operations data is not connected.')
has(render({ projection: { ...defaultBoard, swimlane: 'owner' }, items: [] }), 'No Work items match')
eq((render({ items: [] }).match(/data-inspect=/g) ?? []).length, 0)
const chips = render({ projection: { ...defaultBoard, workflow: '__none__', conversations: ['ent-conv'], hideTestMarked: true, swimlane: 'conversation' } })
for (const text of ['Workflow: General', '1 Conv(s)', 'Test-marked excluded', 'Lanes: conversation']) has(chips, text)
const card = renderToStaticMarkup(createElement(Card, { item: item({ owner: 'sam', wait_category: 'owner_intervention', waiting_for: 'Owner decision', is_stale_work: true, origin: { conversation: 'ent-conv', conversation_name: 'Origin conversation' } }), selectedWorkId: 'opr-fixture', onInspect: () => {}, onOpenConversation: () => {} }))
for (const text of ['q-card selected is-stale', 'Owner decision', '@sam', 'st-owner', '1h 1m · stale', 'Basis: last_activity_at', 'Open originating Conversation', 'tabindex="0"']) has(card, text)
for (const category of ['owner_intervention', 'infra_blocker', 'dependency_waiting']) has(renderToStaticMarkup(createElement(Card, { item: item({ wait_category: category }), onInspect: () => {}, onOpenConversation: () => {} })), 'q-card-wait')
has(renderToStaticMarkup(createElement(Card, { item: item({ matched_jobs: [{ job_state: 'running', node_label: 'Fixture node' }] }), onInspect: () => {}, onOpenConversation: () => {} })), 'Fixture node')
has(renderToStaticMarkup(createElement(Card, { item: item({ wait_category: 'completed_ended', objective_met: true }), onInspect: () => {}, onOpenConversation: () => {} })), 'Objective met')
for (const [seconds, expected] of [[null, '—'], [NaN, '—'], [-2, '0s'], [59, '59s'], [60, '1m'], [61, '1m 1s'], [3600, '1h'], [3660, '1h 1m'], [172800, '2d'], [176400, '2d 1h']] as const) eq(fmtDur(seconds), expected)
eq(whoColor(), 'var(--text-faint)')
eq(whoColor('sam'), whoColor('sam'))
eq(stateTagClass(item({ objective_met: true, wait_category: 'infra_blocker' })), 'st-ok')
const filter = (filters: Partial<BoardProps['filters']>, board: OpsProjection = defaultBoard) => selectBoardItems(rows, { ...props.filters, ...filters }, board)
eq(filter({ search: 'SAM' }).length, 1)
eq(filter({ participant: 'sam' }).length, 1)
eq(filter({ waitFilter: 'future' }).length, 1)
eq(filter({ participant: 'sam', waitFilter: 'future' }).length, 0)
eq(filter({ search: 'no-match' }).length, 0)
eq(filter({}, { ...defaultBoard, conversations: ['ent-conv'] }).length, 1)
console.log(`ops_board_unit: ${checks} passed, 0 failed, 0 skipped, 0 errors`)
