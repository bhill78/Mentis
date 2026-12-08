import { strict as assert } from 'node:assert'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import Monitor, { monitorData, monitorTiming, monitorShortcut, runTitle, runPersona } from '../src/quiet2/ops/Monitor'
import type { OpsSnapshot, OpsWorkItem } from '../src/quiet2/ops/contract'
let checks = 0
const check = (condition: unknown, label: string) => { assert.ok(condition, label); checks++ }
const item = (id: string, category: string, column = 'pending') => ({ expectation: id, title: id, wait_category: category, column, wait_label: category, state_duration: { seconds: 0 } }) as OpsWorkItem
const snapshot = { meta: { fetched_at: '2026-12-07T12:00:00Z', instance_name: 'Fixture' }, mentis: {
  items: [item('active', 'active_execution'), item('review', 'review_waiting'), item('awaiting', 'owner_intervention', 'awaiting_review'), item('inreview', 'owner_intervention', 'in_review'), item('verify', 'owner_intervention', 'verification'), item('block', 'infra_blocker'), item('dep', 'dependency_waiting'), { ...item('harness', 'active_execution'), is_load_harness: true }],
  working: { open: [{ runtime: 'fixture-runtime', persona_name: 'Fixture run' }] }, jobs: { running: [{ operation: 'Fixture job', cpus: 0 }] },
  needs_you_hygiene: { total: 3, bucket_counts: { test_related: 1 }, buckets: { actionable: [{ question: 'A decision', work_expectation: 'active', age_s: 0 }], test_related: [{ question: 'test decision' }] } },
  machines_inventory: { machines: [{ name: 'Fixture node', allocated: { kind: 'job_slots', slots_used: 0, slots_total: 3, slots_pct: 0 }, measured: {} }] },
} } as unknown as OpsSnapshot
const data = monitorData(snapshot)
check(data.active.length === 1 && data.active[0].expectation === 'active', 'load harness excluded')
check(data.review.length === 4, 'review wait or any of three review columns')
check(data.blockers.length === 1 && data.depWait.length === 1, 'blockers and dependency wait stay separate')
check(data.decisions.length === 1, 'only actionable hygiene bucket')
check(data.slotsUsed === 0 && data.slotsTotal === 3, 'reported allocation zero preserved')
check(data.openRuns.length === 1 && data.runningJobs.length === 1, 'native run/job membership')
check(monitorData(null).slotsUsed === null && monitorData(null).slotsTotal === null, 'absent allocation not zero')
const incomplete = structuredClone(snapshot)
incomplete.mentis.machines_inventory!.machines.push({ allocated: { kind: 'job_slots' } })
check(monitorData(incomplete).slotsTotal === null, 'partial node telemetry cannot produce a complete total')
const now = Date.parse('2026-12-07T12:00:11Z')
check(monitorTiming(snapshot.meta.fetched_at, now, false, false, now + 5000).countdown === 'Refresh 5s', 'actual polling deadline')
check(monitorTiming(snapshot.meta.fetched_at, now, false, true, now).countdown === 'Tab hidden', 'hidden monitor countdown updated')
check(monitorTiming(snapshot.meta.fetched_at, now, true, true, now).countdown === 'Paused', 'pause overrides hidden')
check(monitorTiming(undefined, now, false, false).freshness === 'No snapshot', 'no fabricated freshness')
check(monitorTiming('invalid', now, false, false).countdown === 'Refresh unreported', 'no invented polling timer')
check(monitorTiming(snapshot.meta.fetched_at, now, true, false).freshness === 'Paused · 11s old', 'paused snapshot ages')
for (const key of ['m', 'M', 'Escape']) check(monitorShortcut(key, false) === 'back', `exit ${key}`)
check(monitorShortcut('F', false) === 'fullscreen', 'fullscreen shortcut')
for (const key of ['m', 'Escape', 'f']) check(monitorShortcut(key, true) === null, `modal blocks ${key}`)
const html = renderToStaticMarkup(createElement(Monitor, { snapshot, onBack() {}, onInspect() {} }))
check((html.match(/class="q-mon-kpi"/g) ?? []).length === 6, 'six KPIs')
check((html.match(/class="q-mon-panel/g) ?? []).length === 18, 'six panels each have header/body')
for (const text of ['Active Execution &amp; Live Agents', 'Actionable Owner Decisions', 'Review &amp; Verification Queue', 'Blockers &amp; Stalls', 'Linked Machines &amp; Runtimes', 'External Coordinator Activity', 'Fixture run', 'Fixture job', 'OS CPU/RAM unreported', 'External activity unavailable · no snapshot received.']) check(html.includes(text), text)
check(!html.includes('test decision') && !html.includes('harness'), 'hidden records absent from rows')
check(html.includes('data-inspect="active"'), 'work row inspect control')
check(html.includes('0/3'), 'allocated is separate from measured')
const many = structuredClone(snapshot)
many.mentis.items = Array.from({ length: 10 }, (_, i) => item(`active-${i}`, 'active_execution'))
const capped = renderToStaticMarkup(createElement(Monitor, { snapshot: many, onBack() {}, onInspect() {} }))
check((capped.match(/data-inspect="active-/g) ?? []).length === 6, 'active work rows capped at original six')
const absent = renderToStaticMarkup(createElement(Monitor, { snapshot: null, onBack() {}, onInspect() {} }))
check(absent.includes('No snapshot returned.') && absent.includes('unreported/unreported'), 'missing snapshot is explicit')
// a delegated Participant's run is named as theirs, its Persona beside it (ops-delegated: Magnet-Caretaker's
// run read "Caretaker", its Persona, beside the Caretaker's own)
const delegated = structuredClone(snapshot)
delegated.mentis.working = { open: [{ runtime: 'claude', persona_name: 'Caretaker', name: 'Magnet-Caretaker', words: 'running' }] } as never
const named = renderToStaticMarkup(createElement(Monitor, { snapshot: delegated, onBack() {}, onInspect() {} }))
check(named.includes('<div class="q-mon-row-title">Magnet-Caretaker</div>') && named.includes('<span>Caretaker</span>'), 'run named by its Participant, Persona beside it')
// a Participant /api/working could not name ("?") reads as its Persona; a name equal to its Persona
// is shown once (review N6)
check(runTitle({ name: '?', persona_name: 'Builder', run: 'opr-1' }) === 'Builder' && runPersona({ name: '?', persona_name: 'Builder' }) === null, 'unnamed Participant falls back to its Persona')
check(runTitle({ name: 'Caretaker', persona_name: 'Caretaker' }) === 'Caretaker' && runPersona({ name: 'Caretaker', persona_name: 'Caretaker' }) === null, 'a name equal to its Persona shown once')
check(runTitle({ run: 'opr-2' }) === 'opr-2', 'neither held: the run')
const same = structuredClone(snapshot)
same.mentis.working = { open: [{ runtime: 'claude', persona_name: 'Caretaker', name: 'Caretaker', words: 'running' }] } as never
const once = renderToStaticMarkup(createElement(Monitor, { snapshot: same, onBack() {}, onInspect() {} }))
check(!once.includes('<span>Caretaker</span>'), 'Persona not repeated beside an equal name')
console.log(`ops_monitor_unit: ${checks} passed, 0 failed, 0 skipped, 0 errors`)
