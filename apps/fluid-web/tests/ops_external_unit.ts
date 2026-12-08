import { strict as assert } from 'node:assert'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import External, { ExternalSummary, externalAge, externalAgo, externalFreshness, externalLabel, externalLaneCount, type ExternalSource, type ExternalSnapshot, type ExternalRecord, type ExternalMachine } from '../src/quiet2/ops/External'
import OpsPlace from '../src/quiet2/ops/OpsPlace'
import Monitor from '../src/quiet2/ops/Monitor'
import Filters from '../src/quiet2/ops/Filters'
import { opsPreset, type OpsSnapshot } from '../src/quiet2/ops/contract'

let checks = 0
function check(condition: unknown, label: string) { assert.ok(condition, label); checks++ }
const host = { slot: 's1' as const, totalPanes: 2, side: 'left' as const, onRecede() {}, onClose() {} }
const NOW = 1700000000 + 86400
const render = (external?: ExternalSnapshot | null, elapsedSinceRead_s = 0, totalPanes = 2) => renderToStaticMarkup(createElement(External, { ...host, totalPanes, external, elapsedSinceRead_s, now_s: NOW }))
const commit = 'a'.repeat(40)
function source(adapter: ExternalSource['report']['adapter'], records: ExternalRecord[] = [], machine = 'Legion WSL'): ExternalSource {
  return { node_id: 'node-fixture', machine, label: 'Lanes', age_s: 0, freshness: 'fresh', report: { source_id: adapter, adapter, observed_at: 1700000000, state: 'ready', truncated: false, more: null, records } }
}
const lane = (id: string, moved_at: number | null, extra: Partial<Extract<ExternalRecord, { kind: 'git' }>> = {}): ExternalRecord => ({ kind: 'git', id, branch: null, head: commit, detached: true, moved_at, last_action: 'checkout', ...extra })
const git = source('git_v1', [lane('lane-fixture', 1700000000)])
const job = source('job_index_v1', [{ kind: 'job', id: 'job-fixture', status: 'running', basis: 'producer_reported', duration_ms: 0, exit_code: 0, checks: { passed: 5, failed: 0, skipped: 1, errors: 0 }, diagnostic: 'identity_unavailable', updated_at: NOW - 120 }], 'Legion Windows')
const cli = source('cli_index_v1', [{ kind: 'cli', id: 'session-fixture', runtime: 'codex', status: 'running', process: 'denied', version: '2.1.300', updated_at: NOW - 30 }])
const release = source('release_index_v1', [{ kind: 'release', id: 'release-fixture', commit, status: 'installed', basis: 'manifest_present', updated_at: NOW - 7200 }])
const machines: ExternalMachine[] = [
  { node_id: 'local', machine: 'Mentis Server Host', linked: true, state: 'not_configured', age_s: null, freshness: 'unknown' },
  { node_id: 'node-fixture', machine: 'Legion WSL', flavour: 'posix', linked: true, state: 'reported', age_s: 12, freshness: 'fresh' },
  { node_id: 'node-old', machine: 'R7', linked: true, state: 'unknown', age_s: null, freshness: 'unknown' },
  { node_id: 'node-gone', machine: 'node-gone', linked: false, state: 'offline', age_s: null, freshness: 'unknown' },
]
const fixture: ExternalSnapshot = { format: 1, state: 'ready', sources: [git, job, cli, release], machines }
const html = render(fixture)
for (const text of ['Outside Mentis Work', 'External Coordinator', 'Coordinator &amp; Development Lanes', 'Node Job Logs &amp; Scripts', 'External CLI Sessions &amp; Releases', 'Builds &amp; Releases', '1 lanes', 'Oldest receipt: 0s old', 'Updated', 'Last event', 'checkout', 'detached', 'aaaaaaaaaa', '1d ago', '2m ago', '2h ago', '2023-11-14 22:13:20 UTC', 'Not listed · no dirty count claimed', '5 passed · 0 failed · 1 skipped · 0 errors', '0 ms', 'Producer reported', 'Process identity unavailable', 'Reported status', 'Process observation', 'Access denied', 'Installed', 'Manifest present', 'does not establish serving', 'informational', '2.1.300', 'Legion Windows', 'Legion WSL']) check(html.includes(text), `port / evidence: ${text}`)
check(!html.includes('Inspect Work') && !html.includes('href='), 'external records have no synthetic Work or filesystem destinations')
check((html.match(/1 received/g) ?? []).length === 3 && html.includes('1 received sessions'), 'lane, job and session indicators count received metadata')
check((html.match(/<details/g) ?? []).length === 4, 'all four record types provide metadata drilldown')
check(!html.includes('<details open'), 'drilldowns start folded')
// Per machine: how each reported, never a zero for one that did not.
for (const text of ['Machines reporting external activity', 'Mentis Server Host', 'No external-activity root configured', 'Unknown · this machine reports no external activity', 'Not linked · nothing held', 'Fresh · 12s old', 'Linux']) check(html.includes(text), `machine standing: ${text}`)
check(render({ ...fixture, machines: [{ ...machines[1], age_s: 400, freshness: 'stale' }] }).includes('Stale · held observation · 6m old'), 'a stale machine report says it is held')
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
check(denied.includes('owner authorization is required') && !denied.includes('lane-fixture') && !denied.includes('Legion') && !denied.includes('1 lanes'), 'authorization boundary suppresses all details, labels and counts')
check(render({ format: 2, state: 'ready', sources: [git] } as unknown as ExternalSnapshot).includes('External activity unavailable'), 'unknown format fails closed')
const empty = render({ format: 1, state: 'ready', sources: [] })
check(empty.includes('Lanes unavailable') && (empty.match(/no source report received/g) ?? []).length === 4, 'missing category is explicitly unavailable')
check(render({ format: 1, state: 'ready', sources: [source('git_v1')] }).includes('No records reported by these sources.'), 'reported empty is distinguished from unavailable')
for (const state of ['denied', 'disabled', 'unsupported', 'malformed', 'timeout', 'unavailable'] as const) {
  const s = structuredClone(git); s.report.state = state
  const h = render({ format: 1, state: 'ready', sources: [s] })
  check(h.includes('Records unavailable; see source status.') && !h.includes('lane-fixture') && !h.includes('1 lanes'), `${state} sources suppress any retained records`)
}
check(render({ format: 1, state: 'ready', sources: [{ ...structuredClone(git), report: { ...git.report, state: 'unavailable', records: [] } }] }).includes('Not exported on this machine'), 'an export a machine does not have says so')
const withMissing = render({ format: 1, state: 'ready', sources: [git, { ...structuredClone(git), node_id: 'local', machine: 'Mentis Server Host', report: { ...git.report, state: 'unavailable', records: [] } }] })
check(withMissing.includes('1 lanes') && !withMissing.includes('partial or held'), 'a machine that exports no lanes does not make the lanes partial')
const stale = render(fixture, 300)
check(stale.includes('Stale · held observation') && stale.includes('5m old') && stale.includes('partial or held'), 'paused/held data ages without another observation')
check(externalFreshness(git, 299) === 'Fresh' && externalFreshness(git, 300).startsWith('Stale'), '300 second freshness boundary')
check(externalFreshness({ ...git, freshness: 'offline' }).startsWith('Offline'), 'link loss immediately marks held observation offline')
check(externalFreshness({ ...git, freshness: 'stale', age_s: 0 }).startsWith('Stale'), 'server staleness cannot be freshened by browser receipt')
check(externalFreshness({ ...git, age_s: null }) === 'Freshness unavailable', 'missing age cannot establish freshness')
for (const n of [null, undefined, NaN, Infinity, -1]) check(externalAge(n) === 'Age unavailable', 'invalid age remains unknown')
for (const [n, word] of [[0, '0s old'], [60, '1m old'], [3600, '1h old'], [86400, '1d old']] as const) check(externalAge(n) === word, 'receipt age units')
for (const [at, word] of [[NOW + 3600, 'time ahead of this clock'], [NOW, 'just now'], [NOW - 90, '1m ago'], [NOW - 7200, '2h ago'], [NOW - 3 * 86400, '3d ago'], [null, '—'], [-5, '—']] as const) check(externalAgo(at, NOW) === word, `relative time ${word}`)
const truncated = structuredClone(git); truncated.report.truncated = true; truncated.report.state = 'truncated'; truncated.report.more = null
check(render({ format: 1, state: 'ready', sources: [truncated] }).includes('additional count unknown'), 'truncation never invents a total')
truncated.report.more = 7
check(render({ format: 1, state: 'ready', sources: [truncated] }).includes('Truncated · 1 of 8 · 7 more'), 'known truncation shows N of M')
// The original shows 20 lanes, newest first; the rest are disclosed, never dropped silently.
truncated.report.records = Array.from({ length: 23 }, (_, i) => lane(`lane-${i}`, 1700000000 + i))
const bounded = render({ format: 1, state: 'ready', sources: [truncated] })
check(bounded.includes('20 of 23 received records shown.') && bounded.includes('lane-22') && !bounded.includes('>lane-0<') && !bounded.includes('>lane-2<'), 'newest 20 lanes shown, the bound disclosed')
check(bounded.indexOf('lane-22') < bounded.indexOf('lane-21') && bounded.indexOf('lane-21') < bounded.indexOf('lane-20'), 'lanes newest first')
const unknown = structuredClone(git)
unknown.report.records = [{ kind: 'git', id: 'unknown', branch: 'feat/x', head: null, detached: false, moved_at: null, last_action: null }]
const u = render({ format: 1, state: 'ready', sources: [unknown] })
check(u.includes('feat/x') && !u.includes('>detached<') && u.includes('Unreported'), 'a branch lane shows its branch; missing Git fields remain unknown')
const coord = structuredClone(git); coord.report.records = [lane('coord', 1)]
check(render({ format: 1, state: 'ready', sources: [coord] }).includes('>coord</span>'), 'the coordinator lane is marked as in the original')
const poison = structuredClone(fixture)
Object.assign(poison.sources[0].report.records[0], { path: 'C:\\SECRET_CANARY', last_event: 'SESSION_CANARY', log: 'TOKEN_CANARY', expectation: 'opr-CANARY', transcript: 'PROMPT_CANARY', last_action: 'checkout: MESSAGE_CANARY', branch: '../BRANCH_CANARY\n' })
poison.sources[0].label = 'C:\\PRIVATE_CANARY'
poison.sources[0].machine = 'C:\\MACHINE_CANARY'
poison.sources[1].node_id = '/PRIVATE_CANARY'
poison.sources[1].machine = undefined
const safe = render(poison)
check(!safe.includes('CANARY'), 'extra paths, logs, Work ids, credentials, messages and session contents never serialize into DOM')
for (const label of ['C:\\private', '/home/private', 'https://private', '<script>', 'control\nline', '\u202eevil']) check(externalLabel(label) === 'Configured source', 'unsafe label suppressed')
check(externalLabel('Configured Linux node') === 'Configured Linux node', 'admitted human label retained')
// The lane count the signal strip shows: across machines, null when none reported lanes.
check(externalLaneCount(fixture) === 1, 'lane count')
check(externalLaneCount({ ...fixture, sources: [git, { ...structuredClone(git), node_id: 'node-two', report: { ...git.report, records: [lane('a', 1), lane('b', 2)] } }] }) === 3, 'lanes summed across machines')
for (const value of [null, undefined, { format: 1, state: 'unavailable' } as const, { format: 1, state: 'ready', sources: [job] } as ExternalSnapshot, { format: 1, state: 'ready', sources: [{ ...structuredClone(git), report: { ...git.report, state: 'denied', records: [] } }] } as ExternalSnapshot]) check(externalLaneCount(value) === null, 'no lanes reported is not zero lanes')
// The Monitor's tile and the signal strip, the rail and the dock open the External surface.
const summary = renderToStaticMarkup(createElement(ExternalSummary, { external: fixture }))
check(summary.includes('1 lanes · 1 job records · 1 CLI sessions · 1 releases') && summary.includes('1 of 4 machines reporting'), 'monitor tile counts received records per kind')
check(renderToStaticMarkup(createElement(ExternalSummary, { external: { format: 1, state: 'ready', sources: [], machines: [] } })).includes('— lanes · — job records'), 'monitor tile never says zero for an unreported kind')
check(renderToStaticMarkup(createElement(ExternalSummary, { external: null })).includes('External activity unavailable'), 'monitor tile without a snapshot')
const snapshot = { meta: { fetched_at: '', instance_id: 'x', instance_name: 'X', brain_id: 'b', brain_name: 'b', instance_reachable: true, window: '48h', warnings: [], limitations: [] }, mentis: { items: [], conversations: [] }, external: fixture } as unknown as OpsSnapshot
const monitor = renderToStaticMarkup(createElement(Monitor, { snapshot, onInspect() {}, onBack() {}, externalActivity: createElement(ExternalSummary, { external: snapshot.external }) }))
check(monitor.includes('External Coordinator Activity') && monitor.includes('1 of 4 machines reporting'), 'monitor shows the external tile')
const strip = renderToStaticMarkup(createElement(Filters, { snapshot, filters: { search: '', participant: '', waitFilter: '', window: '48h', hideLoadHarness: true }, onFilters() {}, onOpenSurface() {}, externalLanes: externalLaneCount(fixture) }))
check(strip.includes('<b>1 lanes</b> External') && !strip.includes('No machine has reported lanes'), 'signal strip shows lanes received')
check(renderToStaticMarkup(createElement(Filters, { snapshot, filters: { search: '', participant: '', waitFilter: '', window: '48h', hideLoadHarness: true }, onFilters() {}, onOpenSurface() {}, externalLanes: null })).includes('No machine has reported lanes'), 'signal strip without lanes says why')
const place = renderToStaticMarkup(createElement(OpsPlace, { brainKey: 'ext-unit', brand: 'Mentis', mode: 'workspace', onMode() {}, onExit() {}, conversation: () => 'Conversation', onOpenConversation() {}, layout: opsPreset('full_kanban'), onLayout() {} }))
check(/aria-label="External Coordinator"(?![^>]*disabled)/.test(place) && !place.includes('pending owner decision'), 'the rail place opens External')
check(/<button class="q-gdock-btn">External<\/button>/.test(place), 'the dock button opens External')
check(render({ ...fixture, truncated: true, omitted_sources: 2 }).includes('2 external source report(s) left out'), 'a snapshot that left sources out says so')
check(externalFreshness({ ...git, freshness: 'unknown', age_s: null }) === 'Freshness unavailable', 'unknown data age is never fresh')
console.log(`ops_external_unit: ${checks} passed, 0 failed, 0 skipped, 0 errors`)
