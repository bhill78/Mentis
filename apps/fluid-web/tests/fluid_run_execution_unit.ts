/* A run's reach in Fluid after run consent was retired (2026-12-10): no
 * dispatch spec and no Ask Mentis submission carries `consent`, even from a
 * draft an older page left holding one; the chip and a run's line say the
 * runtime and Task Gravity; a run's Execution Mode and its permission history
 * are read from `GET /api/runs/<run>/execution`; a historical permission
 * form's `operation` still reaches its drawn group. */
import assert from 'node:assert/strict'
import { bodyOf, emptyDraft, type Addressee } from '../src/composer/draft'
import { tokenOf } from '../src/fluid/composer/words'
import { runLine } from '../src/fluid/runs/gravity'
import { BY_WORDS, executionPath } from '../src/fluid/runs/execution'
import { runModesOf } from '../src/quiet2/activity/records'
import { groupsOf, type Ask, type Read } from '../src/experimental/decisions'

const who: Addressee = { participant: 'p1', alias: '@Orbit', dispatch: true }
/* a draft restored from an older page's tab storage may still hold a consent */
const legacy = { consent: { mode: 'all', workspaces: [String.raw`C:\Work\MARS`] } } as unknown as Partial<Addressee>
const spec = (a: Addressee) => bodyOf({ ...emptyDraft(), text: 'go', to: [a] }, 'p-me', []).dispatch[0] as Record<string, unknown>

// the composer never sends `consent`: the server refuses it (422)
assert.equal('consent' in spec(who), false)
assert.equal('consent' in spec({ ...who, ...legacy }), false)
const ask = bodyOf({ ...emptyDraft(), text: 'go', askMentis: { coordinate: true, ...(legacy as object) } }, 'p-me', []) as Record<string, unknown>
assert.deepEqual(ask.ask_mentis, { coordinate: true })
// Execution Mode is unaffected
assert.deepEqual(spec({ ...who, executionMode: 'sandboxed' }).execution_mode, 'sandboxed')
// Task Gravity is its own field
assert.deepEqual(spec({ ...who, followUp: 1 }).follow_up, { depth: 1 })

// the chip: runtime and side work
assert.equal(tokenOf({ ...who, runtime: 'claude' }, []), 'claude · asks before side work')

// a run's line: participant, runtime, side work
assert.equal(runLine({ participant_name: 'Orbit', runtime: 'codex', follow_up: 'ask' }), 'Orbit · codex · Asks before pursuing side work')

// the run's Execution Mode and history come from the execution route
assert.equal(executionPath('opr-1/x'), '/api/runs/opr-1%2Fx/execution')
assert.deepEqual(runModesOf({ run: 'r', history: [], execution: { mode: 'sandboxed', source: 'runtime-default', mechanism: null, isolation: 'sandbox',
  permission_enforcement: null, acknowledged: null, applied_by_mars: true } })?.lines, ["Execution: Sandboxed (runtime's default) · in a sandbox"])
// historical answerers are said as retired where what answered them was
assert.equal(BY_WORDS.owner, 'you')
assert.match(BY_WORDS.task, /retired/)

// a permission form's operation reaches the group; a form without one, and an ask on its own post, carry null
const asked = (id: string, form?: string): Ask => ({ id, expects: 'decision', of: 'p-me', by_alias: '@Orbit', response_present: false, form })
const operation = { summary: String.raw`Edit examples\run_turn.py with PowerShell`, category: 'edit', within: false, outside: ['writes outside the approved workspaces'], command: 'Set-Content ...' }
const r: Read = {
  post: { id: 't1', number: 4, author: 'p-orbit', author_alias: '@Orbit', topics: [], conversation: 'c1' },
  you: 'p-me',
  expectations: [asked('e1', 'f1'), asked('e2', 'f2'), asked('e3')],
  decision_forms: [
    { form: 'f1', post: 't1', pending: true, conversation: 'c1', asked_by: 'p-orbit', questions: [{ expectation: 'e1' }], operation },
    { form: 'f2', post: 't1', pending: true, conversation: 'c1', asked_by: 'p-orbit', questions: [{ expectation: 'e2' }] },
  ],
}
assert.deepEqual(groupsOf(r).map((x) => [x.key, x.operation]), [['e3', null], ['f1', operation], ['f2', null]])

console.log('fluid run execution: ok')
