/* rev3 (batch E, 89013514): ON A REPLY, A GOVERNED GRANT MUST NOT DROP WHAT
 * THE WORK HOLDS. The governed catalogue (`GET /api/authority`) and what the
 * Work holds now (`GET /api/continuation`) are two reads; the catalogue is
 * static and usually answers first. Until the continuation read has settled
 * on the one Work this reply continues, an explicit `authority` -- which
 * REPLACES the Work's -- cannot be built without dropping something, so no
 * authority-changing choice is taken: not a governed tick, not "Does this
 * work only" / "May coordinate". A failed read fails closed the same way and
 * says so. The reviewer's probe: held = organising + submit_job, the owner
 * ticks initiate_release while the read is pending -> was ["initiate_release"]. */
import assert from 'node:assert/strict'
import { bodyOf, emptyDraft, type Addressee } from '../src/composer/draft'
import { authorityHeld, keepGrants, toggleGrant, type AuthorityCatalogue, type Continuation } from '../src/fluid/composer/grants'

const ORG = ['open_topic', 'open_conversation', 'summon_participant', 'propose_material', 'respond', 'write_source', 'coordinate']
const cat: AuthorityCatalogue = { organising: ORG, governed: [
  { operation: 'initiate_release', name: 'Deploy releases to TEST', allows: 'Deploy an existing release to TEST ...' },
  { operation: 'submit_job', name: 'Run jobs on linked machines', allows: 'Run build, test or verification jobs ...' },
] }
const who: Addressee = { participant: 'p1', alias: '@Caretaker', dispatch: true }
const spec = (a: Addressee) =>
  bodyOf({ ...emptyDraft(), text: 'go', to: [a] }, 'p-me', [], 'ask-mentis', { continuing: true }).dispatch[0] as Record<string, unknown>
const holds = [...ORG, 'submit_job']
const one = (authority?: string[]): Continuation => ({ kind: 'read', candidates: 1,
  inherited: { number: 1, coordinate: true, authority, consentMode: 'ask', followUp: undefined, live: true } })

/* 1. the reviewer's probe, exactly: the catalogue has settled, the continuation
   read has not -- the click is refused, nothing in the draft changes */
const pending = authorityHeld({ kind: 'reading' }, cat, false)
assert.equal(pending.kind, 'unsettled')
assert.equal(toggleGrant(who, 'initiate_release', cat, pending), null, 'a grant while the work is being read is refused')
assert.equal(toggleGrant(who, 'initiate_release', cat, null as never), null, 'no held state at all fails closed, never "new Work"')
assert.equal(keepGrants({ ...who, coordinate: false, decided: ['coordinate'] }, cat, pending), null, 'nor "Does this work only"')
assert.equal(keepGrants({ ...who, coordinate: true, decided: ['coordinate'] }, cat, pending), null, 'nor "May coordinate"')
assert.equal('authority' in spec(who), false, 'nothing chosen: the reply sends no authority and the work keeps what it has')

/* 2. the read settles: the same click keeps coordination and submit_job */
const settled = authorityHeld(one(holds), cat, false)
assert.equal(settled.kind, 'held')
const added = toggleGrant(who, 'initiate_release', cat, settled)!
assert.deepEqual(spec(added).authority, [...ORG, 'initiate_release', 'submit_job'])

/* 3. a failed read fails closed and says why */
const failed = authorityHeld({ kind: 'failed', why: 'HTTP 503' }, cat, false)
assert.equal(failed.kind, 'unsettled')
assert.match(failed.kind === 'unsettled' ? failed.why : '', /HTTP 503/)
assert.equal(toggleGrant(who, 'submit_job', cat, failed), null)
assert.equal(keepGrants({ ...who, coordinate: false, decided: ['coordinate'] }, cat, failed), null)

/* 4. other states where what the work holds is not known: more than one
   candidate, a server that did not report the authority, the catalogue not
   read yet (its governed operations could not be told from the rest) */
for (const c of [{ kind: 'read', candidates: 2, inherited: null } as Continuation, one(undefined), { kind: 'unknown' } as Continuation]) {
  const h = authorityHeld(c, cat, false)
  assert.equal(h.kind, 'unsettled', JSON.stringify(c))
  assert.equal(toggleGrant(who, 'submit_job', cat, h), null)
}
assert.equal(authorityHeld(one(holds), null, false).kind, 'unsettled')

/* 5. a reply that continues no Work starts new Work: a grant is that Work's whole authority */
const fresh = authorityHeld({ kind: 'read', candidates: 0, inherited: null }, cat, false)
assert.equal(fresh.kind, 'new')
assert.deepEqual(spec(toggleGrant(who, 'submit_job', cat, fresh)!).authority, ['submit_job'])
assert.equal(authorityHeld({ kind: 'new' }, null, false).kind, 'new', 'new Work needs nothing read first')

/* 6. a choice already made is the owner's whole choice and is not touched by
   the read settling later (a restored draft keeps it) */
const chosen = { ...who, grants: ['submit_job'], organising: ORG, coordinate: true, decided: ['coordinate' as const] }
assert.deepEqual(spec(chosen).authority, [...ORG, 'submit_job'])
console.log('quiet_reply_authority_race_unit: ok')
