/* Unit tests for Workflows and the `/` palette:
 * 1. the main slash menu holds one Workflows category, never Workflow records
 * 2. `/timer` and `/form` still match, and come first
 * 3. path text (`/usr/bin`, `//C:\`), URLs and `a/soft` fall through as before
 * 4. opening the selector from `/` drops the token (`dropToken`)
 * 5. a chosen Workflow is carried as `governed` wherever work is asked for,
 *    and record-only / reply paths send none, as before
 * 6. the register's rows are read as name + id (`workflowsOf`)
 */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dropToken, workflowsOf } from '../src/fluid/composer/workflows'
import { withWorkflow } from '../src/fluid/composer/selection'
import { slashItems } from '../src/fluid/composer/SlashPalette'
import { triggerAt } from '../src/composer/trigger'
import { bodyOf, emptyDraft, type Draft } from '../src/composer/draft'

let checks = 0
const eq = (a: unknown, b: unknown, what: string) => { assert.deepEqual(a, b, what); checks++ }
const ok = (a: unknown, what: string) => { assert.ok(a, what); checks++ }

/** What the composer would show for this text with the caret at its end. */
const shown = (text: string) => {
  const t = triggerAt(text, text.length)
  return t?.sigil === '/' ? slashItems(t.query, true).map((i) => i.cmd.id) : null
}
const rows = (text: string) => {
  const t = triggerAt(text, text.length)
  return t?.sigil === '/' ? slashItems(t.query, true).map((i) => [i.cmd.id, i.cmd.name, i.cmd.title]) : null
}

// 1. one Workflows category
eq(rows('/'), [
  ['timer', '/timer', 'Timer'],
  ['form', '/form', 'Forms'],
  ['workflows', '/workflows', 'Workflows'],
], 'Timer, Forms and Workflows are peer categories, commands first')
eq(rows('/workflow'), [['workflows', '/workflows', 'Workflows']], 'singular alias')
eq(rows('/workflows'), [['workflows', '/workflows', 'Workflows']], 'complete plural command remains selectable')
eq(rows('/workf'), [['workflows', '/workflows', 'Workflows']], 'partial command')
eq(shown('please do /workflows'), ['workflows'], 'mid-sentence /workflows')
eq(shown('/soft'), [], 'an individual Workflow name is not a slash row')
eq(shown('/zzz'), [], 'nothing matches: no rows')
eq(slashItems('', false).map((i) => i.cmd.id), ['timer', 'form'], 'without the selector, the commands as before')
eq(slashItems('t', false).map((i) => i.cmd.id), ['timer'], 'and they still filter')

// 2. commands still work
eq(shown('/timer'), ['timer'], '/timer still matches the timer')
eq(shown('/form'), ['form'], '/form still matches forms')
eq(shown('/poll'), ['form'], 'command keywords still match')

// 3. paths and fall-through
eq(shown('/usr/bin'), [], '/usr/bin opens nothing pickable, so Enter falls through to the textarea')
eq(shown('see /usr/bin/env'), [], 'mid-sentence path likewise')
eq(shown('//C:\\Work\\notes'), null, '//C:\\ opens no slash palette')
eq(shown('open //C:\\Work'), null, 'mid-sentence //C:\\ opens no slash palette')
eq(shown('https://example.org/soft'), null, 'a URL opens nothing')
eq(shown('a/soft'), null, '/ jammed against a word opens nothing')

// 4. the token goes when the selector opens from `/`
const t = triggerAt('fix the build /workflows', 24)!
const out = dropToken('fix the build /workflows', t)
eq(out, { text: 'fix the build ', caret: 14 }, 'the /… token is removed')
eq(dropToken('a /workflow b', triggerAt('a /workflow b', 11)!), { text: 'a b', caret: 2 }, 'one space kept between words')
eq(dropToken('/workflows', triggerAt('/workflows', 10)!), { text: '', caret: 0 }, 'token alone')

// 5. carried as `governed`
const SW = { entry: 'ent-sw', name: 'Software change' }
const base: Draft = { ...emptyDraft(), text: out.text }
const picked: Draft = { ...base, use: withWorkflow(base.use, SW) }
eq(picked.use, { governed: ['ent-sw'], said: { 'ent-sw': 'Software change' }, workflows: ['ent-sw'], workflowChoice: 'explicit' },
  'chosen with the chip label, remembered as the Workflow')
eq(bodyOf(picked, 'me', [], 'ask-mentis').governed, ['ent-sw'], 'Ask Mentis carries governed')
const working: Draft = { ...picked, to: [{ participant: 'p-1', alias: '@Quill', dispatch: true }] }
eq(bodyOf(working, 'me', []).dispatch[0].governed, ['ent-sw'], 'a dispatched request carries governed')
ok(!('governed' in bodyOf({ ...picked, action: 'record-only' }, 'me', [], 'ask-mentis')), 'record-only sends no governed, as today')
ok(!('governed' in bodyOf(picked, 'me', [], 'record-only')), 'a reply (record-only fallback) sends no governed, as today')

// alongside legacy governed material already on the draft
const legacy: Draft = { ...base, use: { governed: ['ent-x'], said: { 'ent-x': 'Other' } } }
eq(withWorkflow(legacy.use, SW), { governed: ['ent-x', 'ent-sw'], said: { 'ent-x': 'Other', 'ent-sw': 'Software change' }, workflows: ['ent-sw'], workflowChoice: 'explicit' },
  'added after legacy material, keeping its labels')

// no duplicates
const twice: Draft = { ...picked, use: withWorkflow(picked.use, SW) }
eq(twice.use!.governed, ['ent-sw'], 'choosing again leaves it attached once')
eq(bodyOf(twice, 'me', [], 'ask-mentis').governed, ['ent-sw'], 'and the request names it once')

// 6. the register's rows (useWorkflows, read by the Work view)
eq(workflowsOf({ groups: { standing: [
  { entry: 'ent-sw', kind: 'workflow', summary: ' Software change ', governs: true },
  { entry: 'ent-blank', kind: 'workflow', summary: '', governs: true },
] } }), [{ entry: 'ent-sw', name: 'Software change' }], 'name from summary; unnamed rows left out')
eq(workflowsOf(null), [], 'nothing read: nothing offered')
eq(workflowsOf({}), [], 'no groups: nothing offered')

// the composers wire `/workflows` to the dedicated selector
const src = fileURLToPath(new URL('../src/', import.meta.url))
const composer = readFileSync(src + 'fluid/Composer.tsx', 'utf8')
ok(composer.includes("else if (cmdId === 'workflows') openWorkflow()"), 'the full composer opens the selector from /')
ok(composer.includes('dropToken(draft.text, t)'), 'and drops the token first')
const quiet = readFileSync(src + 'quiet/composer/Composer.tsx', 'utf8')
ok(quiet.includes("cmdId === 'workflows' ? openWorkflow()"), 'the Quiet Mark 1 composer opens the same selector from /')
eq((quiet.match(/<WorkflowSelector\b/g) ?? []).length, 1, 'with the one shared component')
ok(quiet.includes('dropToken(draft.text, t)'), 'and drops the token first too')
const hook = readFileSync(src + 'fluid/composer/useWorkflows.ts', 'utf8')
ok(hook.includes('/fluid/api/governed?state=standing&kind=workflow'), 'the register read stays standing Workflows only')

console.log(`fluid slash workflows: ${checks} checks passed`)
