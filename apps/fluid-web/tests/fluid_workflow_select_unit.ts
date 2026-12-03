/* Dedicated Workflow selection in the polished composer. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { bodyOf, emptyDraft, type Draft, type Use } from '../src/composer/draft'
import { triggerAt } from '../src/composer/trigger'
import { carriesActivities } from '../src/composer/Use'
import { chosenWorkflow, withWorkflow, without } from '../src/fluid/composer/selection'
import { slashItems } from '../src/fluid/composer/SlashPalette'
import { stepName, stepSummary, workflowRows, workflowsPath } from '../src/fluid/composer/WorkflowSelector'

let checks = 0
const eq = (a: unknown, b: unknown, what: string) => { assert.deepEqual(a, b, what); checks++ }
const ok = (a: unknown, what: string) => { assert.ok(a, what); checks++ }

const kinds = [
  { kind: 'workflow', form: { name: { input: 'text' }, activities: { input: 'activities' } }, authoring: { door: 'governance' } },
  { kind: 'discipline', form: { name: { input: 'text' } }, authoring: { door: 'governance' } },
  { kind: 'procedure', form: { steps: { input: 'activities' } }, authoring: { door: 'governance' } },
]
const procedural = carriesActivities(kinds)
eq([...procedural].sort(), ['procedure', 'workflow'], 'Workflow Kinds come from their declared activities input')
const registered = [
  { entry: 'ent-sw', kind: 'workflow', summary: 'Software change', secondary: 'Change software safely.', governs: true },
  { entry: 'ent-care', kind: 'discipline', summary: 'Care', secondary: 'Be careful.', governs: true },
  { entry: 'ent-rel', kind: 'procedure', summary: 'Release', secondary: '', governs: true },
]
eq(workflowRows(registered, kinds, {}).map((r) => r.entry), ['ent-sw', 'ent-rel'], 'dynamic Workflow rows only')
const listed = workflowRows(registered, kinds, {
  'ent-sw': { body: { activities: [{ key: 'plan', what: 'Plan the change' }, { key: 'test', what: 'Verify it' }] } },
  'ent-rel': { body: { steps: [{ key: 'ship', what: 'Ship it' }] } },
})
eq(listed.map((r) => [r.name, r.description, r.steps]), [
  ['Software change', 'Change software safely.', ['plan', 'test']],
  ['Release', '', ['ship']],
], 'names, recorded descriptions and steps by their short names; missing description stays missing')

/* A real Workflow's steps carry long instructions: the row names every step
   briefly and never shows the instruction text. */
const long = 'Name the parts, the files each owns and the seams between them, '.repeat(12)
const real = workflowRows([{ entry: 'ent-real', kind: 'workflow', summary: 'Software change', secondary: 'Changing Mentis', governs: true }], kinds, {
  'ent-real': { body: { activities: ['plan', 'implement', 'integrate', 'review', 'correct', 'record'].map((key) => ({ key, what: long })) } },
})[0]
eq(stepSummary(real.steps), 'plan · implement · integrate · review · correct · record', 'all six steps, by name')
ok(!stepSummary(real.steps).includes('Name the parts'), 'no instruction text in the row')
const keyless = workflowRows([{ entry: 'ent-k', kind: 'workflow', summary: 'K', governs: true }], kinds, {
  'ent-k': { body: { activities: [{ what: long }, { what: 'Ship it' }, { what: long }] } },
})[0].steps!
eq(keyless.length, 3, 'a step without a key still counts')
eq(keyless[1], 'Ship it', 'a short instruction is its own name')
ok(keyless[0].endsWith('…') && keyless[0].length <= 26, 'a long one is cut to a short lead: ' + keyless[0])
ok(stepSummary(keyless).length < 70, 'so the whole line stays compact')
eq(stepName({ what: 'Supercalifragilisticexpialidocious-and-more' }), 'Supercalifragilisticexpi…', 'one long word is cut too')
eq(stepSummary([]), 'No steps recorded.', 'no steps are said plainly')
eq(workflowsPath('workflow'), '/fluid/api/governed?state=standing&limit=200&kind=workflow', 'one read per Workflow Kind')

const sw = { entry: 'ent-sw', name: 'Software change' }
const rel = { entry: 'ent-rel', name: 'Release' }
let use = withWorkflow(undefined, sw)
eq(use, { governed: ['ent-sw'], said: { 'ent-sw': 'Software change' }, workflows: ['ent-sw'], workflowChoice: 'explicit' }, 'explicit choice')
use = withWorkflow(use, rel)
eq(use?.governed, ['ent-rel'], 'another explicit Workflow replaces it')
eq(chosenWorkflow(use), 'ent-rel', 'the chosen Workflow is visible to the composer')
eq(withWorkflow(use, 'automatic'), undefined, 'Automatic says nothing and preserves server default behavior')
eq(without(withWorkflow(undefined, sw), 'ent-sw'), undefined, 'clearing the explicit chip leaves no named material')

const draft = (u: Use | undefined): Draft => ({ ...emptyDraft(), text: 'Fix it', use: u })
eq(bodyOf(draft(withWorkflow(undefined, sw)), 'me', [], 'ask-mentis').governed, ['ent-sw'], 'explicit is carried')
ok(!('governed' in bodyOf(draft(withWorkflow(undefined, 'automatic')), 'me', [], 'ask-mentis')), 'Automatic sends no field')

const commands = (text: string, selector = true) => {
  const t = triggerAt(text, text.length)
  return t?.sigil === '/' ? slashItems(t.query, selector).map((i) => i.cmd.id) : null
}
eq(commands('/'), ['timer', 'form', 'workflows'], 'bare slash shows three categories, no individual Workflows')
for (const partial of ['/w', '/wor', '/workf', '/workflow', '/workflows']) {
  eq(commands(partial), ['workflows'], `${partial} keeps the category available for Enter`)
}
eq(commands('/use'), ['workflows'], 'search keyword finds the category')
eq(commands('/', false), ['timer', 'form'], 'a composer without the dedicated surface does not offer it')

const src = fileURLToPath(new URL('../src/', import.meta.url))
const composer = readFileSync(src + 'fluid/Composer.tsx', 'utf8')
eq((composer.match(/<WorkflowSelector\b/g) ?? []).length, 1, 'one selector component is rendered once')
ok(!composer.includes('Use…</button>') && !composer.includes('aria-label="use"'), 'the generic Use control is removed')
ok(composer.includes('>Workflow</button>'), 'the toolbar has the dedicated Workflow control')
ok(composer.includes("else if (cmdId === 'workflows') openWorkflow()"), 'the slash category opens the shared path')
ok(composer.includes('onClick={() => openWorkflow(true)}>Workflow</button>'), 'the toolbar opens that same path')
ok(composer.includes('onClick={() => openWorkflow()}'), 'the configuration chip opens that same path')
const selector = readFileSync(src + 'fluid/composer/WorkflowSelector.tsx', 'utf8')
ok(selector.includes('workflowsPath(kind)') && selector.includes('[...declared.keys()]'), 'available Workflows are read dynamically, per declared Kind')
ok(selector.includes("'/api/entries/'"), 'recorded details supply descriptions and steps')
ok(selector.includes("'/api/context?'"), 'the applicable default comes from the server composition read')
ok(selector.includes('No description recorded.'), 'missing descriptions are said plainly')
ok(!selector.includes('Also directs work'), 'no generic governed records appear')
ok(selector.includes("c.getAttribute('aria-pressed') === 'true'"), 'Enter on an empty search keeps the current choice')

console.log(`fluid workflow select: ${checks} checks passed`)
