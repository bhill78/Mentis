import { strict as assert } from 'node:assert'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import Machines, { MachineCard, Meter } from '../src/quiet2/ops/Machines'
import NeedsYou, { duration, hygieneBuckets, safeTurnURL } from '../src/quiet2/ops/NeedsYou'
import type { OpsSurfaceHostProps, OpsSnapshot } from '../src/quiet2/ops/contract'
let checks = 0
const check = (condition: unknown, label: string) => { assert.ok(condition, label); checks++ }
const render = (machine: Record<string, unknown>) => renderToStaticMarkup(createElement(MachineCard, { machine }))
const absent = render({ name: '<remote>', allocated: { kind: 'job_slots' }, measured: {}, missing_telemetry: ['CPU unavailable', 'RAM unavailable'] })
for (const text of ['&lt;remote&gt;', 'Unreported by Mentis API', 'Missing telemetry (2)', 'CPU unavailable', 'RAM unavailable', 'Hatched = genuinely missing telemetry (not 0%)', 'unreported/unreported']) check(absent.includes(text), text)
check(!absent.includes('aria-valuenow="0"'), 'missing utilization is not a zero-valued meter')
check(!absent.includes('(matches)'), 'unknown release comparison is not asserted')
const zero = render({ allocated: { slots_used: 0 }, connectivity: { draining: false, latency_ms: 0 }, measured: { ram_pct: 0, cpu_pct: 0, source: 'fixture' }, runtimes: [{ kind: 'codex', present: true, quota_windows: [{ used_pct: 0 }, { used_pct: 50 }] }], local_models: [{ id: 'fixture', loaded: false, size_gb: 0 }] })
for (const text of ['aria-valuenow="0"', '0%', '0ms', 'no', '0 GB', 'idle', 'Installed Runtimes &amp; Quotas (1)', '50%']) check(zero.includes(text), `reported zero / runtimes: ${text}`)
const ollama = render({ measured: { local_llm_loaded_vram_mb: 0 } })
check(ollama.includes('Host OS CPU/RAM unreported'), 'local model usage does not imply host telemetry')
check(ollama.includes('RAM: <strong>unreported'), 'missing local model RAM is not zero')
check(renderToStaticMarkup(createElement(Meter, { value: NaN })).includes('q-meter-unreported'), 'NaN is unreported')
check(duration(null) === '—' && duration(0) === '0s' && duration(90061) === '1d 1h', 'known and unknown duration')
check(safeTurnURL('javascript:alert(1)') === undefined && safeTurnURL('//other/') === undefined && safeTurnURL('http://prototype/') === undefined && safeTurnURL('/?c=ent-1') === '/?c=ent-1', 'only native relative links')
const snapshot = { meta: { instance_name: 'Fixture' }, mentis: { needs_you_hygiene: { total: 4, policy: 'No inference of abandonment', buckets: Object.fromEntries(hygieneBuckets.map((b) => [b.id, [{ question: b.id, conversation: 'ent-conv', post: 'ent-post', kind: 'decision', age_s: 0, work_expectation: 'opr-work' }]])) } } } as unknown as OpsSnapshot
const host = { slot: 's1', totalPanes: 2, snapshot, onRecede() {}, onClose() {}, onInspect() {}, onOpenConversation() {} } as unknown as OpsSurfaceHostProps
const ny = renderToStaticMarkup(createElement(NeedsYou, { ...host, onOpenInbox() {} }))
for (const b of hygieneBuckets) check(ny.includes(b.title.replace('>', '&gt;')), `bucket ${b.id}`)
for (const text of ['No inference of abandonment', 'Open Needs You inbox', 'Open Conv beside', 'Turn ↗', 'Inspect Work']) check(ny.includes(text), `native row control ${text}`)
check((ny.match(/<details[^>]+open=""/g) ?? []).length === 3, 'test bucket starts folded; other three open')
const empty = renderToStaticMarkup(createElement(Machines, { ...host, snapshot: null }))
check(empty.includes('Reading the Operations snapshot…') && empty.includes('Queued: unreported'), 'empty source distinguishes absent queue telemetry')
console.log(`ops_machines_unit: ${checks} passed, 0 failed, 0 skipped, 0 errors`)
