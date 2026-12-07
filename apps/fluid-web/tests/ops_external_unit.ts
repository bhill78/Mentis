import { strict as assert } from 'node:assert'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import External, { externalAge, externalFreshness, externalLabel, type ExternalSource, type ExternalSnapshot, type ExternalRecord } from '../src/quiet2/ops/External'

let checks = 0
function check(condition: unknown, label: string) { assert.ok(condition, label); checks++ }
const host = { slot: 's1' as const, totalPanes: 2, side: 'left' as const, onRecede() {}, onClose() {} }
const render = (external?: ExternalSnapshot | null, elapsedSinceRead_s = 0, totalPanes = 2) => renderToStaticMarkup(createElement(External, { ...host, totalPanes, external, elapsedSinceRead_s }))
const commit = 'a'.repeat(40)
function source(adapter: ExternalSource['report']['adapter'], records: ExternalRecord[] = []): ExternalSource {
  return { node_id: 'node-fixture', generation: 3, label: 'Development fixture', age_s: 0, freshness: 'fresh', report: { source_id: adapter, adapter, observed_at: 1700000000, state: 'ready', truncated: false, more: null, records } }
}
const git = source('git_v1', [{ kind: 'git', id: 'lane-fixture', head: commit, detached: true, commit_time: 1700000000, dirty_count: 0 }])
const job = source('job_index_v1', [{ kind: 'job', id: 'job-fixture', status: 'running', basis: 'producer_reported', duration_ms: 0, exit_code: 0, checks: { passed: 5, failed: 0, skipped: 1, errors: 0 }, diagnostic: 'identity_unavailable' }])
const cli = source('cli_index_v1', [{ kind: 'cli', id: 'session-fixture', runtime: 'codex', status: 'running', process: 'denied' }])
const release = source('release_index_v1', [{ kind: 'release', id: 'release-fixture', commit, status: 'installed', basis: 'manifest_present' }])
const fixture: ExternalSnapshot = { format: 1, state: 'ready', sources: [git, job, cli, release] }
const html = render(fixture)
for (const text of ['Outside Mentis Work', 'External Coordinator', 'Coordinator &amp; Development Lanes', 'Node Job Logs &amp; Scripts', 'External CLI Sessions &amp; Releases', 'Builds &amp; Releases', '1 lanes received', 'Oldest receipt: 0s old', 'Commit time', 'Reflog event not collected', 'detached', 'aaaaaaaaaa', '2023-11-14 22:13:20 UTC', 'Dirty tracked files', 'Untracked files', '5 passed · 0 failed · 1 skipped · 0 errors', '0 ms', 'Producer reported', 'Process identity unavailable', 'Reported status', 'Process observation', 'Access denied', 'Installed', 'Manifest present', 'does not establish serving', 'link generation 3', 'informational']) check(html.includes(text), `port / evidence: ${text}`)
check(!html.includes('Inspect Work') && !html.includes('href='), 'external records have no synthetic Work or filesystem destinations')
check((html.match(/1 received/g) ?? []).length === 2 && html.includes('1 received sessions'), 'original job and session count indicators count received metadata')
check((html.match(/<table/g) ?? []).length === 2 && html.includes('q-ext-session') && html.includes('q-chip mono'), 'original lane/job tables, session rows and release chips preserved')
check((html.match(/<details/g) ?? []).length === 4, 'all four record types provide metadata drilldown')
check(!html.includes('<details open'), 'drilldowns start folded')
for (const text of ['Recede ⇥', 'aria-label="Close pane"']) check(html.includes(text), `multipane control ${text}`)
check(!render(fixture, 0, 1).includes('aria-label="Close pane"') && !render(fixture, 0, 1).includes('Recede ⇥'), 'one pane cannot close or recede itself')
check(renderToStaticMarkup(createElement(External, { ...host, slot: 's2', external: fixture })).includes('aria-label="Close pane"'), 'third slot can close')
check(!renderToStaticMarkup(createElement(External, { ...host, slot: 's2', external: fixture })).includes('Recede ⇥'), 'only s1 can recede')
check(renderToStaticMarkup(createElement(External, { ...host, side: 'right', external: fixture })).includes('⇤ Recede'), 'recede reflects edge')
for (const value of [null, undefined, { format: 1, state: 'unavailable' } as const]) {
  const absent = render(value)
  check(absent.includes('External activity unavailable') && absent.includes('Lanes unavailable') && !absent.includes('<table'), 'unavailable is not an empty successful observation')
}
const denied = render({ format: 1, state: 'authorization_required', sources: [git] } as unknown as ExternalSnapshot)
check(denied.includes('owner authorization is required') && !denied.includes('lane-fixture') && !denied.includes('Development fixture') && !denied.includes('1 lanes'), 'authorization boundary suppresses all details, labels and counts')
check(render({ format: 2, state: 'ready', sources: [git] } as unknown as ExternalSnapshot).includes('External activity unavailable'), 'unknown format fails closed')
const empty = render({ format: 1, state: 'ready', sources: [] })
check(empty.includes('Lanes unavailable') && (empty.match(/no source report received/g) ?? []).length === 4, 'missing category is explicitly unavailable')
check(render({ format: 1, state: 'ready', sources: [source('git_v1')] }).includes('No records reported by these sources.'), 'reported empty is distinguished from unavailable')
for (const state of ['denied', 'disabled', 'unsupported', 'malformed', 'timeout', 'unavailable'] as const) {
  const s = structuredClone(git); s.report.state = state
  const h = render({ format: 1, state: 'ready', sources: [s] })
  check(h.includes('Records unavailable; see source status.') && h.includes('Lanes unavailable') && !h.includes('lane-fixture') && !h.includes('1 lanes'), `${state} sources suppress any retained records and do not imply an observed zero`)
}
const stale = render(fixture, 300)
check(stale.includes('Stale · held observation') && stale.includes('5m old') && stale.includes('partial or held'), 'paused/held data ages without another observation')
check(externalFreshness(git, 299) === 'Fresh' && externalFreshness(git, 300).startsWith('Stale'), '300 second freshness boundary')
check(externalFreshness({ ...git, freshness: 'offline' }).startsWith('Offline'), 'link loss immediately marks held observation offline')
check(externalFreshness({ ...git, freshness: 'stale', age_s: 0 }).startsWith('Stale'), 'server staleness cannot be freshened by browser receipt')
check(externalFreshness({ ...git, age_s: null }) === 'Freshness unavailable', 'missing age cannot establish freshness')
for (const n of [null, undefined, NaN, Infinity, -1]) check(externalAge(n) === 'Age unavailable', 'invalid age remains unknown')
for (const [n, word] of [[0, '0s old'], [60, '1m old'], [3600, '1h old'], [86400, '1d old']] as const) check(externalAge(n) === word, 'receipt age units')
const truncated = structuredClone(git); truncated.report.truncated = true; truncated.report.state = 'truncated'; truncated.report.more = null
check(render({ format: 1, state: 'ready', sources: [truncated] }).includes('additional count unknown'), 'truncation never invents a total')
truncated.report.more = 7
check(render({ format: 1, state: 'ready', sources: [truncated] }).includes('7 more'), 'known truncation count shown')
truncated.report.records = Array.from({ length: 23 }, (_, i) => ({ ...git.report.records[0], id: `lane-${i}` }))
const bounded = render({ format: 1, state: 'ready', sources: [truncated] })
check(bounded.includes('20 of 23 received records shown.') && !bounded.includes('lane-22'), 'original 20-lane display bound is disclosed')
const unknown = structuredClone(git)
unknown.report.records = [{ kind: 'git', id: 'unknown', detached: false, head: null, commit_time: null, dirty_count: null }]
check(render({ format: 1, state: 'ready', sources: [unknown] }).includes('Unreported'), 'missing Git fields remain unknown')
const poison = structuredClone(fixture)
Object.assign(poison.sources[0].report.records[0], { path: 'C:\\SECRET_CANARY', last_event: 'SESSION_CANARY', log: 'TOKEN_CANARY', expectation: 'opr-CANARY', transcript: 'PROMPT_CANARY' })
poison.sources[0].label = 'C:\\PRIVATE_CANARY'
poison.sources[1].node_id = '/PRIVATE_CANARY'
const safe = render(poison)
check(!safe.includes('CANARY'), 'extra paths, logs, Work ids, credentials and session contents never serialize into DOM')
for (const label of ['C:\\private', '/home/private', 'https://private', '<script>', 'control\nline', '\u202eevil']) check(externalLabel(label) === 'Configured source', 'unsafe label suppressed')
check(externalLabel('Configured Linux node') === 'Configured Linux node', 'admitted human label retained')
console.log(`ops_external_unit: ${checks} passed, 0 failed, 0 skipped, 0 errors`)
