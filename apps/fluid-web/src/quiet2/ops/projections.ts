/** Browser-local Operations library. Uses Fluid's to/from-layout pattern: validate
 * before applying, keep a named library, export an entire restorable arrangement.
 * Fluid's tree layout codec cannot encode the prototype's pane arrangement. */
import { OPS_START_LAYOUT, opsStorageKey, type OpsConnection, type OpsLayout, type OpsProjection, type OpsSurfaceKey } from './contract'

export const schemes = [
  ['sdlc', 'Software Delivery / SDLC (Pending, In Dev, Awaiting Rev, In Rev, Verify, Blocked, Done)'],
  ['wait_ops', 'Operational Wait-State (Queued, Active, Dep Wait, Review, Owner, Blocked, Done)'],
  ['general_ops', 'General / Non-SDLC (Pending, Active, Waiting/Review, Needs Owner/Blocked, Resolved)'],
  ['mentis_stage', 'Raw Mentis Stages (not_started, building, awaiting_review, awaiting_owner, blocked, parked, ready/deployed, ended)'],
  ['custom', 'Custom Columns'],
] as const
export const swimlanes = [['none', 'None (flat columns)'], ['owner', 'By Owner / Participant'], ['conversation', 'By Conversation'], ['wait_category', 'By Wait Category'], ['workflow', 'By Workflow'], ['hygiene', 'By Hygiene (Operational vs Test-Marked)']] as const
export const customColumns = [['queued_parked', 'Queued / Parked'], ['active_execution', 'Active Execution'], ['dependency_waiting', 'Dependency Waiting'], ['review_waiting', 'Review / Verification'], ['owner_intervention', 'Owner Intervention'], ['infra_blocker', 'Blockers'], ['completed_ended', 'Completed / Ended']] as const
export function newProjection(id = `board-${crypto.randomUUID()}`): OpsProjection {
  return { id, name: '', scheme: 'sdlc', customCols: customColumns.map(([id]) => id), swimlane: 'none', workflow: '', conversations: [], participants: [], hideLoadHarness: true, hideTestMarked: false, onlyMetCompleted: false, listView: false }
}
export function defaultProjections(): OpsProjection[] {
  const base = { customCols: [], conversations: [], participants: [], workflow: '', hideLoadHarness: true, hideTestMarked: false, onlyMetCompleted: false, listView: false }
  return ([
    { ...base, id: 'board-sdlc-default', name: 'Software Delivery', scheme: 'sdlc', swimlane: 'none' },
    { ...base, id: 'board-ops-wait', name: 'Wait-State Triage', scheme: 'wait_ops', swimlane: 'owner' },
    { ...base, id: 'board-action-focus', name: 'Active & Blocked Focus', scheme: 'custom', customCols: ['active_execution', 'dependency_waiting', 'review_waiting', 'owner_intervention', 'infra_blocker'], swimlane: 'none', listView: true },
    { ...base, id: 'board-general-non-sdlc', name: 'General / Governance', scheme: 'general_ops', swimlane: 'conversation', workflow: '__none__', hideTestMarked: true },
  ] as OpsProjection[]).map((b) => structuredClone(b))
}
const object = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v)
const onlyKeys = (v: Record<string, unknown>, allowed: string[]) => Object.keys(v).every((k) => allowed.includes(k))
const textArray = (v: unknown): v is string[] => Array.isArray(v) && v.every((s) => typeof s === 'string') && new Set(v).size === v.length
const id = (v: unknown): v is string => typeof v === 'string' && /^[a-zA-Z0-9_-]+$/.test(v)
export function isProjection(v: unknown): v is OpsProjection {
  if (!object(v) || !onlyKeys(v, ['id', 'name', 'scheme', 'customCols', 'swimlane', 'workflow', 'conversations', 'participants', 'hideLoadHarness', 'hideTestMarked', 'onlyMetCompleted', 'listView']) || !id(v.id) || typeof v.name !== 'string' || !v.name.trim() || typeof v.workflow !== 'string') return false
  if (!schemes.some(([s]) => s === v.scheme) || !swimlanes.some(([s]) => s === v.swimlane)) return false
  if (!textArray(v.customCols) || !v.customCols.every((s) => customColumns.some(([c]) => c === s)) || (v.scheme === 'custom' && v.customCols.length === 0)) return false
  return textArray(v.conversations) && textArray(v.participants) && ['hideLoadHarness', 'hideTestMarked', 'onlyMetCompleted', 'listView'].every((k) => typeof v[k] === 'boolean')
}
const boardList = (v: unknown): v is OpsProjection[] => Array.isArray(v) && v.length > 0 && v.every(isProjection) && new Set(v.map((b) => b.id)).size === v.length
const surface = (s: unknown): s is OpsSurfaceKey => typeof s === 'string' && (/^board:[a-zA-Z0-9_-]+$/.test(s) || ['conv', 'surface:needs_you', 'surface:machines', 'surface:external'].includes(s))
/** Same shape as P0's readOpsLayout; no tree or PANES widening. */
export function fromLayout(v: unknown): OpsLayout | null {
  if (object(v) && !onlyKeys(v, ['arr', 'side', 'recededSlot', 'primary', 'surfaces', 'paneSizes', 'paneListViewOverride'])) return null
  if (!object(v) || !['one', 'two', 'three'].includes(String(v.arr)) || !['left', 'right'].includes(String(v.side)) || ![null, 'primary', 's1', 's2'].includes(v.recededSlot as null) || !surface(v.primary) || !object(v.surfaces) || !surface(v.surfaces.s1) || !surface(v.surfaces.s2) || !object(v.paneSizes) || !object(v.paneListViewOverride)) return null
  for (const [k, a] of Object.entries(v.paneSizes)) if (!/^(one|two|three):(left|right):[0-3]$/.test(k) || !Array.isArray(a) || a.length < 1 || a.length > 3 || !a.every((n) => typeof n === 'number' && Number.isFinite(n) && n >= 0) || Math.abs(a.reduce((x, y) => x + y, 0) - 100) > .1) return null
  for (const [k, b] of Object.entries(v.paneListViewOverride)) if (!['primary', 's1', 's2'].includes(k) || typeof b !== 'boolean') return null
  return structuredClone(v) as unknown as OpsLayout
}
export function toLayout(v: OpsLayout): OpsLayout { const parsed = fromLayout(v); if (!parsed) throw new Error('Invalid Operations layout.'); return parsed }
export function isConnection(v: unknown): v is OpsConnection {
  if (!object(v) || !onlyKeys(v, ['id', 'name', 'base_url', 'note']) || !id(v.id) || typeof v.name !== 'string' || !v.name.trim() || typeof v.note !== 'string' || typeof v.base_url !== 'string') return false
  try { const u = new URL(v.base_url); return ['http:', 'https:'].includes(u.protocol) && !u.username && !u.password && !u.search && !u.hash }
  catch { return false }
}
const connectionsList = (v: unknown): v is OpsConnection[] => Array.isArray(v) && v.every(isConnection) && new Set(v.map((c) => c.id)).size === v.length
export interface ProjectionLibrary { version: 1; boards: OpsProjection[] }
export interface OpsConfiguration extends ProjectionLibrary { format: 'mentis-operations'; layout: OpsLayout; connections: OpsConnection[] }
export type ConfigurationRead = { state: 'absent' | 'ready'; value: OpsConfiguration; error: null } | { state: 'corrupt'; value: null; error: string }
export type StoragePort = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>
const keys = (brain: string) => [opsStorageKey(brain), `${opsStorageKey(brain)}:layout:v1`, `${opsStorageKey(brain)}:connections:v1`]
const empty = (): OpsConfiguration => ({ format: 'mentis-operations', version: 1, boards: defaultProjections(), layout: structuredClone(OPS_START_LAYOUT), connections: [] })
/** An unreadable library/layout/connection is kept in place, not replaced by defaults. */
export function readConfiguration(brain: string, storage: StoragePort = localStorage): ConfigurationRead {
  try {
    const raw = keys(brain).map((k) => storage.getItem(k)), value = empty()
    if (raw[0] !== null) { const v: unknown = JSON.parse(raw[0]); if (!object(v) || !onlyKeys(v, ['version', 'boards']) || v.version !== 1 || !boardList(v.boards)) throw new Error('Saved projections are invalid.'); value.boards = v.boards }
    if (raw[1] !== null) { const v = fromLayout(JSON.parse(raw[1])); if (!v) throw new Error('Saved Operations layout is invalid.'); value.layout = v }
    if (raw[2] !== null) { const v: unknown = JSON.parse(raw[2]); if (!connectionsList(v)) throw new Error('Saved connections are invalid.'); value.connections = v }
    return { state: raw.every((r) => r === null) ? 'absent' : 'ready', value, error: null }
  } catch (e) { return { state: 'corrupt', value: null, error: `${e instanceof Error ? e.message : 'Saved configuration could not be read.'} Stored values have been preserved.` } }
}
export function parseConfiguration(text: string): OpsConfiguration {
  if (text.length > 2 * 1024 * 1024) throw new Error('Configuration exceeds 2 MB.')
  const v: unknown = JSON.parse(text)
  if (!object(v) || !boardList(v.boards)) throw new Error('Invalid saved projections.')
  // The original export carried arr/side/surfaces but its importer discarded them.
  if (v.version === 4 && !v.format) {
    const layout = fromLayout({ ...structuredClone(OPS_START_LAYOUT), arr: v.arr, side: v.side, surfaces: v.surfaces, primary: `board:${v.boards[0].id}` })
    if (!layout) throw new Error('Invalid prototype layout.')
    return { format: 'mentis-operations', version: 1, boards: v.boards, layout, connections: [] }
  }
  const layout = fromLayout(v.layout)
  if (v.format !== 'mentis-operations' || v.version !== 1 || !layout || !connectionsList(v.connections)) throw new Error('Invalid Operations configuration or unsupported version.')
  return { format: v.format, version: 1, boards: v.boards, layout, connections: v.connections }
}
export const exportLocalLayout = (value: OpsConfiguration) => JSON.stringify(parseConfiguration(JSON.stringify(value)), null, 2)
export function saveConfiguration(brain: string, value: OpsConfiguration, storage: StoragePort = localStorage): string | null {
  const held = readConfiguration(brain, storage)
  if (held.state === 'corrupt') return held.error
  let valid: OpsConfiguration
  try { valid = parseConfiguration(JSON.stringify(value)) } catch (e) { return String((e as Error).message) }
  const names = keys(brain), before: (string | null)[] = []
  try {
    before.push(...names.map((k) => storage.getItem(k)))
    const values = [JSON.stringify({ version: 1, boards: valid.boards }), JSON.stringify(valid.layout), JSON.stringify(valid.connections)]
    names.forEach((k, i) => storage.setItem(k, values[i]))
    return null
  } catch {
    let restored = true
    for (let i = 0; i < before.length; i++) { try { if (before[i] === null) storage.removeItem(names[i]); else storage.setItem(names[i], before[i]!) } catch { restored = false } }
    return restored ? 'The browser could not save Operations configuration. Previous values were restored.' : 'The browser could not save or fully restore Operations configuration. Keep an export before trying again.'
  }
}
export function saveProjection(brain: string, board: OpsProjection, storage: StoragePort = localStorage): string | null {
  const read = readConfiguration(brain, storage)
  if (read.state === 'corrupt') return read.error
  if (!isProjection(board)) return 'Invalid saved projection.'
  const index = read.value.boards.findIndex((b) => b.id === board.id)
  if (index < 0) read.value.boards.push(board); else read.value.boards[index] = board
  return saveConfiguration(brain, read.value, storage)
}
export function cloneProjection(board: OpsProjection, newId = `board-${crypto.randomUUID()}`): OpsProjection { return { ...structuredClone(board), id: newId, name: `${board.name} (Copy)` } }
export function withoutProjection(value: OpsConfiguration, removed: string): OpsConfiguration {
  const next = structuredClone(value)
  if (next.boards.length <= 1) throw new Error('Keep at least one saved projection.')
  next.boards = next.boards.filter((b) => b.id !== removed)
  const fallback: OpsSurfaceKey = `board:${next.boards[0].id}`
  if (next.layout.primary === `board:${removed}`) next.layout.primary = fallback
  for (const slot of ['s1', 's2'] as const) if (next.layout.surfaces[slot] === `board:${removed}`) next.layout.surfaces[slot] = fallback
  return next
}
