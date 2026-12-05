/* Batch E (E-1, E-16, E-2): what Quiet sends when the owner grants a Work its
 * governed operations, places its run, and names its repository. The server
 * enforces each (`authority`, `node`, `repository` on the dispatch spec); the
 * page must send exactly what the owner chose, keep what a reply's work holds
 * unless the owner changes it, and say nothing where nothing was chosen. */
import assert from 'node:assert/strict'
import { bodyOf, emptyDraft, type Addressee } from '../src/composer/draft'
import { grantedAuthority, grantsWords, heldGoverned, keepGrants, nodeNote, nodeWords, repositoryOf, toggleGrant,
  type AuthorityCatalogue, type HeldAuthority } from '../src/fluid/composer/grants'

const ORG = ['open_topic', 'open_conversation', 'summon_participant', 'propose_material', 'respond', 'write_source', 'coordinate']
const cat: AuthorityCatalogue = { organising: ORG, governed: [
  { operation: 'initiate_release', name: 'Deploy releases to TEST', allows: 'Deploy an existing release to TEST ...' },
  { operation: 'submit_job', name: 'Run jobs on linked machines', allows: 'Run build, test or verification jobs ...' },
] }
const who: Addressee = { participant: 'p1', alias: '@Caretaker', dispatch: true }
const NEW: HeldAuthority = { kind: 'new' }
const held = (governed: string[], coordinate: boolean): HeldAuthority => ({ kind: 'held', governed, coordinate, coordinateDecided: false })
const spec = (a: Addressee, continuing = false) =>
  bodyOf({ ...emptyDraft(), text: 'go', to: [a] }, 'p-me', [], 'ask-mentis', { continuing }).dispatch[0] as Record<string, unknown>

// nothing chosen: no authority, node or repository is sent (unsaid stays unsaid)
for (const k of ['authority', 'node', 'repository']) assert.equal(k in spec(who), false, k)

// E-1, new Work: granting one governed operation sends it, alone without coordination ...
const jobs = toggleGrant(who, 'submit_job', cat, NEW)!
assert.deepEqual(jobs.grants, ['submit_job'])
assert.deepEqual(spec(jobs).authority, ['submit_job'])
// ... and after the organising set when the Work may coordinate (the demo's grant, chosen in the page)
const both = toggleGrant({ ...jobs, coordinate: true }, 'initiate_release', cat, NEW)!
assert.deepEqual(both.grants, ['initiate_release', 'submit_job'])
assert.deepEqual(spec(both).authority, [...ORG, 'initiate_release', 'submit_job'])
assert.equal(spec(both).coordinate, true)
// unticking the last on new Work says nothing again, never an explicit empty authority
const none = toggleGrant(jobs, 'submit_job', cat, NEW)!
assert.equal(none.grants, undefined)
assert.equal('authority' in spec(none), false)

// E-1, a reply: the work holds coordination + submit_job
const holds = [...ORG, 'submit_job']
const governedNow = heldGoverned(holds, cat)
assert.deepEqual(governedNow, ['submit_job'])
const inh = held(governedNow, true)
// adding a grant keeps what it holds, coordination included
const added = toggleGrant(who, 'initiate_release', cat, inh)!
assert.deepEqual(spec(added, true).authority, [...ORG, 'initiate_release', 'submit_job'])
// revoking: unticking the one it holds takes it back, coordination kept
const revoked = toggleGrant(who, 'submit_job', cat, inh)!
assert.deepEqual(revoked.grants, [])
assert.deepEqual(spec(revoked, true).authority, ORG)
// revoking everything on a work that does not coordinate is an explicit empty authority
const bare = toggleGrant(who, 'submit_job', cat, held(['submit_job'], false))!
assert.deepEqual(spec(bare, true).authority, [])
// "Does this work only" on a reply keeps its governed grants (was: authority [] dropped them)
const only = keepGrants({ ...who, coordinate: false, decided: ['coordinate'] }, cat, inh)!
assert.deepEqual(spec(only, true).authority, ['submit_job'])
// "May coordinate" on a reply keeps them too (was: the organising set alone)
const coord = keepGrants({ ...who, coordinate: true, decided: ['coordinate'] }, cat, inh)!
assert.deepEqual(spec(coord, true).authority, [...ORG, 'submit_job'])
// nothing held: the coordinate choice is sent as before
assert.deepEqual(spec(keepGrants({ ...who, coordinate: false, decided: ['coordinate'] }, cat, held([], false))!, true).authority, [])
assert.equal(grantedAuthority(who), undefined)
// the row's words
assert.equal(grantsWords([], cat), 'None')
assert.equal(grantsWords(['initiate_release', 'submit_job'], cat), 'Deploy releases to TEST · Run jobs on linked machines')

// E-16: the run's node is sent as chosen; this machine is `local`
assert.equal(spec({ ...who, node: 'node-d280c8d9de9c' }).node, 'node-d280c8d9de9c')
assert.equal(spec({ ...who, node: 'local' }).node, 'local')
const nodes = [{ node: 'node-a', label: 'R7 devbox Linux', status: 'linked' as const }, { node: 'node-b', label: 'Legion', status: 'not linked' as const }]
assert.equal(nodeWords(undefined, nodes), 'Where Mentis places it')
assert.equal(nodeWords('local', nodes), 'This machine')
assert.equal(nodeWords('node-a', nodes), 'R7 devbox Linux')
assert.deepEqual(nodeNote(nodes[1]), { note: 'not linked now', off: true })
assert.deepEqual(nodeNote({ node: 'n', label: 'x', status: 'linked', build_differs: 'b1 != b2' }).off, true)
assert.deepEqual(nodeNote(nodes[0]), { note: 'linked', off: false })

// E-2: the Work's repository, an absolute directory, as the server's repository spec
assert.deepEqual(spec({ ...who, repository: String.raw`C:\Work\Mentis-workspace\test\node-jobs-fl2` }).repository,
  { path: String.raw`C:\Work\Mentis-workspace\test\node-jobs-fl2` })
assert.equal(repositoryOf(String.raw`  C:\Work\x  `), String.raw`C:\Work\x`)
assert.equal(repositoryOf('C:/Work/x'), 'C:/Work/x')
assert.equal(repositoryOf('/home/me/src'), '/home/me/src')
assert.equal(repositoryOf(String.raw`\\server\share`), String.raw`\\server\share`)
assert.equal(repositoryOf(String.raw`\single`), null)
assert.equal(repositoryOf(String.raw`Work\x`), null)
assert.equal(repositoryOf(''), null)
// record-only sends no dispatch, so none of these
assert.deepEqual(bodyOf({ ...emptyDraft(), text: 'x', action: 'record-only', to: [{ ...both, node: 'local', repository: 'C:/x' }] }, 'p-me', []).dispatch, [])
console.log('quiet_work_grants_unit: ok')
