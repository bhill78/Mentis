import assert from 'node:assert/strict'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import OpsPlace from '../src/quiet2/ops/OpsPlace'
import { opsCloseSlot, opsConversationLayout, opsOpenSurface, opsPreset, type OpsLayout, type OpsSurfaceHostProps, type OpsWorkItem } from '../src/quiet2/ops/contract'
import { defaultProjections } from '../src/quiet2/ops/projections'
import { enrichOpsItems, loadOpsSnapshot, opsGuardReason } from '../src/quiet2/ops/source'

let checks = 0
const eq = (a: unknown, b: unknown) => { assert.deepEqual(a, b); checks++ }
const boards = defaultProjections(), initial = opsPreset('three_col')
initial.primary = 'board:first'; initial.surfaces = { s1: 'board:second', s2: 'surface:machines' }
initial.paneListViewOverride = { primary: false, s1: true, s2: false }
for (const side of ['left', 'right'] as const) {
  const input = { ...initial, side }
  const primary = opsCloseSlot(input, 'primary')
  eq(primary.primary, 'board:second'); eq(primary.surfaces.s1, 'surface:machines')
  eq(primary.paneListViewOverride.primary, true); eq(primary.paneListViewOverride.s1, false)
  eq(primary.arr, 'two'); eq(primary.recededSlot, null)
  const secondary = opsCloseSlot(input, 's1')
  eq(secondary.primary, 'board:first'); eq(secondary.surfaces.s1, 'surface:machines')
  eq(secondary.paneListViewOverride.s1, false)
  eq(opsCloseSlot(input, 's2').surfaces.s1, 'board:second')
  eq(opsCloseSlot(primary, 'primary').primary, 'surface:machines')
}
eq(initial.arr, 'three')
const beside = opsOpenSurface(opsPreset('full_kanban'), 'board:clone', true)
eq(beside.arr, 'two'); eq(beside.primary, 'board:board-sdlc-default'); eq(beside.surfaces.s1, 'board:clone')
eq(opsOpenSurface({ ...initial, recededSlot: 's1' }, 'surface:needs_you').recededSlot, null)
const listLayout = opsPreset('full_kanban'); listLayout.paneListViewOverride.primary = true
const convBeside = opsConversationLayout(listLayout, true)
eq(convBeside.primary, 'conv'); eq(convBeside.arr, 'two'); eq(convBeside.side, 'right')
eq(convBeside.paneListViewOverride.s1, true); eq(convBeside.paneSizes, listLayout.paneSizes)
eq(opsConversationLayout(listLayout, false).arr, 'one')
eq(opsConversationLayout(initial, true).arr, 'three')

let host: OpsSurfaceHostProps | undefined, changed: OpsLayout | undefined
const render = (override?: boolean, ownHeader = true) => renderToStaticMarkup(createElement(OpsPlace, {
  brainKey: 'shell-unit', brand: 'Mentis', mode: 'workspace', onMode: () => {}, onExit: () => {}, conversation: () => 'Conversation', onOpenConversation: () => {},
  layout: { ...opsPreset('full_kanban'), paneListViewOverride: override === undefined ? {} : { primary: override } }, onLayout: (v) => { changed = v },
  projections: [{ ...boards[0], listView: true }], surfaceOwnsHeader: () => ownHeader,
  renderSurface: (value) => { host = value; return createElement('div', { className: 'q-pane-head' }, 'Board header') },
}))
eq((render().match(/class="q-pane-head"/g) ?? []).length, 1)
eq(host?.listView, true); eq(host?.side, 'left')
host?.onListView?.(false); eq(changed?.paneListViewOverride.primary, false)
render(false); eq(host?.listView, false)
render(true); eq(host?.listView, true)
host?.onOpenSurface?.('surface:machines', true); eq(changed?.surfaces.s1, 'surface:machines'); eq(changed?.arr, 'two')
eq((render(undefined, false).match(/class="q-pane-head"/g) ?? []).length, 2)

const item: OpsWorkItem = { expectation: 'opr-1', title: 'Work', column: 'pending', column_reason: '', wait_category: 'queued_parked', wait_label: 'Queued', stage: 'not_started', state_duration: null, is_stale_work: false, detail: { slim: true, models: [] } }
const full = new Map([['opr-1', { models: [{ model: 'reported-model' }] }]])
eq(enrichOpsItems([item], full)[0].detail, { slim: true, models: [{ model: 'reported-model' }] })
eq(item.detail, { slim: true, models: [] }); eq(enrichOpsItems([item], new Map())[0], item)
const snapshot = { meta: { limitations: [], load_test_guard: { should_pause: true, reasons: ['Pressure'] } }, mentis: { items: [], conversations: [] } }
eq(opsGuardReason(snapshot as never), 'Pressure')
eq(opsGuardReason({ ...snapshot, meta: { limitations: [] } } as never), null)
eq(opsGuardReason({ ...snapshot, meta: { limitations: [], load_test_guard: { paused: true } } } as never), 'Server resource guard')
let requested = '', request: RequestInit | undefined
globalThis.fetch = async (url, init) => { requested = String(url); request = init; return new Response(JSON.stringify(snapshot), { status: 200 }) }
const signal = new AbortController().signal
eq(await loadOpsSnapshot('7d', signal), snapshot)
eq(requested, '/fluid/api/operations/board?window=7d&limit=60&enrich=1')
eq(request?.signal, signal); eq(request?.cache, 'no-store'); eq(request?.headers, { 'X-Mentis-Client': '1' })
globalThis.fetch = async () => new Response('{"error":"denied"}', { status: 403 })
await assert.rejects(loadOpsSnapshot('48h', signal), /HTTP 403/); checks++
globalThis.fetch = async () => new Response('{"mentis":{"items":[]}}', { status: 200 })
await assert.rejects(loadOpsSnapshot('48h', signal), /Invalid Operations/); checks++
console.log(`ops_shell_unit: ${checks} passed, 0 failed, 0 skipped, 0 errors`)
