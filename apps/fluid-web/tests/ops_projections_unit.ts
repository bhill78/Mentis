import { strict as assert } from 'node:assert'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { BoardEditorForm, editorOptions } from '../src/quiet2/ops/BoardEditor'
import { cloneProjection, customColumns, defaultProjections, exportLocalLayout, fromLayout, isConnection, isProjection, newProjection, parseConfiguration, readConfiguration, saveConfiguration, saveProjection, schemes, swimlanes, withoutProjection, type StoragePort } from '../src/quiet2/ops/projections'
import { OPS_START_LAYOUT, type OpsSnapshot } from '../src/quiet2/ops/contract'
let checks = 0
const check = (condition: unknown, label: string) => { assert.ok(condition, label); checks++ }
const same = (a: unknown, b: unknown, label: string) => { assert.deepEqual(a, b, label); checks++ }
const throws = (f: () => unknown, label: string) => { assert.throws(f, label); checks++ }
class Memory implements StoragePort {
  values = new Map<string, string>()
  getItem(k: string) { return this.values.get(k) ?? null }
  setItem(k: string, v: string) { this.values.set(k, v) }
  removeItem(k: string) { this.values.delete(k) }
}
const storage = new Memory(), brain = 'fixture-brain'
const absent = readConfiguration(brain, storage)
check(absent.state === 'absent', 'absence distinct from corrupt')
if (!absent.value) throw new Error('fixture')
const value = structuredClone(absent.value)
check(value.boards.length === 4 && value.boards.every(isProjection), 'four valid original defaults')
const independent = defaultProjections(); independent[0].conversations.push('one')
check(independent.slice(1).every((b) => b.conversations.length === 0), 'defaults have independent selection arrays')
check(schemes.length === 5 && swimlanes.length === 6 && customColumns.length === 7, 'original options count')
value.layout.arr = 'three'; value.layout.side = 'right'; value.layout.recededSlot = 's2'
value.layout.paneSizes['three:right:3'] = [62, 38]
value.layout.paneListViewOverride.s1 = true
value.connections = [{ id: 'test', name: 'TEST', base_url: 'http://fixture.invalid:8780/', note: 'Independent Brain' }]
const board = value.boards[0]
Object.assign(board, { name: 'Changed', scheme: 'custom', customCols: ['owner_intervention'], swimlane: 'workflow', workflow: 'Software change', conversations: ['ent-1'], participants: ['Builder'], hideTestMarked: true, onlyMetCompleted: true, listView: true })
check(saveConfiguration(brain, value, storage) === null, 'save complete configuration')
same(readConfiguration(brain, storage).value, value, 'reload preserves all fields')
const exported = exportLocalLayout(value)
same(parseConfiguration(exported), value, 'export/import round trip includes layout and connections')
check(saveConfiguration('other-brain', parseConfiguration(exported), storage) === null, 'import another Brain local library')
same(readConfiguration('other-brain', storage).value, value, 'import saved and reloaded unchanged')
const edit = { ...cloneProjection(board, 'board-copy'), participants: ['Other'] }
check(saveProjection(brain, edit, storage) === null, 'save clone')
check(readConfiguration(brain, storage).value?.boards.length === 5, 'clone appends')
same(board.participants, ['Builder'], 'clone arrays detached')
check(readConfiguration('not-this-brain', storage).state === 'absent', 'Brain namespaces independent')
for (const bad of [null, {}, { ...board, name: '' }, { ...board, scheme: 'invented' }, { ...board, swimlane: 'invented' }, { ...board, customCols: [] }, { ...board, customCols: ['nope'] }, { ...board, participants: ['dup', 'dup'] }, { ...board, listView: 'false' }, { ...board, draft: 'private' }]) check(!isProjection(bad), 'invalid projection rejected')
for (const url of ['javascript:alert(1)', 'file:///private', 'https://user:password@host/', 'https://host/?token=x', 'https://host/#secret']) check(!isConnection({ id: 'a', name: 'a', note: '', base_url: url }), 'unsafe connection rejected')
check(isConnection(value.connections[0]), 'http connection accepted')
check(!isConnection({ ...value.connections[0], password: 'private' }), 'credential field rejected')
for (const key of ['q2:ops:broken', 'q2:ops:broken:layout:v1', 'q2:ops:broken:connections:v1']) {
  const corrupt = new Memory(); corrupt.setItem(key, '{invalid')
  check(readConfiguration('broken', corrupt).state === 'corrupt', `corrupt ${key}`)
  const before = [...corrupt.values]
  check(saveConfiguration('broken', value, corrupt) !== null, 'refuse overwrite of corrupt storage')
  same([...corrupt.values], before, 'corrupt bytes preserved')
}
const dup = { ...value, boards: [board, board] }
throws(() => parseConfiguration(JSON.stringify(dup)), 'duplicate IDs rejected')
throws(() => parseConfiguration(JSON.stringify({ ...value, version: 99 })), 'unknown version rejected')
throws(() => parseConfiguration('x'.repeat(2 * 1024 * 1024 + 1)), 'oversize rejected')
for (const layout of [null, {}, { ...OPS_START_LAYOUT, paneSizes: { 'one:left:0': [NaN] } }, { ...OPS_START_LAYOUT, paneSizes: { 'one:left:0': [99] } }, { ...OPS_START_LAYOUT, primary: 'javascript:x' }, { ...OPS_START_LAYOUT, paneListViewOverride: { s1: 'true' } }]) check(fromLayout(layout) === null, 'invalid layout rejected')
const prototype = { version: 4, boards: defaultProjections(), arr: 'two', side: 'right', surfaces: { s1: 'conv', s2: 'surface:machines' } }
const imported = parseConfiguration(JSON.stringify(prototype))
check(imported.layout.arr === 'two' && imported.layout.side === 'right' && imported.layout.surfaces.s1 === 'conv', 'prototype import restores its exported layout')
same(parseConfiguration(exportLocalLayout(imported)), imported, 'migrated prototype round trip')
value.layout.primary = `board:${board.id}`; value.layout.surfaces.s1 = `board:${board.id}`
const removed = withoutProjection(value, board.id)
check(removed.boards.length === 3 && removed.layout.primary === `board:${removed.boards[0].id}` && removed.layout.surfaces.s1 === removed.layout.primary, 'delete repairs all board references')
throws(() => withoutProjection({ ...value, boards: [board] }, board.id), 'last board cannot be deleted')
class Failing extends Memory {
  failOnce = false
  override setItem(k: string, v: string) { if (this.failOnce && k.endsWith(':layout:v1')) { this.failOnce = false; throw new Error('quota'); } super.setItem(k, v) }
}
const quota = new Failing(); saveConfiguration(brain, value, quota)
const beforeQuota = [...quota.values]; quota.failOnce = true
check(saveConfiguration(brain, { ...value, boards: defaultProjections() }, quota)?.includes('restored'), 'write failure reported')
same([...quota.values], beforeQuota, 'partial multi-key writes rolled back')
const snapshot = { mentis: { items: [{ agents: ['A', 'B'] }, { agents: ['A'] }], conversations: [{ id: 'ent-2', name: 'Two', work_count: 4 }, { id: 'ent-hidden', name: 'Harness', is_load_harness: true }], workflows: ['Software change'] } } as unknown as OpsSnapshot
const options = editorOptions(snapshot, board)
same(options.participants, ['A', 'B', 'Builder'], 'participants selected outside window retained')
check(options.conversations.some((c) => c.id === 'ent-1') && !options.conversations.some((c) => c.id === 'ent-hidden'), 'selected conversations retained, harness hidden')
const html = renderToStaticMarkup(createElement(BoardEditorForm, { snapshot, projection: board, canDelete: true, onSave: () => null, onDelete: () => null, onClose() {} }))
check(html.includes('role="dialog"') && html.includes('aria-modal="true"'), 'native layered modal semantics')
for (const [, label] of customColumns) check(html.includes(label), `custom column ${label}`)
for (const label of ['Hide load-harness', 'Exclude explicit TEST/DISPOSABLE/e2e', 'Completed: objective_met only', 'Default to compact grouped list', 'All Workflows', 'No Named Workflow (General)', 'Software change', 'Delete Projection']) check(html.includes(label), `editor ${label}`)
const fresh = renderToStaticMarkup(createElement(BoardEditorForm, { snapshot, onSave: () => null, onClose() {} }))
check(!fresh.includes('Delete Projection') && fresh.includes('Create Saved Work Projection'), 'create has no delete')
check(newProjection('fresh').hideLoadHarness && !newProjection('fresh').hideTestMarked, 'original new projection defaults')
console.log(`ops_projections_unit: ${checks} passed, 0 failed, 0 skipped, 0 errors`)
