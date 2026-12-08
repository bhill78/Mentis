/* Live-verification fixes on TEST (TEST-LIVE-OPS.md, 2026-12-07): D-1 first-read retry, D-2 status
   in every pane, D-3 no misleading text before the first snapshot, D-6/D-7 rails. */
import assert from 'node:assert/strict'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import Board, { defaultBoard } from '../src/quiet2/ops/Board'
import Monitor from '../src/quiet2/ops/Monitor'
import OpsPlace from '../src/quiet2/ops/OpsPlace'
import OpsStatus from '../src/quiet2/ops/OpsStatus'
import { opsPreset, type OpsSnapshot, type OpsWorkItem } from '../src/quiet2/ops/contract'
import { opsFreshness, opsStatus, type SourceView } from '../src/quiet2/ops/notes'
import { OpsPoller, OpsReadError, firstReadBackoffMs } from '../src/quiet2/ops/poller'
import { defaultProjections } from '../src/quiet2/ops/projections'
import { attentionConversations, railConversations } from '../src/quiet2/ops/rail'
import { leftNeedsYou, stillOwed } from '../src/quiet2/ops/answered'

let checks = 0
const eq = (a: unknown, b: unknown, why?: string) => { assert.deepEqual(a, b, why); checks++ }
const ok = (v: unknown, why?: string) => { assert.ok(v, why); checks++ }
const has = (text: string, part: string) => { assert.ok(text.includes(part), `${part} not in ${text.slice(0, 600)}`); checks++ }
const item = (id: string, extra: Partial<OpsWorkItem> = {}): OpsWorkItem => ({ expectation: id, title: `Work ${id}`, column: 'pending', column_reason: '', wait_category: 'queued_parked', wait_label: 'Queued', stage: 'not_started', state_duration: null, is_stale_work: false, workflows: [], ...extra })
const snap = (items: OpsWorkItem[] = [], extra: Partial<OpsSnapshot['meta']> = {}): OpsSnapshot => ({ meta: { fetched_at: new Date(1_000_000).toISOString(), instance_id: 'fx', instance_name: 'Fixture', brain_id: 'fx', brain_name: 'Fixture', instance_reachable: true, window: '48h', warnings: [], limitations: [], ...extra }, mentis: { items, conversations: [] } })
function clock() {
  let now = 0, next = 1
  const timers = new Map<number, { fn: () => void; at: number }>()
  return {
    now: () => now, timers,
    setTimer: (fn: () => void, ms: number) => { const id = next++; timers.set(id, { fn, at: now + ms }); return id },
    clearTimer: (id: unknown) => { timers.delete(id as number) },
    advance(ms: number) { now += ms; for (const [id, t] of [...timers.entries()].sort((a, b) => a[1].at - b[1].at)) if (t.at <= now && timers.has(id)) { timers.delete(id); t.fn() } },
  }
}
const settle = () => new Promise((r) => setTimeout(r, 0))
const busy = () => Promise.reject(new OpsReadError('Operations read failed (HTTP 503). Mentis is busy.', 503, 'Busy'))

// ---- D-1: a busy FIRST read is retried by itself with bounded backoff, never paused empty ----
eq([0, 1, 2, 3, 4, 5, 9].map(firstReadBackoffMs), [2000, 4000, 8000, 16000, 30000, 30000, 30000])
{
  const c = clock()
  let calls = 0, hidden = false
  const answers: (() => Promise<OpsSnapshot>)[] = [busy, busy, () => new Promise<OpsSnapshot>(() => {}), busy]
  const p = new OpsPoller({ load: () => { calls++; return (answers.shift() ?? (() => Promise.resolve(snap([item('opr-1')]))))() }, now: c.now, setTimer: c.setTimer, clearTimer: c.clearTimer, hidden: () => hidden })
  p.start(); await settle()
  eq(calls, 1); eq(p.paused, false, 'not paused with nothing to show'); eq(p.current.guardReason, null)
  eq(p.current.retryAt, 2000, 'retry in 2 s'); ok(p.current.error?.includes('busy'))
  c.advance(2000); await settle()
  eq(calls, 2); eq(p.current.retryAt, 2000 + 4000, 'then 4 s')
  c.advance(4000); await settle()
  eq(calls, 3, 'third attempt hangs')
  c.advance(20_000); await settle()
  eq(p.current.error, 'Operations read timed out.'); eq(p.paused, false, 'a timed-out first read is retried too')
  eq(p.current.retryAt, c.now() + 8000)
  // Hidden while waiting: the retry waits for the tab, then happens on return.
  hidden = true; p.setHidden(true)
  c.advance(8000); await settle()
  eq(calls, 3); eq(p.current.due, true)
  hidden = false; p.setHidden(false); await settle()
  eq(calls, 4, 'retried on return'); eq(p.current.retryAt, c.now() + 16000)
  // "Retry now" reads at once.
  p.refresh(); await settle()
  eq(calls, 5); eq(p.current.snapshot?.mentis.items[0].expectation, 'opr-1')
  eq(p.current.retries, 0); eq(p.current.retryAt, null); eq(p.current.error, null)
  ok(p.current.nextRefreshAt !== null, 'ordinary cadence once data exists')
  // With data, a Busy read keeps the data and pauses with Resume, as before.
  answers.push(busy)
  p.refresh(); await settle()
  eq(p.paused, true); eq(p.current.retryAt, null); eq(p.current.snapshot?.mentis.items[0].expectation, 'opr-1')
  p.dispose()
}

// ---- D-2: every pane says what the source is doing whenever it is not live ----
const base: SourceView = { snapshot: null, error: null, paused: false, guardReason: null, retryAt: null, loading: true, readStartedAt: 0, readAt: null, now: 1000 }
eq(opsStatus(base), { kind: 'loading', text: 'Reading the Operations snapshot…', action: null })
eq(opsStatus({ ...base, now: 7000 })?.text, 'Reading the Operations snapshot… (7s)', 'a slow first read is counted')
eq(opsStatus({ ...base, loading: false, error: 'Operations read failed (HTTP 503).', retryAt: 5000, now: 1000 }), { kind: 'retrying', text: 'Operations read failed (HTTP 503). Retrying in 4s.', action: 'Retry now' })
eq(opsStatus({ ...base, loading: false, paused: true, manualPause: true })?.action, 'Resume')
const withData = { ...base, snapshot: snap(), loading: false, readStartedAt: null, readAt: 0, now: 12_000 }
eq(opsStatus(withData), null, 'live: nothing to say')
eq(opsStatus({ ...withData, error: 'Operations read failed (HTTP 503).', paused: true, guardReason: 'the server was busy' })?.action, 'Resume')
has(opsStatus({ ...withData, error: 'Operations read failed (HTTP 503).', paused: true, guardReason: 'the server was busy' })!.text, 'Showing the last snapshot, read 12s ago')
eq(opsStatus({ ...withData, paused: true, manualPause: true }), { kind: 'paused', text: 'Auto-refresh paused; showing the snapshot read 12s ago.', action: 'Resume' })
// The Monitor carries the same line and its button.
const status = renderToStaticMarkup(createElement(OpsStatus, { view: { ...base, loading: false, error: 'Operations read failed (HTTP 503).', retryAt: 5000 }, onAction: () => {} }))
has(status, 'data-ops-status="retrying"'); has(status, '>Retry now</button>')
eq(renderToStaticMarkup(createElement(OpsStatus, { view: withData, onAction: () => {} })), '', 'nothing when live')
const monitor = renderToStaticMarkup(createElement(Monitor, { snapshot: null, onInspect: () => {}, onBack: () => {}, status: createElement(OpsStatus, { view: { ...base, loading: false, paused: true, manualPause: true }, onAction: () => {} }) }))
has(monitor, 'Auto-refresh paused; no Operations snapshot has been read yet.'); has(monitor, '>Resume</button>')

// ---- D-3: before the first snapshot nothing claims Offline, disconnection or a generic Brain ----
eq(opsFreshness(null, 0, false, 'Operations read failed (HTTP 503).'), { label: 'Busy · retrying', tone: 'connecting' })
eq(opsFreshness(null, 0, false, null), { label: 'Loading…', tone: 'connecting' })
eq(opsFreshness(snap([], { instance_reachable: false }), 1_000_000, false, null).label, 'Offline', 'Offline only when the server says the instance is unreachable')
const board = renderToStaticMarkup(createElement(Board, { slot: 'primary', surface: 'board:board-sdlc-default', snapshot: null, filters: { search: '', participant: '', waitFilter: '', window: '48h', hideLoadHarness: true }, projection: defaultBoard, listView: false, totalPanes: 1, onInspect: () => {}, onOpenConversation: () => {}, onRecede: () => {}, onClose: () => {} }))
has(board, 'Reading the Operations snapshot…'); eq(board.includes('not connected'), false)
const place = (extra: Record<string, unknown> = {}) => renderToStaticMarkup(createElement(OpsPlace, { brainKey: 'live-unit', brand: 'Mentis', mode: 'workspace', onMode: () => {}, onExit: () => {}, conversation: () => 'Conversation', onOpenConversation: () => {}, layout: opsPreset('full_kanban'), onLayout: () => {}, projections: defaultProjections(), snapshot: null, ...extra }))
const empty = place()
eq(empty.includes('Current Brain'), false); has(empty, 'Loading…')

// ---- D-6: an empty board's rail marker is faint ----
const boards = defaultProjections()
const marked = place({ snapshot: snap(), boardCounts: Object.fromEntries(boards.map((b, i) => [b.id, i === 0 ? 4 : 0])) })
ok(new RegExp(`class="q-marker current"[^>]*data-board-marker="${boards[0].id}"`).test(marked), 'the open board with Work is current, not idle')
ok(new RegExp(`class="q-marker idle"[^>]*data-board-marker="${boards[1].id}"`).test(marked), 'an empty board is idle (faint)')

// ---- D-7: conversations holding owner decisions or moving Work stay on the rail ----
const convs = Array.from({ length: 20 }, (_, i) => ({ id: `c${i}`, name: `C${i}`, work_count: 1, last_activity_ts: 100 - i }))
const s = snap([item('w-owner', { wait_category: 'owner_intervention', origin: { conversation: 'c18' } }), item('w-dev', { column: 'in_development', wait_category: 'queued_parked', origin: { conversation: 'c19' } }), item('w-lh', { wait_category: 'active_execution', is_load_harness: true, origin: { conversation: 'c17' } })])
s.mentis.needs_you_hygiene = { total: 1, bucket_counts: { actionable: 1 }, buckets: { actionable: [{ conversation: 'c16' }] } }
const attention = attentionConversations(s)
eq([...attention].sort(), ['c16', 'c18', 'c19'], 'owner decision, Needs You row and In Development; load-harness moving work does not count')
const rail = railConversations(convs, true, 16, attention).map((c) => c.id)
eq(rail.slice(0, 3), ['c16', 'c18', 'c19'], 'first, by recency among themselves'); eq(rail.length, 16)
eq(rail.slice(3, 6), ['c0', 'c1', 'c2'], 'then recency')
eq(railConversations(convs, true).map((c) => c.id).includes('c18'), false, 'before: lost by recency alone')

// ---- D-5: an ask answered in the inspector is never offered as owed again before the next read ----
{
  const shown = new Set(['opr-d1', 'opr-d2'])
  const now = new Set(['opr-d2'])
  eq(leftNeedsYou(shown, now), ['opr-d1'], 'the answered ask is the one that left Needs You')
  eq(leftNeedsYou(now, now), [], 'nothing answered, nothing to do')
  const owed = [{ expectation: 'opr-d1', expects: 'decision' }, { expectation: 'opr-r9', expects: 'request' }]
  // Before: the snapshot's owed list still names opr-d1 (it is read up to 30 s later).
  eq(stillOwed(owed, now, new Set()).map((r) => r.expectation), ['opr-d1', 'opr-r9'])
  eq(stillOwed(owed, now, new Set(['opr-d1'])).map((r) => r.expectation), ['opr-r9'], 'answered here: not offered again')
  eq(stillOwed(owed, new Set(['opr-r9']), new Set(['opr-d1'])), [], 'answerable through Needs You: shown there, not twice')
}
const inspectorSource = (await import('node:fs')).readFileSync(new URL('../src/quiet2/ops/Inspector.tsx', import.meta.url), 'utf8')
ok(/if \(gone\.length\) \{[\s\S]*answeredRef\.current\?\.\(\)/.test(inspectorSource), 'the inspector tells its host when an ask is answered')
const workspaceSource = (await import('node:fs')).readFileSync(new URL('../src/quiet2/ops/OpsWorkspace.tsx', import.meta.url), 'utf8')
ok(workspaceSource.includes('onAnswered={source.refresh}'), 'and the host reads the board again at once')

console.log(`ops_live_unit: ${checks} passed, 0 failed, 0 skipped, 0 errors`)
