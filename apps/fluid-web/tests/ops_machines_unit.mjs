import { registerHooks } from 'node:module'
import { readFileSync, existsSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import test from 'node:test'
import assert from 'node:assert/strict'
import React from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import ts from '../node_modules/typescript/lib/typescript.js'

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.startsWith('.')) for (const suffix of ['.ts', '.tsx', '/index.ts']) {
      const url = new URL(specifier + suffix, context.parentURL)
      if (existsSync(fileURLToPath(url))) return { url: url.href, shortCircuit: true }
    }
    return next(specifier, context)
  },
  load(url, context, next) {
    if (/\.tsx?$/.test(url)) return { format: 'module', shortCircuit: true,
      source: ts.transpileModule(readFileSync(fileURLToPath(url), 'utf8'), {
        compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX },
      }).outputText }
    return next(url, context)
  },
})
const { MachinesView, Machines, quantity, machineFreshness, readFleet, failedFleetRead } = await import('../src/ops/Machines.tsx')
const machine = {
  node: 'n1', label: 'Worker', kind: 'remote', status: 'linked', platform: 'windows-x86_64', commit: 'abcdef123456789', release_match: true,
  freshness: { state: 'measured', reason: 'Recent measurement.', received_at: 1000, age_s: 20, stale_after_s: 300 },
  declared: { capabilities: ['repo:mentis'], job_slots: 4, job_cpus: 2, job_memory_mb: 0 },
  measured: { cpus: 16, memory_total_mb: 32000, memory_available_mb: 10000, cpu_utilization_pct: null, memory_utilization_pct: null },
  unavailable: { utilization: 'CPU and memory utilization are not reported.', runtimes: 'Runtime inventory and quotas unavailable.', disk: 'Disk telemetry omitted.' },
}
const fleet = { format: 1, observed_at: 1000, machines: [machine] }
const settled = { fleet, loading: false, error: null, stale: false }
const render = (read = settled) => renderToStaticMarkup(React.createElement(MachinesView, { read, reload() {}, now: 1000 }))

test('declared budgets and measured host facts remain distinct', () => {
  const html = render()
  assert.match(html, /Declared job budget/)
  assert.match(html, /4 slots · 2 CPUs/)
  assert.match(html, /16 logical CPUs/)
  assert.match(html, /10,000 MiB.*32,000 MiB/)
  assert.match(html, /Allocation and occupied slots unknown/)
})
test('unbounded declared zero and missing values have different words', () => {
  assert.match(render(), /Unbounded \(0 MiB\)/)
  assert.equal(quantity(null), 'Unknown')
  assert.equal(quantity(0), '0')
  assert.equal(quantity(NaN), 'Unknown')
})
test('utilization is hatched and unavailable without invented percentages', () => {
  const html = render()
  assert.match(html, /aria-label="Utilization unavailable"/)
  assert.match(html, /Hatched means missing telemetry/)
  assert.doesNotMatch(html.replace(/<style>.*?<\/style>/s, ''), /\d+%/)
})
test('runtime and missing telemetry use progressive disclosure', () => {
  const html = render()
  assert.match(html, /<details><summary>Runtimes &amp; missing telemetry/)
  assert.match(html, /Runtime inventory and quotas unavailable/)
  assert.match(html, /repo:mentis · declared/)
})
test('release comparison never claims unknown revisions match', () => {
  for (const [release_match, word] of [[true, 'matches server'], [false, 'differs from server'], [null, 'comparison unknown']]) {
    assert.ok(render({ ...settled, fleet: { ...fleet, machines: [{ ...machine, release_match }] } }).includes(word))
  }
})
test('freshness advances while the same snapshot is displayed', () => {
  assert.equal(machineFreshness(machine, 1000, 1280).state, 'measured')
  assert.equal(machineFreshness(machine, 1000, 1281).state, 'stale')
  assert.equal(machineFreshness(machine, 1000, 900).age, 20)
})
test('disconnected and missing measurements remain unknown', () => {
  const unknown = structuredClone(machine)
  unknown.status = 'not linked'
  unknown.freshness = { ...unknown.freshness, state: 'unknown', age_s: null, reason: 'Not linked.' }
  unknown.measured = { ...unknown.measured, cpus: null, memory_total_mb: null, memory_available_mb: null }
  unknown.declared.capabilities = []
  const html = render({ ...settled, fleet: { ...fleet, machines: [unknown] } })
  assert.match(html, /not linked/)
  assert.match(html, /Unknown logical CPUs/)
  assert.match(html, /No machine capabilities declared/)
  assert.equal(machineFreshness(unknown, 1000, 9999).state, 'unknown')
})
test('loading, unavailable and empty states are explicit', () => {
  assert.match(render({ fleet: null, loading: true, error: null, stale: false }), /Loading machines/)
  assert.match(render({ fleet: null, loading: false, error: 'Offline', stale: false }), /Machine information unavailable/)
  assert.match(render({ ...settled, fleet: { ...fleet, machines: [] } }), /No machines reported/)
  assert.match(renderToStaticMarkup(React.createElement(Machines)), /Loading machines/)
})
test('failed refresh retains snapshot with a visible stale warning', () => {
  const failed = failedFleetRead(settled, new Error('Offline'))
  assert.equal(failed.fleet, fleet)
  assert.equal(failed.stale, true)
  assert.match(render(failed), /Stale snapshot\. Offline/)
  assert.match(render(failed), /STALE/)
})
test('machine labels and capability text are escaped', () => {
  const html = render({ ...settled, fleet: { ...fleet, machines: [{ ...machine, label: '<script>alert(1)</script>' }] } })
  assert.match(html, /&lt;script&gt;/)
  assert.doesNotMatch(html, /<script>/)
})
test('read uses existing owner security endpoint and browser session only', async () => {
  const original = globalThis.fetch
  try {
    globalThis.fetch = async (url, options) => {
      assert.equal(url, '/api/owner/security')
      assert.deepEqual(options, { credentials: 'same-origin' })
      return Response.json({ fleet, nodes: [] })
    }
    assert.deepEqual(await readFleet(), fleet)
  } finally { globalThis.fetch = original }
})
test('missing projection and server failure are errors, not empty healthy fleets', async () => {
  const original = globalThis.fetch
  try {
    globalThis.fetch = async () => Response.json({ nodes: [] })
    await assert.rejects(readFleet, /unavailable/)
    globalThis.fetch = async () => Response.json({ error: 'internal secret detail' }, { status: 500 })
    await assert.rejects(readFleet, /Machine read failed/)
  } finally { globalThis.fetch = original }
})
test('401 and 403 clear previously displayed protected machine data', async () => {
  const original = globalThis.fetch
  try {
    for (const status of [401, 403]) {
      globalThis.fetch = async () => Response.json({ kind: 'OwnerAuthRequired' }, { status })
      try { await readFleet(); assert.fail('expected auth refusal') }
      catch (error) {
        const failed = failedFleetRead(settled, error)
        assert.equal(failed.fleet, null)
        assert.equal(failed.stale, false)
        assert.match(failed.error, /Owner sign-in required/)
      }
    }
  } finally { globalThis.fetch = original }
})
