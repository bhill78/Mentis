/* Board scope WIRING (integration of Part F): the scope field a custom board
 * is edited with, and the honest sentence the board header says for a scoped
 * read. The filter itself is `src/ops/scope.ts`'s and is driven by
 * `ops_scope_unit.ts`; this drives only the integration's pure parts
 * (`src/ops/boards.ts`: parseScopeInput, scopeWords), through real
 * `filterByScope` results so the words always describe a result the filter
 * can actually answer. */
import assert from 'node:assert/strict'
import test from 'node:test'

import { parseScopeInput, scopeWords, windowSince } from '../src/ops/boards'
import { filterByScope } from '../src/ops/scope'
import { workOverviewPath } from '../src/work/api'
import type { ExecutionState, WorkItem, WorkOverview } from '../src/work/contract'

const executions = (over: Partial<Record<ExecutionState | 'total', number>> = {}) => ({
  finished: 0, failed: 0, running: 0, not_started: 0, unknown: 0, total: 0, ...over,
})

let n = 0
const item = (conversation: string): WorkItem => ({
  expectation: `opr-wire${(n += 1).toString().padStart(8, '0')}`,
  title: 'A piece of work',
  group: 'in_flight',
  status_words: 'In flight',
  state: 'in_flight',
  state_source: 'recorded',
  objective_met: null,
  met_at: null,
  decisions_open: 0,
  executions: executions(),
  agents: ['@Builder'],
  origin: { turn: 'ent-turn00000001', number: 1, conversation, conversation_name: null },
  replies: null,
  last_activity_at: null,
  why_unknown: null,
})

const noOmissions: WorkOverview['omitted'] = {
  needs_you: 0, in_flight: 0, completed: 0, returned: 0, unknown: 0,
}

test('typed ids become a scope: split on spaces and commas, de-duplicated', () => {
  assert.deepEqual(parseScopeInput('ent-a ent-b'), { conversations: ['ent-a', 'ent-b'] })
  assert.deepEqual(parseScopeInput(' ent-a, ent-b,,ent-a '), { conversations: ['ent-a', 'ent-b'] })
})

test('an empty or blank field is the whole Brain (null), per BoardScope', () => {
  assert.equal(parseScopeInput(''), null)
  assert.equal(parseScopeInput('   '), null)
  assert.equal(parseScopeInput(' , ,, '), null)
})

test('an unscoped result has no scope sentence: the board is the whole read', () => {
  const r = filterByScope([item('ent-c1')], null, noOmissions)
  assert.equal(scopeWords(r), null)
  assert.equal(scopeWords(filterByScope([], parseScopeInput(''), noOmissions)), null)
})

test('a whole scoped read says it is complete for this read', () => {
  const r = filterByScope([item('ent-c1'), item('ent-c2')], parseScopeInput('ent-c1 ent-c2'), noOmissions)
  assert.equal(scopeWords(r), 'scoped to 2 conversations · complete for this read')
})

test('an id this read did not carry is named, without claiming it is wrong or idle', () => {
  const r = filterByScope([item('ent-c1')], parseScopeInput('ent-c1 ent-gone'), noOmissions)
  const words = scopeWords(r)
  assert.ok(words !== null)
  assert.ok(words.includes('1 not in this read'), words)
  assert.ok(words.includes('ent-gone'), words)
  assert.ok(words.includes('no open work shown, or not carried'), words)
  assert.ok(words.endsWith('may be incomplete'), words)
})

/* SERVER-WINDOWED READ WIRING (host seam): the board's window choice becomes
 * the read's `active_since` through the same pure parts OpsSurface composes
 * (`windowSince` -> `workOverviewPath`), and 'all' sends no `active_since`
 * at all, exactly as the prototype's unscoped read. */
test('the board\'s window is handed to the server read verbatim; all reads unscoped', () => {
  const now = Date.parse('2026-12-07T12:00:00.000Z')
  const since = windowSince('48h', now)
  assert.equal(since, '2026-12-05T12:00:00.000Z')
  const path = workOverviewPath({ viewer: 'ent-me', activeSince: since })
  assert.ok(path.includes(`active_since=${encodeURIComponent(since as string)}`), path)
  assert.equal(windowSince('all', now), null)
  assert.ok(!workOverviewPath({ viewer: 'ent-me', activeSince: windowSince('all', now) })
    .includes('active_since'), 'window \'all\' must read unscoped')
})

test('the source read\'s own truncation is said even when every id matched', () => {
  const omitted: WorkOverview['omitted'] = { ...noOmissions, in_flight: 3 }
  const r = filterByScope([item('ent-c1')], parseScopeInput('ent-c1'), omitted)
  const words = scopeWords(r)
  assert.ok(words !== null)
  assert.equal(words, 'scoped to 1 conversation · source read omitted 3 · may be incomplete')
})
