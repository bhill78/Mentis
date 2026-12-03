/* The main slash menu contains one Workflows category, never Workflow records. */
import assert from 'node:assert/strict'
import { triggerAt } from '../src/composer/trigger'
import { slashItems } from '../src/fluid/composer/SlashPalette'

let checks = 0
const eq = (a: unknown, b: unknown, what: string) => { assert.deepEqual(a, b, what); checks++ }
const shown = (text: string) => {
  const t = triggerAt(text, text.length)
  return t?.sigil === '/' ? slashItems(t.query, true).map((i) => [i.cmd.id, i.cmd.name, i.cmd.title]) : null
}

eq(shown('/'), [
  ['timer', '/timer', 'Timer'],
  ['form', '/form', 'Forms'],
  ['workflows', '/workflows', 'Workflows'],
], 'Timer, Forms and Workflows are peer categories')
eq(shown('/workflow'), [['workflows', '/workflows', 'Workflows']], 'singular alias')
eq(shown('/workflows'), [['workflows', '/workflows', 'Workflows']], 'complete plural command remains selectable')
eq(shown('/workf'), [['workflows', '/workflows', 'Workflows']], 'partial command')
eq(shown('/timer'), [['timer', '/timer', 'Timer']], 'Timer unchanged')
eq(shown('/form'), [['form', '/form', 'Forms']], 'Forms unchanged')
eq(shown('/soft'), [], 'an individual Workflow name is not a slash row')
eq(shown('/usr/bin'), [], 'paths still fall through')

console.log(`fluid slash workflow category: ${checks} checks passed`)
