import assert from 'node:assert/strict'
import { detailSummary, filterWorkItems, itemWorkflows, matchesGlobalFilters, matchesProjection, mergedDetail, searchHaystack } from '../src/quiet2/ops/filter'
import { formatDuration, formatRelative, loadWorkDetail } from '../src/quiet2/ops/Inspector'
import type { OpsFilters, OpsProjection, OpsWorkItem } from '../src/quiet2/ops/contract'

let checks = 0
const eq = (a: unknown, b: unknown, label: string) => { assert.deepEqual(a, b, label); checks++ }
const item: OpsWorkItem = {
  expectation: 'opr-needle', title: 'Fix refresh', stage: 'building', stage_words: 'Making progress', state: 'in-flight', column: 'in_development', column_reason: 'active run', wait_category: 'active_execution', wait_label: 'Active', waiting_for: 'Compiler', agents: ['Builder', 'Caretaker'],
  origin: { conversation: 'ent-c', conversation_name: 'Migration' }, workflows: ['Software change'], state_duration: { seconds: 30, basis: 'last_activity_at' }, is_stale_work: false,
  matched_jobs: [{ node: 'node-xyz', node_label: 'Desktop' }], detail: { runtimes: ['codex'], models: [{ model: 'gpt-test' }] },
}
const filters: OpsFilters = { search: '', participant: '', waitFilter: '', hideLoadHarness: true, window: '48h' }
const board: OpsProjection = { id: 'b', name: 'Board', scheme: 'sdlc', customCols: [], swimlane: 'none', workflow: '', conversations: [], participants: [], hideLoadHarness: false, hideTestMarked: false, onlyMetCompleted: false, listView: false }

for (const term of ['opr-needle', 'REFRESH', 'building', 'progress', 'in-flight', 'active', 'compiler', 'builder', 'migration', 'software', 'node-xyz', 'desktop', 'codex', 'gpt-test']) {
  eq(matchesGlobalFilters(item, { ...filters, search: ` ${term} ` }), true, `source haystack includes ${term}`)
}
eq(matchesGlobalFilters(item, { ...filters, search: 'unmatched' }), false, 'no match')
eq(matchesGlobalFilters(item, { ...filters, search: '  ' }), true, 'blank search')
eq(matchesGlobalFilters(item, { ...filters, participant: 'Caretaker', waitFilter: 'active_execution', search: 'refresh' }), true, 'owner, wait and search compose')
eq(matchesGlobalFilters(item, { ...filters, participant: 'Someone' }), false, 'unknown owner excluded')
eq(matchesGlobalFilters(item, { ...filters, participant: 'builder' }), false, 'owner alias identity is exact')
eq(matchesGlobalFilters(item, { ...filters, waitFilter: 'review_waiting' }), false, 'other wait excluded')
eq(matchesGlobalFilters({ ...item, is_load_harness: true }, filters), false, 'global load harness hide')
eq(matchesGlobalFilters({ ...item, is_load_harness: true }, { ...filters, hideLoadHarness: false }), true, 'global harness reveal')
eq(matchesGlobalFilters({ ...item, detail: undefined, agents: undefined, matched_jobs: undefined, origin: undefined, workflows: undefined }, filters), true, 'sparse item safe')
eq(searchHaystack({ ...item, origin: { conversation: 'ent-c' } }, [{ id: 'ent-c', name: 'Fallback conversation' }]).includes('fallback conversation'), true, 'native conversation lookup')
eq(matchesProjection(item, { ...board, conversations: ['ent-c'], participants: ['Caretaker'], workflow: 'Software change' }), true, 'projection filters compose')
eq(matchesProjection(item, { ...board, conversations: ['ent-other'] }), false, 'conversation allow-list')
eq(matchesProjection(item, { ...board, participants: ['Nobody'] }), false, 'participant allow-list')
eq(matchesProjection(item, { ...board, workflow: '__none__' }), false, 'unnamed sentinel excludes named workflow')
eq(matchesProjection({ ...item, workflows: [] }, { ...board, workflow: '__none__' }), true, 'unnamed sentinel keeps general work')
eq(matchesProjection(item, { ...board, workflow: 'Different' }), false, 'workflow identity exact')
eq(matchesProjection({ ...item, is_load_harness: true }, { ...board, hideLoadHarness: true }), false, 'board harness hide')
eq(matchesProjection({ ...item, is_test_marked: true }, { ...board, hideTestMarked: true }), false, 'explicit test hide')
eq(matchesProjection(item, { ...board, hideTestMarked: true }), true, 'unmarked preserved')
eq(matchesProjection(item, { ...board, scheme: 'custom', customCols: ['active_execution'] }), true, 'custom selected category')
eq(matchesProjection(item, { ...board, scheme: 'custom', customCols: ['review_waiting'] }), false, 'custom known category excluded')
eq(matchesProjection(item, { ...board, scheme: 'custom', customCols: ['future_column'] }), true, 'source invalid custom catalogue fallback')
eq(matchesProjection({ ...item, wait_category: 'future_category' }, { ...board, scheme: 'custom', customCols: ['active_execution'] }), true, 'unknown category retained for Other')
eq(matchesProjection({ ...item, column: 'completed', objective_met: false }, { ...board, onlyMetCompleted: true }), true, 'completed-only filter belongs to column owner')
eq(filterWorkItems([item, { ...item, expectation: 'opr-second', agents: ['Other'] }], { ...filters, participant: 'Builder' }, board).map((i) => i.expectation), ['opr-needle'], 'shared board global filter')

const raw = { expectation: item.expectation, agents_detail: [{ alias: 'Builder', executions: [{ runtime: 'codex', execution: 'ex-1', state: 'failed' }, { runtime: 'codex', execution: 'ex-2' }] }], workflow: { current: [{ name: 'Porting' }, { name: null }] }, lineage: { tokens_by_model: [{ model: 'm', tokens: { total: 0 } }], time: { execution_s: 0, waiting_s: null, elapsed_s: 12 }, members: [{ role: 'review', request: 'opr-child' }] }, detached: [{ operation: 'job-1', report: { because: 'exit 2' } }] }
const summary = detailSummary(raw)
eq(summary.runtimes, ['codex'], 'native runtimes deduplicated')
eq((summary.executions_list as unknown[]).length, 2, 'native executions flattened')
eq(summary.workflow_names, ['Porting'], 'native workflow names')
eq(summary.models, raw.lineage.tokens_by_model, 'native tokens_by_model array retained')
eq(summary.timing, raw.lineage.time, 'null waiting is not converted to zero')
eq(summary.members, raw.lineage.members, 'lineage children retained')
eq((summary.detached as Record<string, unknown>[])[0].report_because, 'exit 2', 'detached report reason')
eq(detailSummary({ summary: { runtimes: ['source'] } }).runtimes, ['source'], 'source summary envelope')
eq(itemWorkflows({ ...item, detail: { workflow_names: ['Detail workflow'] } }), ['Detail workflow'], 'enriched workflows win')
eq(mergedDetail({ ...item, detail: { runtimes: [], outcome: 'slim' } }, { runtimes: ['full'], outcome: 'enriched', timing: { waiting_s: 8 } }).outcome, 'enriched', 'slim refresh cannot clobber full detail')
eq(mergedDetail(item, raw).runtimes, ['codex'], 'native enrichment merges')
eq(mergedDetail(item).models, [{ model: 'gpt-test' }], 'snapshot detail remains available before fetch')
eq(detailSummary(null), {}, 'missing detail safe')
for (const [value, expected] of [[null, '—'], [0, '0s'], [69, '1m 9s'], [3600, '1h'], [9000, '2h 30m'], [176400, '2d 1h']] as const) eq(formatDuration(value), expected, `duration ${value}`)
eq(formatRelative('2026-12-07T14:00:00', Date.parse('2026-12-07T15:00:00Z')), '1h ago', 'naive timestamp is UTC')
eq(formatRelative(1796652000, Date.parse('2026-12-07T15:00:00Z')), '1h ago', 'epoch seconds')

const originalFetch = globalThis.fetch
try {
  let request: { path?: string; headers?: HeadersInit; signal?: AbortSignal | null } = {}
  globalThis.fetch = (async (path: RequestInfo | URL, init?: RequestInit) => {
    request = { path: String(path), headers: init?.headers, signal: init?.signal }
    return new Response(JSON.stringify(raw), { status: 200 })
  }) as typeof fetch
  const signal = new AbortController().signal
  eq(await loadWorkDetail('opr-/encoded', signal), raw, 'native work-detail JSON')
  eq(request.path, '/api/work/opr-%2Fencoded', 'expectation encoded in native read')
  eq(new Headers(request.headers).get('X-Mentis-Client'), '1', 'native client header')
  eq(request.signal, signal, 'cancellation carried through')
  for (const [status, body] of [[503, '{}'], [200, '{"error":"denied"}'], [200, '[]'], [200, 'not-json']] as const) {
    globalThis.fetch = (async () => new Response(body, { status })) as typeof fetch
    await assert.rejects(() => loadWorkDetail('opr-error', signal)); checks++
  }
} finally { globalThis.fetch = originalFetch }
console.log(`ops_filter_unit: ${checks} passed, 0 failed, 0 skipped, 0 errors`)
