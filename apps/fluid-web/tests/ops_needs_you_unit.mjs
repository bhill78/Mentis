import { registerHooks } from 'node:module'
import { readFileSync, existsSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { test } from 'node:test'
import assert from 'node:assert/strict'
import ts from '../node_modules/typescript/lib/typescript.js'

registerHooks({
  resolve(specifier, context, next) {
    if (specifier === 'react' && context.parentURL?.endsWith('/ops/NeedsYou.tsx')) return { url: 'data:text/javascript,export const useState=(...a)=>globalThis.__needsHooks.useState(...a);export const useRef=(...a)=>globalThis.__needsHooks.useRef(...a);export const useEffect=(...a)=>globalThis.__needsHooks.useEffect(...a)', shortCircuit: true }
    if (specifier.startsWith('.')) for (const suffix of ['.ts', '.tsx', '/index.ts']) {
      const url = new URL(specifier + suffix, context.parentURL)
      if (existsSync(fileURLToPath(url))) return { url: url.href, shortCircuit: true }
    }
    return next(specifier, context)
  },
  load(url, context, next) {
    if (url.endsWith('.css')) return { format: 'module', source: '', shortCircuit: true }
    if (/\.tsx?$/.test(url)) return { format: 'module', shortCircuit: true,
      source: ts.transpileModule(readFileSync(fileURLToPath(url), 'utf8'), {
        compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX },
      }).outputText }
    return next(url, context)
  },
})
globalThis.__needsHooks = {}
const { triageItem, NeedsYou } = await import('../src/ops/NeedsYou.tsx')
const item = (kind, asks) => ({ kind, asks })
const kept = { decisions: { a: { deferred: true }, b: { deferred: false } }, discussions: {} }

test('only a wholly deferred decision form is parked', () => {
  assert.equal(triageItem(item('decision', ['a']), kept), 'parked')
  assert.equal(triageItem(item('decision', ['a', 'b']), kept), 'actionable')
  assert.equal(triageItem(item('decision', ['a', 'missing']), kept), 'actionable')
})
test('missing or unreadable progress does not hide open asks', () => {
  assert.equal(triageItem(item('decision', ['a']), null), 'actionable')
  assert.equal(triageItem(item('decision', []), kept), 'actionable')
  assert.equal(triageItem(item('input', ['a']), kept), 'actionable')
  assert.equal(triageItem(item('request', ['a']), kept), 'actionable')
})


test('refreshes on return, retains failed reads, and stops on unmount', async () => {
  const state = [], refs = []; let si = 0, ri = 0, effect, listener, observer, tick, hidden = false
  const calls = [], pending = []
  Object.assign(globalThis.__needsHooks, {
    useState(initial) { const i = si++; if (!(i in state)) state[i] = initial; return [state[i], (v) => { state[i] = typeof v === 'function' ? v(state[i]) : v }] },
    useRef(initial) { const i = ri++; return refs[i] ??= { current: i === 0 ? { closest: () => hidden ? {} : null, parentElement: null } : initial } },
    useEffect(fn) { effect = fn },
  })
  const old = [globalThis.fetch, globalThis.document, globalThis.window, globalThis.MutationObserver]
  globalThis.document = { visibilityState: 'visible', addEventListener: (_n, fn) => { listener = fn }, removeEventListener: () => { listener = null } }
  globalThis.window = { setInterval: (fn) => { tick = fn; return 1 }, clearInterval: () => { tick = null } }
  globalThis.MutationObserver = class { constructor(fn) { observer = fn } observe() {} disconnect() { observer = null } }
  globalThis.fetch = (url) => { calls.push(url); return new Promise((resolve, reject) => pending.push({ resolve, reject })) }
  const answer = (body) => ({ ok: true, status: 200, json: async () => body })
  const settle = async () => { for (let i = 0; i < 5; i++) await new Promise((r) => setImmediate(r)) }
  try {
    NeedsYou({ onOpen() {} }); const cleanup = effect()
    assert.equal(calls.length, 2)
    pending.shift().resolve(answer({ items: [{ key: 'old' }] })); pending.shift().resolve(answer({ decisions: {}, discussions: {} })); await settle()
    assert.equal(state[0].items[0].key, 'old'); assert.ok(state[4] && state[5])
    hidden = true; observer(); tick(); assert.equal(calls.length, 2)
    hidden = false; observer(); assert.equal(calls.length, 4)
    pending.shift().reject(new Error('offline')); pending.shift().resolve(answer({ unreadable: 'unavailable' })); await settle()
    assert.equal(state[0].items[0].key, 'old'); assert.match(state[2], /offline/); assert.equal(state[3], 'unavailable')
    tick(); assert.equal(calls.length, 6); cleanup()
    pending.shift().resolve(answer({ items: [{ key: 'new' }] })); pending.shift().resolve(answer({ decisions: {}, discussions: {} })); await settle()
    assert.equal(state[0].items[0].key, 'old'); assert.equal(listener, null); assert.equal(observer, null); assert.equal(tick, null)
  } finally { [globalThis.fetch, globalThis.document, globalThis.window, globalThis.MutationObserver] = old }
})
