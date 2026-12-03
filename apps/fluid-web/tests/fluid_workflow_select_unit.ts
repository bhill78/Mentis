/* Unit tests for choosing the Workflow a request is done under (lane pmwf):
 * 1. the selector's groups are read by declaration (Kinds that declare activities)
 * 2. one Workflow at a time: choose, replace, choose again, Default clears
 * 3. other material is toggled beside it exactly as Use… did
 * 4. what is SENT: `governed` only; no choice sends no `governed` (today's default)
 * 5. `/workflow` is offered where the composer has the selector, and only there
 * 6. "Use…" and `/workflow` open the same selector (one component, one code path)
 */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { chosenWorkflow, grouped, narrowed, toggled, withWorkflow, without } from '../src/fluid/composer/selection'
import { attachWorkflow } from '../src/fluid/composer/workflows'
import { slashItems, type SlashItem } from '../src/fluid/composer/SlashPalette'
import { triggerAt } from '../src/composer/trigger'
import { bodyOf, emptyDraft, type Draft, type Use } from '../src/composer/draft'
import { carriesActivities } from '../src/composer/Use'

let checks = 0
const eq = (a: unknown, b: unknown, what: string) => { assert.deepEqual(a, b, what); checks++ }
const ok = (a: unknown, what: string) => { assert.ok(a, what); checks++ }

// 1. groups by declaration
const kinds = [
  { kind: 'workflow', form: { name: { input: 'text' }, activities: { input: 'activities' } }, authoring: { door: 'governance' } },
  { kind: 'discipline', form: { name: { input: 'text' } }, authoring: { door: 'governance' } },
  { kind: 'procedure', form: { steps: { input: 'activities' } }, authoring: { door: 'governance' } },
]
const procedural = carriesActivities(kinds)
eq([...procedural].sort(), ['procedure', 'workflow'], 'a Kind is a Workflow by its declared activities input, never by name')
const rows = [
  { entry: 'ent-sw', kind: 'workflow', summary: 'Software change', governs: true },
  { entry: 'ent-care', kind: 'discipline', summary: 'Care', governs: true },
  { entry: 'ent-rel', kind: 'procedure', summary: 'Release', governs: true },
]
const g = grouped(rows, procedural)
eq(g.workflows.map((r) => r.entry), ['ent-sw', 'ent-rel'], 'Workflows first, in register order')
eq(g.other.map((r) => r.entry), ['ent-care'], 'the rest below, as Use… listed them')

// 1b. what is typed narrows at once, before the register answers for it
eq(narrowed(rows, 'soft', '').map((r) => r.entry), ['ent-sw'], 'typed but not yet asked: narrowed here')
eq(narrowed(rows, 'DISCIP', null).map((r) => r.entry), ['ent-care'], 'by Kind too, any case')
eq(narrowed(rows, 'soft', 'soft').length, 3, "once the register answered for these words, its answer stands")
eq(narrowed(rows, '', 'soft').length, 3, 'nothing typed: everything held')

// 2. one Workflow at a time
const sw = { entry: 'ent-sw', name: 'Software change' }
const rel = { entry: 'ent-rel', name: 'Release' }
let use = withWorkflow(undefined, sw)
eq(use, { governed: ['ent-sw'], said: { 'ent-sw': 'Software change' }, workflows: ['ent-sw'] }, 'chosen')
eq(chosenWorkflow(use), 'ent-sw', 'and read back as the Workflow')
use = withWorkflow(use, rel)
eq(use?.governed, ['ent-rel'], 'another replaces it')
eq(chosenWorkflow(use), 'ent-rel', 'the new one is the Workflow')
eq(withWorkflow(use, rel)?.governed, ['ent-rel'], 'the same again stays once')
eq(withWorkflow(use, null), undefined, 'Default with nothing else named: absent, i.e. nothing said')
eq(chosenWorkflow(undefined), null, 'nothing chosen: no Workflow')

// 3. other material beside it
let both = toggled(withWorkflow(undefined, sw), { entry: 'ent-care', summary: 'Care' })
eq(both?.governed, ['ent-sw', 'ent-care'], 'a Discipline beside the Workflow')
both = withWorkflow(both, rel)
eq(both?.governed, ['ent-care', 'ent-rel'], 'changing the Workflow keeps the Discipline')
eq(withWorkflow(both, null)?.governed, ['ent-care'], 'Default clears only the Workflow')
eq(chosenWorkflow(withWorkflow(both, null)), null, 'and none is the Workflow then')
eq(toggled(toggled(undefined, { entry: 'ent-care', summary: 'Care' }), { entry: 'ent-care', summary: 'Care' }), undefined,
  'toggling the last one off leaves nothing said')
eq(without(both, 'ent-rel')?.governed, ['ent-care'], 'the chip × removes it')
eq(chosenWorkflow(without(both, 'ent-rel')), null, 'and the request has no Workflow')
eq(without(withWorkflow(undefined, sw), 'ent-sw'), undefined, 'the last chip × leaves nothing said')
// the `/name` quick pick reads a choice the same way
const quick = attachWorkflow({ ...emptyDraft(), use: withWorkflow(undefined, sw) }, { entry: 'ent-rel', name: 'Release' })
eq(quick.use?.governed, ['ent-rel'], '/name replaces the Workflow chosen before, as the selector does')
// a draft saved before this change (no `workflows`) keeps what it named
eq(withWorkflow({ governed: ['ent-old'] }, sw)?.governed, ['ent-old', 'ent-sw'], 'an older draft keeps what it named')

// 4. what is sent
const draft = (u: Use | undefined): Draft => ({ ...emptyDraft(), text: 'Fix it', use: u })
const ask = bodyOf(draft(withWorkflow(undefined, sw)), 'me', [], 'ask-mentis')
eq(ask.governed, ['ent-sw'], 'Ask Mentis carries the chosen Workflow as governed')
ok(!('workflows' in ask), 'the remembered kinds are never sent')
const asked = bodyOf({ ...draft(withWorkflow(undefined, sw)), to: [{ participant: 'p-1', alias: '@Quill', dispatch: true }] }, 'me', [])
eq(asked.dispatch[0].governed, ['ent-sw'], 'a request asked of somebody carries it')
ok(!('workflows' in asked.dispatch[0]), 'and nothing else new')
const plain = bodyOf({ ...emptyDraft(), text: 'Fix it' }, 'me', [], 'ask-mentis')
ok(!('governed' in plain), 'no Workflow chosen: no governed at all, so the default applies as today')
const plainAsked = bodyOf({ ...emptyDraft(), text: 'Fix it', to: [{ participant: 'p-1', alias: '@Quill', dispatch: true }] }, 'me', [])
ok(!('governed' in plainAsked.dispatch[0]), 'nor on a request asked of somebody')
ok(!('governed' in bodyOf(draft(withWorkflow(undefined, sw)), 'me', [], 'record-only')), 'record-only sends none, as today')

// 5. `/workflow`
const names = (items: SlashItem[]) => items.map((i) => (i.kind === 'command' ? i.cmd.id : 'wf:' + i.workflow.name))
const WF = [{ entry: 'ent-sw', name: 'Software change' }, { entry: 'ent-wf', name: 'Workflow review' }]
const shown = (text: string, selector = true) => {
  const t = triggerAt(text, text.length)
  return t && t.sigil === '/' ? names(slashItems(t.query, WF, selector)) : null
}
eq(shown('/'), ['workflow', 'timer', 'form', 'wf:Software change', 'wf:Workflow review'], 'bare / offers /workflow first')
eq(shown('/workflow'), ['workflow', 'wf:Workflow review'], '/workflow: the command, then Workflows so named')
eq(shown('/wor')?.[0], 'workflow', 'begun: /wor')
eq(shown('please /workflow'), ['workflow', 'wf:Workflow review'], 'mid-sentence')
eq(shown('/soft'), ['wf:Software change'], '/soft still finds the Workflow directly')
eq(shown('/use')?.[0], 'workflow', '"use" finds it too')
eq(shown('/', false), ['timer', 'form', 'wf:Software change', 'wf:Workflow review'], 'a palette without the selector never offers it')
eq(shown('/usr/bin'), [], 'paths still fall through')

// 6. one selector, one code path
const src = fileURLToPath(new URL('../src/', import.meta.url))
const composer = readFileSync(src + 'fluid/Composer.tsx', 'utf8')
eq((composer.match(/<UseSelector\b/g) ?? []).length, 1, 'the composer renders the selector in exactly one place')
ok(!composer.includes('function UsePanel'), 'the old Use… panel is gone, not kept beside it')
ok(composer.includes("else if (cmdId === 'workflow') openSelector()"), '/workflow opens it')
ok(/onClick=\{\(\) => setFloating\(floating === 'use' \? null : 'use'\)\}>Use…<\/button>/.test(composer), 'Use… opens it')
ok(/const openSelector = \(\) => \{[\s\S]*?setFloating\('use'\)/.test(composer), "both through floating === 'use'")
ok(/onWorkflow=\{pickWorkflow\}\s+selector\s/.test(composer), 'the composer offers /workflow')
ok(composer.includes('aria-label={`change Workflow ${label}`}'), 'the chosen Workflow chip opens the selector to change it')
const selector = readFileSync(src + 'fluid/composer/UseSelector.tsx', 'utf8')
ok(selector.includes('/fluid/api/governed?state=standing&limit=200'), 'read from the governed register, standing only, as Use… did')
ok(selector.includes('usable(') && selector.includes('carriesActivities('), 'what directs work, Workflows by declaration')
const quiet = readFileSync(src + 'quiet/composer/Composer.tsx', 'utf8')
ok(!/\sselector\s/.test(quiet.slice(quiet.indexOf('<SlashPalette'), quiet.indexOf('<SlashPalette') + 400)),
  "Quiet Mark 1's composer has no selector, so is not offered /workflow")

console.log(`fluid workflow select: ${checks} checks passed`)
