import { readFileSync } from 'node:fs'
import assert from 'node:assert/strict'

const source = readFileSync(new URL('../src/quiet2/ops/BoardEditor.tsx', import.meta.url), 'utf8')

assert.match(source, /onApply\?: \(value: OpsConfiguration\) => Promise<string \| null> \| string \| null/)
assert.match(source, /const error = onApply \? await onApply\(value\) : saveConfiguration\(brainKey, value\)/)
assert.match(source, /if \(!onApply\) onApplied\(value\)/)
assert.match(source, /if \(error\) setMessage\(error\)/)
assert.match(source, /setMessage\('Operations configuration saved\.'\)/)

const applyBlock = source.slice(source.indexOf('const apply = async'), source.indexOf('const exportConfig'))
assert.ok(applyBlock.indexOf('await onApply(value)') < applyBlock.indexOf('setMessage(\'Operations configuration saved.\')'))
assert.ok(applyBlock.indexOf('await onApply(value)') < applyBlock.indexOf('setResetting(false)'))
console.log('7 ProjectionSettings onApply/fallback source checks passed')
