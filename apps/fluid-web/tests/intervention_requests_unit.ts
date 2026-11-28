/* OWNER INTERVENTION REQUESTS CARRY WHAT THE OWNER NEEDS (D, 2026-11-28),
 * checked without a server or a browser: an ask's steps are read in order and
 * validated as the backends validate them (C2); a reference keeps the asker's
 * own label and folds its excerpt (C3); a decision id in words is read as its
 * question, by that exact id only (C4); what Mentis does not hold is said (C7). */
import assert from 'node:assert/strict'
import { gapWords, statusOf, stepsOf, unheldOf, unheldWords, WITHDRAW_RESUMES_FORM } from '../src/experimental/decisionPresentation'
import { folded, folds, EXCERPT_CHARS, EXCERPT_LINES } from '../src/experimental/excerptFold'
import { besideWords, questionOf } from '../src/decisionWords'
import { declaredRef, questionsOf, singleAsks, PRIMARY_ROLE, type About, type Ref } from '../src/quiet2/needs/inspect'

let checks = 0
const eq = (a: unknown, b: unknown, what: string) => { assert.deepEqual(a, b, what); checks++ }
const ok = (a: unknown, what: string) => { assert.ok(a, what); checks++ }

const presentation = (more: Record<string, unknown> = {}) => ({
  version: 1, type: 'free_response', scope: 'Say where the credential is stored.', stages: [],
  primary: null, primary_reason: 'An action, not an artifact.', ...more,
})
const ask = (more: Record<string, unknown> = {}) => ({
  id: 'opr-aaaaaaaaaaaa', expects: 'decision', form: 'opr-ffffffffffff',
  question: 'Where is the Experiment 09 credential stored?', because: 'Experiment 09 needs it.',
  presentation: presentation(more),
})

/* -- C2: steps ------------------------------------------------------------------ */
const steps = ['Open the Tailscale admin console, Settings > OAuth clients', '  Generate a client with devices:core  ', 7, '']
eq(stepsOf(ask({ steps })), ['Open the Tailscale admin console, Settings > OAuth clients', 'Generate a client with devices:core'],
  'each step that is words, in order, trimmed')
eq(stepsOf(ask()), [], 'no steps recorded: none drawn')
eq(stepsOf({ presentation: { version: 2, steps: ['x'] } }), [], 'an unsupported version is not read as version 1')
eq(statusOf(ask({ steps: ['One', 'Two'] })), { state: 'complete', problems: [] }, 'valid steps keep a question complete')
for (const bad of [[], [''], ['x'.repeat(601)], Array(21).fill('ok'), 'one step']) {
  const s = statusOf(ask({ steps: bad }))
  eq(s.problems, [{ path: 'presentation.steps', code: 'steps_array_1_to_20' }], `steps ${JSON.stringify(bad).slice(0, 30)} are the backends' problem`)
}
eq(gapWords({ path: 'presentation.steps', code: 'steps_array_1_to_20' }), 'What it asks you to do was not recorded as steps this page can show.', 'the steps problem has words')
eq(gapWords({ path: 'question', code: 'self_contained_question_required' }), 'The question itself says nothing once its references are set aside.', 'the C1 refusal has words')

/* -- C7: what Mentis does not hold ---------------------------------------------- */
eq(unheldOf({ unheld: ['C:\\Work\\homelab\\SETUP.md', '', 3, 'homelab commit aaaaaaaaaaaa'] }),
  ['C:\\Work\\homelab\\SETUP.md', 'homelab commit aaaaaaaaaaaa'], 'each unheld reference, as kept')
eq(unheldOf({}), [], 'none kept, none said')
ok(unheldWords('SETUP.md').startsWith('Not held in Mentis: SETUP.md.'), 'said as not held in Mentis')

/* -- C5: what withdrawing on a form now says -------------------------------------- */
ok(WITHDRAW_RESUMES_FORM.includes('restate the question in full'), 'the withdrawal says the asker is told to restate')

/* -- C3: excerpts and labels ---------------------------------------------------- */
eq(folds('short'), false, 'a short excerpt does not fold')
const lines = ['one', 'two', 'three', 'four', 'five', 'six'].join('\n')
eq(folds(lines), true, `more than ${EXCERPT_LINES} lines folds`)
eq(folded(lines), 'one\ntwo\nthree\nfour…', 'folded to its first lines')
const long = 'word '.repeat(200)
ok(folds(long) && folded(long).length <= EXCERPT_CHARS + 1 && folded(long).endsWith('…'), 'a long line folds at a word')
const resolved: Ref = { id: 'ent-cccccccccccc', type: 'post', label: "I'll check the report first", available: true, state: 'ok',
  why: null, opens: 'post', relation: 'x', excerpt: 'Scopes: devices:core' }
const d = declaredRef({ kind: 'record', id: 'ent-cccccccccccc', label: 'Setup steps', availability: resolved }, PRIMARY_ROLE)!
eq([d.label, d.excerpt, d.relation], ['Setup steps', 'Scopes: devices:core', PRIMARY_ROLE], "the asker's label, the resolution's excerpt")
const gone = declaredRef({ kind: 'record', id: 'ent-dddddddddddd', label: 'Setup', availability: { ...resolved, id: 'ent-dddddddddddd', state: 'deleted', label: null } }, PRIMARY_ROLE)!
eq(gone.label, null, 'a reference that cannot be read is not dressed in the asker label')

/* -- per question: steps and unheld ---------------------------------------------- */
const about = (refs: unknown[]): About => ({ id: 'opr-ask', kind: 'form', form: 'opr-form', says: 's', asked_by_name: '@B',
  subject: [], evidence: [], context: [], referenced: [], question_references: refs as About['question_references'] })
const one = about([{ expectation: 'opr-1', presentation: presentation({ steps: ['Do it'] }), unheld: ['SETUP.md'] }])
eq(singleAsks(one), { steps: ['Do it'], unheld: ['SETUP.md'] }, 'one question: its steps and unheld')
eq(questionsOf(one), [], 'one question is not drawn as several')
const two = about([{ expectation: 'opr-1', presentation: presentation({ steps: ['A'] }) }, { expectation: 'opr-2', unheld: ['x.md'] }])
eq(questionsOf(two).map((q) => [q.id, q.steps, q.unheld]), [['opr-1', ['A'], []], ['opr-2', [], ['x.md']]], 'each question its own')
eq(singleAsks(two), { steps: [], unheld: [] }, 'several questions: none pooled as the item\'s')

/* -- C4: a decision id read as its question -------------------------------------- */
const read = { expectations: [
  { id: 'opr-8888f56bbfd0', expects: 'decision', question: 'Where can Experiment 09 read\n a credential?' },
  { id: 'opr-111111111111', expects: 'review', question: 'not a decision' },
  { id: 'opr-222222222222', expects: 'decision' }] }
eq(questionOf(read, 'opr-8888f56bbfd0'), 'Where can Experiment 09 read a credential?', 'by its exact id, whitespace read as one space')
eq(questionOf(read, 'opr-111111111111'), null, 'not a decision: nothing added')
eq(questionOf(read, 'opr-222222222222'), null, 'no question carried: nothing guessed')
eq(questionOf(read, 'opr-333333333333'), null, 'an id the read did not answer for: nothing')
eq(questionOf(null, 'opr-8888f56bbfd0'), null, 'no read: nothing')
eq(besideWords('Merge it?'), '“Merge it?”', 'quoted whole')
ok(besideWords('word '.repeat(60).trim(), 40).endsWith('…”'), 'cut at a word where long')

console.log(`intervention requests: ${checks} checks`)
