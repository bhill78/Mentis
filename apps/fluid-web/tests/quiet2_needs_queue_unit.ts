/* THE NEEDS YOU INBOX'S DECISIONS (quiet2/needs/queue.ts), without React:
 *   - one row per open question of a form, never per form; answered,
 *     withdrawn or lapsed questions and other forms' questions are not listed;
 *   - the author's summary, group and recommendation are used, matched to an
 *     option by its label, and said in words where absent;
 *   - groups keep the order of their first decision and never join answers;
 *   - counts say decisions, not forms;
 *   - the copied text carries the question, options with consequences, the
 *     recommendation and why, scope, steps, evidence and where it was asked;
 *   - only what can be approved as it stands is offered for approval;
 *   - progress read back is sent again without the server's `at` (TEST 12-04: it was refused). */
import assert from 'node:assert/strict'
import type { Ask, Group } from '../src/experimental/decisions'
import type { NeedsItem } from '../src/needsItems'
import { approvable, countWords, decisionsOf, firstSentence, grouped, queueText, sendable, staleOf, summaryOf } from '../src/quiet2/needs/queue'

let checks = 0
const ok = (what: string, fn: () => void) => {
  try { fn() } catch (e) { console.error('FAILED: ' + what); throw e }
  checks++
}

const ask = (id: string, over: Partial<Ask> = {}): Ask => ({
  id, expects: 'decision', of: 'owner', by_alias: '@agent', response_present: false, form: 'opr-f0', ...over,
})
const opts = [{ label: 'Establish all five', consequence: 'They become standing governance.' }, { label: 'Leave them', consequence: 'Nothing changes.' }]
const asks = [
  ask('opr-a1', { question: 'Should Mentis hold the five standing requirements?', because: 'They are only in AGENTS.md.', options: opts,
    presentation: { version: 1, type: 'choice', scope: 'Governance', stages: ['other'], primary: { kind: 'record', id: 'ent-0123abcd', label: 'Drafts' },
      summary: 'Hold the five standing requirements in Mentis', group: 'Standing requirements',
      recommended: { answer: 'establish all five', because: 'You called each of them standing.' } } as never }),
  ask('opr-a2', { question: 'Is the browser-only test rule permanent? It was said on 11-28.', because: 'Said once.',
    presentation: { version: 1, type: 'free_response', scope: 'Testing', stages: [], primary: null, primary_reason: 'none', group: 'Programme notes',
      steps: ['Read the 11-28 note'], recommended: { answer: 'A note for this programme', because: 'It was said for this programme.' } } as never }),
  ask('opr-a3', { question: 'Which cleanup applies?', options: opts, response_present: true }),
  ask('opr-a4', { question: 'Keep the Quiet logo as it is?', options: opts, presentation: { version: 1, group: 'Standing requirements' } as never }),
  ask('opr-a5', { question: 'Findings?', options: [{ label: 'Pursue', per_finding: true }, { label: 'Drop' }] }),
]
const form: Group = { key: 'opr-f0', form: 'opr-f0', asks, post: null, conversation: 'ent-c1', because: null, operation: null }
const item: NeedsItem = {
  key: 'opr-f0', kind: 'decision', expects: 'decision', form: 'opr-f0', asks: ['opr-a1', 'opr-a2', 'opr-a3', 'opr-a4', 'opr-a5'],
  question: null, block: null, anchor: null, post: 'ent-p1', post_number: 7, lead: null, conversation: 'ent-c1',
  conversation_name: 'Governance consolidation', asked_by: 'ent-agent', asked_by_name: '@agent', because: null, at: 1,
}
const ds = decisionsOf([item, { ...item, key: 'input', kind: 'input' }], () => [form])

ok('one row per open question, in order; answered and other kinds left out', () => {
  assert.deepEqual(ds.map((d) => d.id), ['opr-a1', 'opr-a2', 'opr-a4', 'opr-a5'])
})
ok('summary, group and recommendation, matched by label', () => {
  assert.equal(ds[0].summary, 'Hold the five standing requirements in Mentis')
  assert.equal(ds[0].group, 'Standing requirements')
  assert.deepEqual(ds[0].recommended, { answer: 'establish all five', because: 'You called each of them standing.', option: 0 })
  assert.equal(ds[0].control, 'choice')
  assert.equal(ds[1].control, 'text')
  assert.equal(ds[1].recommended?.option, null)
  assert.equal(ds[2].recommended, null)
})
ok('said in words where the author gave none', () => {
  assert.equal(summaryOf(ask('x', { question: 'Is the rule permanent? It was said once.' })), 'Is the rule permanent?')
  assert.equal(ds[3].group, 'Governance consolidation')
  assert.ok(firstSentence('word '.repeat(60), 40).endsWith('…'))
  assert.ok(firstSentence('word '.repeat(60), 40).length <= 41)
})
ok('groups in the order of their first decision; counts are of decisions', () => {
  assert.deepEqual(grouped(ds).map((g) => [g.name, g.decisions.length]), [['Standing requirements', 2], ['Programme notes', 1], ['Governance consolidation', 1]])
  assert.equal(countWords(ds), '4 decisions in 3 groups')
  assert.equal(countWords(ds.slice(0, 1), 2), '1 decision · 2 deferred')
})
ok('only a recommendation that can be sent as it stands is approvable', () => {
  assert.equal(approvable(ds[0]), true)
  assert.equal(approvable(ds[1]), true, 'words are sent as the answer')
  assert.equal(approvable(ds[2]), false)
  assert.equal(approvable({ ...ds[3], recommended: { answer: 'Pursue', because: null, option: 0 } }), false, 'per-finding choices are answered on the post')
})
ok('the copied queue holds everything needed to discuss it elsewhere', () => {
  const t = queueText(ds, { decisions: { 'opr-a2': { deferred: true, text: 'a programme note' } }, discussions: {} })
  for (const want of ['# Decisions waiting for the owner', '4 decisions in 3 groups', '## Standing requirements', '### 1. Hold the five standing requirements in Mentis',
    '**Question:** Should Mentis hold the five standing requirements?', '**Why it is asked:** They are only in AGENTS.md.',
    '- A. Establish all five **(recommended)** — They become standing governance.', '- B. Leave them — Nothing changes.',
    '**Recommended:** establish all five — You called each of them standing.', '**What it decides:** Governance', '**Evidence:** Drafts (ent-0123abcd)',
    '*Decision opr-a1, in “Governance consolidation”, post #7, asked by @agent.*', '1. Read the 11-28 note', '*You deferred this one.*', '*Your draft: a programme note*']) {
    assert.ok(t.includes(want), want)
  }
  assert.ok(t.indexOf('## Programme notes') > t.indexOf('### 2. Keep the Quiet logo'), 'grouped, numbered through')
})
ok('kept progress for questions no longer open is found', () => {
  assert.deepEqual(staleOf({ decisions: { 'opr-a1': {}, 'opr-gone': {} }, discussions: {} }, new Set(ds.map((d) => d.id))), ['opr-gone'])
})
ok('an adoption request is a decision: Adopt or Decline, its presentation, approvable only to adopt', () => {
  const lone: Group = { key: 'opr-ad', form: null, asks: [ask('opr-ad', { form: undefined, because: 'Recommended: adopt.' })], post: null, conversation: 'ent-c2', because: null, operation: null }
  const adItem: NeedsItem = { ...item, key: 'opr-ad', form: null, asks: ['opr-ad'], conversation_name: 'Adoption requests' }
  const card = {
    request: 'ent-l1', ask: 'opr-ad', entry: 'ent-r1', kind: 'rule', governs: true, expects_falsifier: false,
    wording: { proposed: 'TEST is a persistent integration environment. It serves test/integration.', current: null },
    replaces: [], scope: null, limits: null, evidence: [], challenges: [],
    presentation: { summary: 'TEST stays the persistent integration environment', group: 'Adopt standing requirements',
      recommended: { answer: 'adopt', because: 'You called it standing on 11-19.' } },
  } as never
  const got = decisionsOf([adItem], () => [lone], (id) => (id === 'opr-ad' ? card : null))
  assert.equal(got.length, 1)
  const d = got[0]
  assert.equal(d.control, 'adopt')
  assert.equal(d.summary, 'TEST stays the persistent integration environment')
  assert.equal(d.group, 'Adopt standing requirements')
  assert.deepEqual(d.ask.options?.map((o) => o.label), ['Adopt', 'Decline'])
  assert.deepEqual(d.recommended, { answer: 'Adopt', because: 'You called it standing on 11-19.', option: 0 })
  assert.equal(approvable(d), true)
  assert.equal(approvable({ ...d, recommended: { answer: 'Decline', because: 'x', option: 1 } }), false, 'a decline owes its own reason')
  assert.equal(approvable({ ...d, adoption: { ...(card as object), expects_falsifier: true } as never }), false, 'a falsifier is owed')
  const bare = decisionsOf([adItem], () => [lone], () => ({ ...(card as object), presentation: null }) as never)[0]
  assert.equal(bare.summary, 'Adopt: TEST is a persistent integration environment.')
  assert.equal(bare.group, 'Governance to adopt')
  assert.equal(bare.recommended, null)
})
ok('progress is sent without the at it was read with', () => {
  assert.deepEqual(sendable({ text: 'a draft', deferred: true, at: 1796444000.5 }), { text: 'a draft', deferred: true })
  assert.deepEqual(sendable({ selected: true }), { selected: true })
  assert.equal(sendable(null), null)
})
console.log(`quiet2 needs queue: ${checks} checks`)
