/* Operations correctness pass (2026-12-07): behaviours restored from the removed src/ops tests
   (REMOVED-TESTS-COVERAGE.md) and the D1-D11 fixes, driven against the ported code. */
import assert from 'node:assert/strict'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import Board, { defaultBoard, type BoardProps } from '../src/quiet2/ops/Board'
import Filters from '../src/quiet2/ops/Filters'
import type { OpsFilters, OpsProjection, OpsSnapshot, OpsWorkItem } from '../src/quiet2/ops/contract'
import { filterWorkItems } from '../src/quiet2/ops/filter'
import { itemMatchesBoard } from '../src/quiet2/ops/columns'
import { defaultProjections, isProjection, newProjection } from '../src/quiet2/ops/projections'
import { boardDisclosure, emptyBoardWords, hiddenWords, historyWords, openOmittedWords, opsFreshness, readFailureWords, shownByMembership } from '../src/quiet2/ops/notes'
import { OpsPoller, OpsReadError, type PollerState } from '../src/quiet2/ops/poller'
import { loadOpsSnapshot } from '../src/quiet2/ops/source'
import Monitor, { monitorTiming } from '../src/quiet2/ops/Monitor'
import { markerWidth, railConversations } from '../src/quiet2/ops/rail'

let checks = 0
const eq = (a: unknown, b: unknown, why?: string) => { assert.deepEqual(a, b, why); checks++ }
const ok = (v: unknown, why?: string) => { assert.ok(v, why); checks++ }
const has = (text: string, part: string) => { assert.ok(text.includes(part), `${part} not in ${text.slice(0, 1800)}`); checks++ }

const item = (id: string, extra: Partial<OpsWorkItem> = {}): OpsWorkItem => ({ expectation: id, title: `Work ${id}`, column: 'pending', column_reason: 'fixture', wait_category: 'queued_parked', wait_label: 'Queued', stage: 'not_started', state_duration: null, is_stale_work: false, workflows: [], ...extra })
const snap = (items: OpsWorkItem[], extra: Partial<OpsSnapshot['meta']> = {}): OpsSnapshot => ({ meta: { fetched_at: new Date(1_000_000).toISOString(), instance_id: 'fx', instance_name: 'Fixture', brain_id: 'fx', brain_name: 'Fixture', instance_reachable: true, window: '48h', warnings: [], limitations: [], ...extra }, mentis: { items, conversations: [] } })
const filters = (extra: Partial<OpsFilters> = {}): OpsFilters => ({ search: '', participant: '', waitFilter: '', window: '48h', hideLoadHarness: true, ...extra })
const board = (extra: Partial<OpsProjection> = {}): OpsProjection => ({ ...defaultBoard, ...extra })
const props = (snapshot: OpsSnapshot, f: OpsFilters, projection: OpsProjection): BoardProps => ({ slot: 'primary', surface: `board:${projection.id}`, snapshot, filters: f, projection, listView: false, totalPanes: 1, onInspect: () => {}, onOpenConversation: () => {}, onRecede: () => {}, onClose: () => {}, items: filterWorkItems(snapshot.mentis.items, f, undefined, snapshot.mentis.conversations) })
const cards = (html: string) => (html.match(/data-inspect="([^"]+)"/g) ?? []).map((m) => m.slice(14, -1))

// ---- R9 / R5 / R10: load-harness Work can be revealed, and what is hidden is counted ----
const harness = [item('opr-lh1', { is_load_harness: true, title: '[R11 LOAD] one', wait_category: 'infra_blocker', column: 'blocked' }), item('opr-lh2', { is_load_harness: true, title: '[R11 LOAD] two', wait_category: 'infra_blocker', column: 'blocked' })]
const rows = [item('opr-a', { agents: ['sam'] }), item('opr-b', { is_test_marked: true }), ...harness]
const s1 = snap(rows)
const revealBoard = board({ hideLoadHarness: false })
// Hidden globally (the default): no load-harness card on any board, and the board says how many.
let html = renderToStaticMarkup(createElement(Board, props(s1, filters(), revealBoard)))
eq(cards(html).filter((id) => id.startsWith('opr-lh')), [])
has(html, 'Not shown here: 2 load-harness')
// The global control off: the board's own setting decides, and they are shown.
html = renderToStaticMarkup(createElement(Board, props(s1, filters({ hideLoadHarness: false }), revealBoard)))
eq(cards(html).filter((id) => id.startsWith('opr-lh')).sort(), ['opr-lh1', 'opr-lh2'])
eq(html.includes('load-harness'), false, 'nothing hidden, nothing said')
// The board's own setting still hides them, counted.
html = renderToStaticMarkup(createElement(Board, props(s1, filters({ hideLoadHarness: false }), board())))
eq(cards(html).filter((id) => id.startsWith('opr-lh')), [])
has(html, 'Not shown here: 2 load-harness')
// The strip carries the original's "Hide (N)" control, checked by default, with the count.
const strip = (f: OpsFilters) => renderToStaticMarkup(createElement(Filters, { snapshot: s1, filters: f, onFilters: () => {} }))
has(strip(filters()), 'Hide load-harness (2)')
has(strip(filters()), 'aria-label="Hide load-harness Work (2)" checked=""')
eq(strip(filters({ hideLoadHarness: false })).includes('checked=""'), false)
// And the signal counts follow it.
has(strip(filters()), '<b>0</b> Blocked')
has(strip(filters({ hideLoadHarness: false })), '<b>2</b> Blocked')

// ---- Hidden-item counts: each hidden item counted once, under its first reason, matching membership ----
const mixed = [item('opr-1', { is_load_harness: true, is_test_marked: true }), item('opr-2', { is_test_marked: true }), item('opr-3', { agents: ['pat'] }), item('opr-4', { workflows: null }), item('opr-5', { workflows: ['Software change'] }), item('opr-6', { workflows: [] }), item('opr-7', { title: 'Needle in the haystack' })]
const general = board({ id: 'general', workflow: '__none__', hideTestMarked: true })
for (const f of [filters(), filters({ search: 'needle' }), filters({ participant: 'pat' }), filters({ hideLoadHarness: false })]) {
  const d = boardDisclosure(mixed, f, general)
  eq(d.shown, shownByMembership(mixed, f, general), JSON.stringify(f))
  eq(d.shown + Object.values(d.hidden).reduce((a, b) => a + (b ?? 0), 0), mixed.length, 'every item counted exactly once')
}
const d0 = boardDisclosure(mixed, filters(), general)
eq(d0.hidden, { load_harness: 1, test_marked: 1, workflow_unknown: 1, workflow: 1 })
eq(hiddenWords(d0), '1 load-harness · 1 test-marked · 1 workflow unreported · 1 other workflows')

// ---- D2: an unread workflow is never filed under "no named workflow" ----
eq(itemMatchesBoard(general, item('x', { workflows: null })), false)
eq(itemMatchesBoard(general, item('x', { workflows: [] })), true)
eq(itemMatchesBoard(general, item('x', { workflows: ['Software change'] })), false)
eq(itemMatchesBoard(board({ workflow: 'Software change' }), item('x', { workflows: null, detail: { workflow_names: ['Software change'] } })), true, 'enriched detail counts as read')

// ---- Empty filtered board explanation ----
html = renderToStaticMarkup(createElement(Board, props(s1, filters({ search: 'nothing-matches' }), board())))
has(html, 'None of the 4 Work item(s) in this snapshot match this projection: 2 load-harness · 2 by search.')
eq(emptyBoardWords(boardDisclosure([], filters(), board()), s1), 'No Work in the 48h window. Widen the window to see older Work.')
eq(emptyBoardWords(boardDisclosure([], filters(), board()), null), 'No snapshot has been read yet.')
eq(renderToStaticMarkup(createElement(Board, props(s1, filters({ hideLoadHarness: false }), revealBoard))).includes('data-board-notes'), false, 'a full board shows no notes')

// ---- D1 / S8 / W7: a truncated read is stated as N of M; open Work beyond the bound is declared ----
const paged = snap([item('opr-open', { group: 'needs_you' }), item('opr-done', { group: 'completed', column: 'completed', wait_category: 'completed_ended' })], { pagination: { open_total: 47, open_returned: 47, open_omitted: 0, history_total: 150, history_returned: 60, offset: 0 } })
eq(historyWords(paged), 'Completed: newest 60 of 150 in this window')
html = renderToStaticMarkup(createElement(Board, props(paged, filters(), board())))
has(html, 'data-history-page')
has(html, 'newest 60 of 150')
// The completed column foot says it too.
ok(/q-col-foot">[^<]*newest 60 of 150/.test(html), 'completed column foot states the page')
eq(historyWords(snap([], { pagination: { history_total: 3, history_returned: 3 } })), null, 'a whole history is not called truncated')
eq(openOmittedWords(snap([], { pagination: { open_total: 512, open_returned: 500, open_omitted: 12 } })), '12 open Work item(s) beyond the snapshot bound are not shown (500 of 512).')
has(renderToStaticMarkup(createElement(Board, props(snap([item('o')], { pagination: { open_total: 512, open_returned: 500, open_omitted: 12 } }), filters(), board()))), '12 open Work item(s) beyond the snapshot bound')

// ---- S3 / S4: order and identity kept; a scope reused by two boards never duplicates Work ----
const scoped = [item('opr-s1', { origin: { conversation: 'c1' } }), item('opr-s2', { origin: { conversation: 'c2' } }), item('opr-s3', { origin: { conversation: 'c1' } })]
const boardA = board({ id: 'a', conversations: ['c1'] }), boardB = board({ id: 'b', name: 'Copy', conversations: ['c1'] })
const global = filterWorkItems(scoped, filters())
eq(global.every((v, i) => v === scoped[i]), true, 'same objects, same order')
const onA = global.filter((i) => itemMatchesBoard(boardA, i)), onB = global.filter((i) => itemMatchesBoard(boardB, i))
eq(onA.map((i) => i.expectation), ['opr-s1', 'opr-s3'])
eq(onA[0] === onB[0] && onA[1] === onB[1], true, 'both boards hold the same Work, not copies')
for (const b of [boardA, boardB]) {
  const ids = cards(renderToStaticMarkup(createElement(Board, props(snap(scoped), filters(), b))))
  eq(ids, ['opr-s1', 'opr-s3'], 'each card once, in snapshot order')
}
// Every default board renders each item it matches exactly once.
const all = [...rows, ...mixed]
for (const b of defaultProjections()) {
  const ids = cards(renderToStaticMarkup(createElement(Board, props(snap(all), filters(), b))))
  eq(new Set(ids).size, ids.length, `${b.name}: no duplicate cards`)
}

// ---- N3 / N4: the refresh cycle ----
type Timer = { fn: () => void; at: number; id: number }
function clock() {
  let now = 0, next = 1
  const timers = new Map<number, Timer>()
  return {
    now: () => now, timers,
    setTimer: (fn: () => void, ms: number) => { const id = next++; timers.set(id, { fn, at: now + ms, id }); return id },
    clearTimer: (id: unknown) => { timers.delete(id as number) },
    advance(ms: number) { now += ms; for (const t of [...timers.values()].sort((a, b) => a.at - b.at)) if (t.at <= now && timers.has(t.id)) { timers.delete(t.id); t.fn() } },
  }
}
const settle = () => new Promise((r) => setTimeout(r, 0))
{
  const c = clock()
  let hidden = false, calls = 0
  const answers: (() => Promise<OpsSnapshot>)[] = []
  const signals: AbortSignal[] = []
  const states: PollerState[] = []
  const p = new OpsPoller({ load: (signal) => { calls++; signals.push(signal); return (answers.shift() ?? (() => Promise.resolve(snap([item(`opr-read-${calls}`)]))))() }, now: c.now, setTimer: c.setTimer, clearTimer: c.clearTimer, hidden: () => hidden }, (s) => states.push(s), 30)
  p.start(); await settle()
  eq(calls, 1); eq(p.current.snapshot?.mentis.items[0].expectation, 'opr-read-1')
  eq(p.current.nextRefreshAt, 30_000, 'the next read is scheduled after the last ends')
  // One read at a time: a refresh while one is in flight is not a second request.
  answers.push(() => new Promise((r) => setTimeout(() => r(snap([item('opr-slow')])), 5)))
  p.refresh(); p.refresh(); p.refresh()
  eq(calls, 2)
  await new Promise((r) => setTimeout(r, 15))
  eq(p.current.snapshot?.mentis.items[0].expectation, 'opr-slow')
  // Paused while hidden: the due read waits...
  hidden = true; p.setHidden(true)
  c.advance(30_000); await settle()
  eq(calls, 2, 'no read while the tab is hidden')
  eq(p.current.due, true)
  c.advance(120_000); await settle()
  eq(calls, 2, 'still none, however long it stays hidden')
  // ...and happens when the tab returns.
  hidden = false; p.setHidden(false); await settle()
  eq(calls, 3, 'refreshed on return')
  eq(p.current.due, false)
  // A failed read keeps the last data and says so.
  const kept = p.current.snapshot
  answers.push(() => Promise.reject(new Error('Operations read failed (HTTP 500).')))
  p.refresh(); await settle()
  eq(p.current.snapshot, kept, 'last snapshot kept after a failure')
  eq(p.current.error, 'Operations read failed (HTTP 500).')
  eq(p.current.guardReason, null, 'an ordinary failure keeps refreshing')
  ok(p.current.nextRefreshAt !== null, 'and the next read is scheduled')
  eq(readFailureWords(p.current.error!, true, 42), 'Operations read failed (HTTP 500). Showing the last snapshot, read 42s ago; it may be stale.')
  eq(opsFreshness(kept, 1_042_000, false, p.current.error).label, 'Read failed · showing 42s old')
  // The next good read clears the error.
  c.advance(30_000); await settle()
  eq(p.current.error, null)
  // D10: a Busy answer pauses auto-refresh with the server's own words; Resume reads at once.
  answers.push(() => Promise.reject(new OpsReadError('Operations read failed (HTTP 503). Mentis is busy; try again shortly.', 503, 'Busy')))
  p.refresh(); await settle()
  eq(p.current.error, 'Operations read failed (HTTP 503). Mentis is busy; try again shortly.')
  ok(p.current.guardReason?.includes('busy'), 'auto-paused')
  eq(p.paused, true); eq(p.current.nextRefreshAt, null)
  const before = calls
  c.advance(600_000); await settle()
  eq(calls, before, 'no automatic retry while paused, as in the original')
  p.togglePause(); await settle()
  eq(calls, before + 1, 'Resume reads again at once'); eq(p.current.guardReason, null); eq(p.paused, false)
  // A read that times out pauses the same way.
  answers.push(() => new Promise(() => {}))
  p.refresh()
  c.advance(20_000); await settle()
  eq(p.current.error, 'Operations read timed out.'); eq(p.paused, true)
  p.togglePause(); await settle()
  // Stop on unmount: the read in flight is aborted, no timer remains, and a late answer is ignored.
  let late: (v: OpsSnapshot) => void = () => {}
  answers.push(() => new Promise((r) => { late = r }))
  p.refresh()
  const inFlight = signals.at(-1)!
  const seen = states.length
  p.dispose()
  eq(inFlight.aborted, true)
  eq(c.timers.size, 0, 'no timer left')
  late(snap([item('opr-too-late')])); await settle()
  eq(states.length, seen, 'nothing changes after unmount')
  c.advance(600_000); await settle()
  eq(signals.length, calls, 'and nothing is read after unmount')
}
{
  // The server guard pauses too, and manual pause is not overridden by a later read.
  const c = clock()
  const guarded = snap([]); guarded.meta.load_test_guard = { paused: true, reason: 'High concurrent load' }
  const p = new OpsPoller({ load: () => Promise.resolve(guarded), now: c.now, setTimer: c.setTimer, clearTimer: c.clearTimer, guardOf: (s) => s.meta.load_test_guard?.paused ? 'High concurrent load' : null })
  p.start(); await settle()
  eq(p.current.guardReason, 'High concurrent load'); eq(p.current.nextRefreshAt, null)
  p.dispose()
}

// ---- D10: the server's explanation reaches the owner ----
{
  const original = globalThis.fetch
  globalThis.fetch = (async () => new Response(JSON.stringify({ kind: 'Busy', error: 'Mentis is busy; try again shortly.' }), { status: 503, headers: { 'Content-Type': 'application/json' } })) as typeof fetch
  try {
    await loadOpsSnapshot('48h', new AbortController().signal)
    assert.fail('a 503 is not a snapshot')
  } catch (err) {
    ok(err instanceof OpsReadError)
    eq((err as OpsReadError).status, 503); eq((err as OpsReadError).kind, 'Busy')
    eq((err as Error).message, 'Operations read failed (HTTP 503). Mentis is busy; try again shortly.')
  } finally { globalThis.fetch = original }
}

// ---- Freshness (top bar, D5 #1) ----
eq(opsFreshness(null, 0, false, null).label, 'Loading…')
eq(opsFreshness(null, 0, false, 'x').label, 'Busy · retrying')
eq(opsFreshness(s1, 1_012_000, false, null), { label: 'Live · 12s', tone: 'live' })
eq(opsFreshness(s1, 1_120_000, false, null), { label: 'Stale · 2m old', tone: 'stale' })
eq(opsFreshness(s1, 1_012_000, true, null).label, 'Paused · 12s old')

// ---- Rails (#23, D12): Work-bearing conversations first; load-harness ones only when shown ----
const convs = [
  { id: 'c-quiet', name: 'Quiet one', last_activity_ts: 50 },
  { id: 'c-lh', name: 'Load Harness 1', work_count: 4, is_load_harness: true, last_activity_ts: 99 },
  { id: 'c-old', name: 'Older work', work_count: 2, last_activity_ts: 10 },
  { id: 'c-new', name: 'Newer work', work_count: 1, last_activity_ts: 40 },
]
eq(railConversations(convs, true).map((c) => c.id), ['c-new', 'c-old', 'c-quiet'])
eq(railConversations(convs, false).map((c) => c.id), ['c-lh', 'c-new', 'c-old', 'c-quiet'])
eq(railConversations(Array.from({ length: 40 }, (_, i) => ({ id: `c${i}`, name: `C${i}` })), true).length, 10, 'at most 10 conversations without Work')
ok(markerWidth(0) < markerWidth(1) && markerWidth(1) < markerWidth(9) && markerWidth(10_000) === 30, 'bars encode count, bounded')

// ---- B6 / S6: a new projection never reuses an id; a scope never holds the same conversation twice ----
const fresh = Array.from({ length: 50 }, () => newProjection().id)
eq(new Set(fresh).size, fresh.length, 'new projection ids are unique')
eq(isProjection({ ...newProjection(), name: 'Scoped', conversations: ['ent-a', 'ent-a'] }), false, 'duplicate conversation ids rejected')
eq(isProjection({ ...newProjection(), name: 'Scoped', conversations: ['ent-a', 'ent-b'] }), true)

// ---- Review finding 1: when open Work is beyond the bound, no count claims completeness ----
{
  const running = item('opr-run', { wait_category: 'active_execution', column: 'in_development', stage: 'building' })
  const part = snap([running, item('opr-blk', { wait_category: 'infra_blocker', column: 'blocked' })], { pagination: { open_total: 3317, open_returned: 500, open_omitted: 2817, history_total: 10, history_returned: 10 } })
  const stripHtml = renderToStaticMarkup(createElement(Filters, { snapshot: part, filters: filters(), onFilters: () => {} }))
  has(stripHtml, '<b>≥1</b> Active'); has(stripHtml, '<b>≥1</b> Blocked'); has(stripHtml, 'Partial: this snapshot holds 500 of 3317 open Work items')
  const boardHtml = renderToStaticMarkup(createElement(Board, props(part, filters(), board())))
  has(boardHtml, 'class="q-count" title="Partial: this snapshot holds 500 of 3317'); has(boardHtml, '>≥2</span>')
  has(boardHtml, '2817 open Work item(s) beyond the snapshot bound are not shown (500 of 3317).')
  const monitorHtml = renderToStaticMarkup(createElement(Monitor, { snapshot: part, onInspect: () => {}, onBack: () => {} }))
  has(monitorHtml, '≥1'); has(monitorHtml, 'partial: 500 of 3317 open shown')
  ok(monitorHtml.includes('Work opr-run'), 'the running item is on the Monitor')
  const quiet = snap([item('opr-idle')], { pagination: { open_total: 900, open_returned: 500, open_omitted: 400 } })
  has(renderToStaticMarkup(createElement(Monitor, { snapshot: quiet, onInspect: () => {}, onBack: () => {} })), 'None among the 500 of 900 open Work items in this snapshot.')
  // A complete snapshot says plain numbers and plain "none".
  const whole = renderToStaticMarkup(createElement(Monitor, { snapshot: snap([item('opr-idle')], { pagination: { open_total: 1, open_returned: 1, open_omitted: 0 } }), onInspect: () => {}, onBack: () => {} }))
  has(whole, 'No active executions right now.'); eq(whole.includes('≥'), false)
}
// ---- Review finding 5: the Monitor's freshness reads Live like the top bar ----
eq(monitorTiming(new Date(1_000_000).toISOString(), 1_012_000, false, false, null).freshness, 'Live · 12s')
eq(monitorTiming(new Date(1_000_000).toISOString(), 1_120_000, false, false, null).freshness, 'Stale · 2m 0s old')

console.log(`ops_correctness_unit: ${checks} passed, 0 failed, 0 skipped, 0 errors`)
