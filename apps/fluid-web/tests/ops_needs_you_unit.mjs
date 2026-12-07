import { registerHooks } from 'node:module'
import { readFileSync, existsSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { test } from 'node:test'
import assert from 'node:assert/strict'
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
    if (url.endsWith('.css')) return { format: 'module', source: '', shortCircuit: true }
    if (/\.tsx?$/.test(url)) return { format: 'module', shortCircuit: true,
      source: ts.transpileModule(readFileSync(fileURLToPath(url), 'utf8'), {
        compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX },
      }).outputText }
    return next(url, context)
  },
})
const { triageItem } = await import('../src/ops/NeedsYou.tsx')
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
