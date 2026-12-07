/* The Fluid composer sends like the Quiet composer: Ctrl/⌘ Enter or the
 * button, never a plain Enter (a plain Enter sent text typed as keystrokes at
 * its first newline, and the rest was lost: ent-16e865efec52). */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { sendKey } from '../src/fluid/composer/sendKey'

assert.equal(sendKey({ key: 'Enter' }), null, 'plain Enter inserts a newline, it does not send')
assert.equal(sendKey({ key: 'Enter', shiftKey: true }), null, 'Shift+Enter continues the line, it does not send')
assert.equal(sendKey({ key: 'Enter', ctrlKey: true }), 'send', 'Ctrl+Enter sends')
assert.equal(sendKey({ key: 'Enter', metaKey: true }), 'send', 'Cmd+Enter sends')
assert.equal(sendKey({ key: 'Enter', altKey: true }), 'record-only', 'Alt+Enter sends as record only')
assert.equal(sendKey({ key: 'Enter', altKey: true, shiftKey: true }), null, 'Alt+Shift+Enter is not a send')
assert.equal(sendKey({ key: 'a', ctrlKey: true }), null)

const src = readFileSync(fileURLToPath(new URL('../src/fluid/Composer.tsx', import.meta.url)), 'utf8')
assert.ok(!/if \(e\.key === 'Enter'\) \{ e\.preventDefault\(\); void go\(\)/.test(src), 'no plain-Enter send left in the Fluid composer')
assert.ok(src.includes('routeKey(e, trigger ? paletteKeys.current : null, e.nativeEvent.isComposing)'), 'keys are routed with IME composition first among the sends (routeKey, fluid_composer_integrity_unit)')
assert.ok(src.indexOf("if (route === 'composing') return") < src.indexOf("route === 'record-only'"), 'IME check comes before sending')
console.log('fluid composer send key: ok')
