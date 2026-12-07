// Operations Monitor (Part H): runner shim as the other UI tests, then the
// preserved-interaction behavior of the mounted component itself: M leaves,
// F fullscreens, Esc goes through the app's one Esc registry, a field keeps
// its keys, a hidden monitor keeps none, and unmounting unwires everything.
import { registerHooks } from 'node:module'
import { readFileSync, existsSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { test } from 'node:test'
import assert from 'node:assert/strict'
import ts from '../node_modules/typescript/lib/typescript.js'

const HOOKED = ['/ops/Monitor.tsx', '/ops/NeedsYou.tsx']
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === 'react' && HOOKED.some((p) => context.parentURL?.endsWith(p)))
      return { url: 'data:text/javascript,export const useState=(...a)=>globalThis.__monHooks.useState(...a);export const useRef=(...a)=>globalThis.__monHooks.useRef(...a);export const useEffect=(...a)=>globalThis.__monHooks.useEffect(...a);', shortCircuit: true }
    if (specifier === './api' && context.parentURL?.endsWith('/ops/Monitor.tsx'))
      return { url: 'data:text/javascript,export const useOpsWork=(...a)=>globalThis.__monStubs.useOpsWork(...a);export const useMinute=()=>globalThis.__monStubs.now;', shortCircuit: true }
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

globalThis.__monHooks = {}
globalThis.__monStubs = {}
await import('./ops_monitor_unit.ts')
const { default: Monitor, MONITOR_ESC_PRIORITY, isMonitorToggleKey } = await import('../src/ops/Monitor.tsx')

test('the exported Esc priority sits between an open drawer and the surfaces underneath', () => {
  assert.ok(MONITOR_ESC_PRIORITY < 250 && MONITOR_ESC_PRIORITY > 200)
})

test('M leaves, F fullscreens, Esc unwinds through the registry, fields and hiding are respected', async () => {
  const state = [], refs = [], effects = []
  let si = 0, ri = 0
  Object.assign(globalThis.__monHooks, {
    useState(initial) { const i = si++; if (!(i in state)) state[i] = initial; return [state[i], (v) => { state[i] = typeof v === 'function' ? v(state[i]) : v }] },
    useRef(initial) { const i = ri++; return refs[i] ??= { current: initial } },
    useEffect(fn) { effects.push(fn) },
  })
  const keydowns = []
  const old = [globalThis.fetch, globalThis.document, globalThis.window, globalThis.MutationObserver]
  const fetches = []
  globalThis.fetch = (url) => { fetches.push(String(url)); return new Promise(() => {}) }
  globalThis.window = {
    addEventListener: (name, fn) => { if (name === 'keydown') keydowns.push(fn) },
    removeEventListener: (name, fn) => { const i = keydowns.indexOf(fn); if (i >= 0) keydowns.splice(i, 1) },
    setInterval: () => 1, clearInterval: () => {},
  }
  globalThis.document = {
    visibilityState: 'visible', fullscreenElement: null,
    addEventListener: () => {}, removeEventListener: () => {},
    exitFullscreen: () => { fs.exits += 1; return Promise.resolve() },
  }
  globalThis.MutationObserver = class { observe() {} disconnect() {} }
  const fs = { enters: 0, exits: 0 }
  const exits = []
  globalThis.__monStubs = {
    now: Date.now(),
    useOpsWork: () => ({ overview: null, items: [], asOf: null, stale: false,
      error: null, loading: false, reload() {}, viewer: null }),
  }
  const press = (key, over = {}) => {
    const e = { key, ctrlKey: false, altKey: false, metaKey: false, defaultPrevented: false,
      preventDefault() { this.defaultPrevented = true },
      target: { matches: () => false, isContentEditable: false },
      ...over }
    for (const fn of [...keydowns]) fn(e)
    return e
  }
  try {
    Monitor({ onExit: () => exits.push(1) })
    const cleanups = effects.map((fn) => fn())
    assert.equal(fetches.length, 2, 'mounting reads the queue and its progress once')
    // The monitor's own key listener and the Esc registry's one listener.
    assert.equal(keydowns.length, 2)
    refs[0].current = {
      closest: () => null, parentElement: null,
      requestFullscreen: () => { fs.enters += 1; return Promise.resolve() },
    }
    assert.equal(press('m').defaultPrevented, true)
    assert.deepEqual(exits, [1], 'M leaves the monitor')
    press('M', { target: { matches: () => true, isContentEditable: false } })
    press('m', { ctrlKey: true })
    press('m', { defaultPrevented: true, preventDefault() {} })
    assert.deepEqual(exits, [1], 'a field, a modifier and a handled key keep M')
    assert.equal(isMonitorToggleKey({ key: 'm', ctrlKey: false, altKey: false, metaKey: false,
      defaultPrevented: false, target: { matches: () => false, isContentEditable: false } }), true)
    press('f')
    assert.equal(fs.enters, 1, 'F asks fullscreen of the monitor root')
    globalThis.document.fullscreenElement = {}
    press('f')
    assert.equal(fs.exits, 1, 'F leaves fullscreen when in it')
    const inFs = press('Escape')
    assert.equal(fs.exits, 2, 'Esc leaves real fullscreen first')
    assert.equal(inFs.defaultPrevented, true)
    assert.deepEqual(exits, [1])
    globalThis.document.fullscreenElement = null
    press('Escape')
    assert.deepEqual(exits, [1, 1], 'the next Esc leaves the monitor, via the registry')
    refs[0].current.closest = () => ({})
    press('m')
    const hiddenEsc = press('Escape')
    assert.deepEqual(exits, [1, 1], 'a hidden monitor keeps no keys')
    assert.equal(hiddenEsc.defaultPrevented, false, 'Esc is left to whatever is shown instead')
    refs[0].current.closest = () => null
    for (const c of cleanups) c?.()
    press('m'); press('Escape')
    assert.deepEqual(exits, [1, 1], 'unmounting unwires both keys and the Esc registration')
  } finally {
    ;[globalThis.fetch, globalThis.document, globalThis.window, globalThis.MutationObserver] = old
  }
})
