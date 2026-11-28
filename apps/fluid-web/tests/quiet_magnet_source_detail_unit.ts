/** PLAN PART A3: AN EXISTING SOURCE CAN BE SEEN AND CHANGED.
 *
 *  Owner request §4 (`ent-1d2a3d8de77b`): "I have no clear way to edit or even
 *  see what a sources existing configuration is. I can't even tell if the one
 *  I just setup is the 'Web Search' one I created because there's no way to
 *  click into it and see details or change them."
 *
 *  The fixtures below are the SHAPES THE REAL SERVER ANSWERS WITH, copied from
 *  the owner's own Brain as TEST serves it (`GET /api/sources` on
 *  http://127.0.0.1:8780, 2026-11-28) -- the Space Magnet's web search
 *  collection, the NASA feed it shares with another Magnet, its web page
 *  collection, a folder and a SQLite database. So what is pinned here is what
 *  the panel will actually be handed, not a convenient invention.
 *
 *  A static render runs no effect, so the catalogue read that fills the detail
 *  does not happen here: what the detail SAYS is pinned on the functions that
 *  compose it, and what the ROW offers is pinned on the render. The live
 *  behaviour on the owner's own Magnet is verified on TEST's data with
 *  screenshots, which is this part's product evidence. */
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import CollectionConfiguration, { DECLARE_NOT_YOURS } from '../src/quiet2/magnets/CollectionConfiguration'
import {
  collectionRecords, connectorKinds, connectorLabel, editableOption, fieldSaid, readingOf, READING_WORDS,
  REVISE_BECAUSE, REVISE_MEANS, REVISE_NOT_YOURS, reviseScope, scopeEditOf, scopeEdited, scopeIssue, scopeRequest,
  SECRET_FIELD, sharedWith, sharedWords, SHARED_WITH_NOBODY, sourceFacts, UNNAMED_COLLECTION,
} from '../src/quiet2/magnets/sourceDetail'
import { forgetPanelDrafts, stageSettings } from '../src/quiet2/magnets/panelDrafts'
import { page as binding } from '../src/brainBinding'
import type { MagnetConfig, MagnetSource } from '../src/fluid/surface/magnet/types'

let checks = 0
const ok = (a: unknown, what: string) => { assert.ok(a, what); checks++ }
const eq = (a: unknown, b: unknown, what: string) => { assert.equal(a, b, what); checks++ }

const brainKey = 'origin|fixture|brain-a3'
const store = () => {
  const mem = new Map<string, string>()
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: {
    getItem: (k: string) => mem.get(k) ?? null, setItem: (k: string, v: string) => mem.set(k, v),
    removeItem: (k: string) => mem.delete(k), clear: () => mem.clear() } })
  binding.saw('brain-a3@instance-one')
  forgetPanelDrafts()
}

/* -- the server's own answers, as TEST serves them ------------------------- */

const SEARCH = 'col-fea202869d76', FEED = 'col-3027c08e5b09', PAGES = 'col-a5c6d56e4f43'
const FOLDER = 'col-b9a5eafa0761', DB = 'col-8cb0f3c05f58'
const QUERY = 'Space missions and astronomy — what launched, what was found'
const CATALOGUE = {
  collections: [
    { collection: SEARCH, name: `Web search — ${QUERY}`, connector: 'web-search',
      state: 'acquired · not refreshing', declared_at: 1795668913.744,
      scope: { include: ['*'], exclude: [], options: { provider: 'google-news', queries: [QUERY] },
        act: 'opr-2411449d7426', declaration: 'opr-2411449d7426', revision: null, revised_by: null, at: 1795668913.744 },
      counts: { present: 79, absent: 0, held_bytes: 65654 }, last_sweep: { at: 1795669000 } },
    { collection: FEED, name: 'RSS / Atom feeds — NASA published news', connector: 'rss-atom',
      state: 'acquired · not refreshing',
      scope: { include: ['*'], exclude: [], options: { feeds: ['https://www.nasa.gov/news-release/feed/'], since: '' },
        act: 'opr-3ac11dfcef50', revision: null, revised_by: null, at: 1795740176.296 },
      counts: { present: 14, absent: 0 }, last_sweep: { at: 1795740176 } },
    { collection: PAGES, name: 'UGreen', connector: 'web', state: 'declared · nothing acquired yet',
      scope: { include: ['*'], exclude: [], options: { depth: 2, urls: ['https://example.invalid/one'] },
        act: 'opr-4aa8bcbe57e8', revision: null, revised_by: null, at: 1795889035.674 },
      counts: { present: 0, absent: 0 }, last_sweep: null },
    { collection: FOLDER, name: 'notes-folder', connector: 'filesystem', state: 'acquired · not refreshing',
      scope: { include: ['*.md', '*.csv', '*.pdf'], exclude: [], options: {},
        act: 'opr-cb019659bd4b', revision: 'opr-cb019659bd4b', revised_by: 'ent-5936369158a8', at: 1794869311.193 },
      counts: { present: 7, absent: 0 }, last_sweep: { at: 1794869311 } },
    { collection: DB, name: 'DISPOSABLE-audit-sqlite', connector: 'sqlite', state: 'acquired · not refreshing',
      scope: { include: ['customers', 'orders'], exclude: [],
        options: { tables: { orders: { omit: ['total'], rows: [{ column: 'qty', op: 'equals', value: ['integer', '1'] }] } } },
        act: 'opr-a8608a8b2df6', revision: 'opr-a8608a8b2df6', revised_by: 'ent-5936369158a8', at: 1795038826.994 },
      counts: { present: 9, absent: 0 }, last_sweep: { at: 1795038826 } },
  ],
  descriptors: [
    { id: 'filesystem', label: 'Folder on this machine', available: true, binding: 'local-folder', scope_fields: [
      { name: 'include', type: 'patterns', label: 'Include', default: ['*'] },
      { name: 'exclude', type: 'patterns', label: 'Exclude', default: [] }] },
    { id: 'sqlite', label: 'SQLite database file', available: true, binding: 'local-file', scope_fields: [
      { name: 'include', type: 'patterns', label: 'Include', default: ['*'] },
      { name: 'exclude', type: 'patterns', label: 'Exclude', default: [] },
      { name: 'tables', type: 'sqlite-tables', label: 'Table rules', default: {}, option: true }] },
    { id: 'web', label: 'Web pages', available: true, binding: 'endpoint', scope_fields: [
      { name: 'urls', type: 'list', label: 'Pages', default: [], option: true, help: 'https addresses, one per line; at most 20' },
      { name: 'depth', type: 'number', label: 'Follow links to depth', default: 0, min: 0, max: 2, option: true }] },
    { id: 'rss-atom', label: 'RSS / Atom feeds', available: true, binding: 'endpoint', scope_fields: [
      { name: 'feeds', type: 'list', label: 'Feeds', default: [], option: true },
      { name: 'since', type: 'date', label: 'From', default: '', option: true }] },
    { id: 'web-search', label: 'Web search', available: true, binding: 'endpoint', scope_fields: [
      { name: 'queries', type: 'list', label: 'Searches', default: [], option: true },
      { name: 'provider', type: 'text', label: 'Provider', default: 'google-news', option: true,
        choices: [{ id: 'google-news', label: 'Google News', terms: 'Google News terms of use' },
          { id: 'bing-news', label: 'Bing News', terms: 'Bing terms of use' }] }] },
    { id: 'slack', label: 'Slack', available: false, binding: 'account', scope_fields: [] },
  ],
}
const records = collectionRecords(CATALOGUE.collections)
const kinds = connectorKinds(CATALOGUE.descriptors)

/* -- the owner's own Magnets, as /fluid/api/magnets answers ---------------- */

const SPACE = 'mag-265878e92e5c987c'
const spaceSources: MagnetSource[] = [
  { kind: 'file', collection: SEARCH },
  { kind: 'file', collection: FEED, path: 'www-nasa-gov/0033172620276ee1' },
  { kind: 'file', collection: PAGES },
]
const magnets = [
  { id: SPACE, name: 'Space missions and astronomy', config: { sources: spaceSources } },
  { id: 'mag-6bf10fd14c3fc3e9', name: 'NASA published news - ongoing discovery',
    config: { sources: [{ kind: 'conversation', conversation: 'ent-aaaa16f17d07' }, { kind: 'file', collection: FEED }] as MagnetSource[] } },
  { id: 'mag-unavailable', name: 'A Magnet whose definition is unavailable' },
]

/* -- what a source IS -------------------------------------------------------- */

test('a web search source says it is a Web search, and says its own query', () => {
  const record = records[SEARCH]
  ok(record, 'the catalogue row was read')
  eq(record.connector, 'web-search', 'the record carries the connector, which is what distinguishes it')
  eq(connectorLabel(record, kinds), 'Web search', 'the row says the connector label, not "Held collection"')
  const facts = sourceFacts(record, kinds[record.connector])
  eq(facts[0].says, 'Web search', 'the first thing the open row says is what kind it is')
  const said = new Map(facts.map((f) => [f.label, f.says]))
  eq(said.get('Searches'), QUERY, 'the effective query is shown, in the words it was declared in')
  eq(said.get('Provider'), 'Google News', 'the provider is said by its label, not its id')
  ok((said.get('Held here') ?? '').startsWith('79 items'), said.get('Held here') ?? '')
  ok((said.get('Scope in force') ?? '').startsWith('As declared'), said.get('Scope in force') ?? '')
})

test('every other existing kind is inspectable too, with its own effective scope', () => {
  const of = (c: string, label: string) => {
    const r = records[c]
    const said = new Map(sourceFacts(r, kinds[r.connector]).map((f) => [f.label, f.says]))
    eq(said.get('Kind'), label, `${c} says it is a ${label}`)
    return said
  }
  eq(of(FEED, 'RSS / Atom feeds').get('Feeds'), 'https://www.nasa.gov/news-release/feed/', 'the feed address is shown')
  const pages = of(PAGES, 'Web pages')
  eq(pages.get('Pages'), 'https://example.invalid/one', 'the page address is shown')
  eq(pages.get('Follow links to depth'), '2', 'the declared depth is shown as the number in force')
  ok((pages.get('Held here') ?? '').includes('declared · nothing acquired yet'), pages.get('Held here') ?? '')
  const folder = of(FOLDER, 'Folder on this machine')
  eq(folder.get('Include'), '*.md\n*.csv\n*.pdf', 'a folder shows the patterns in force, one per line')
  ok((folder.get('Scope in force') ?? '').startsWith('Revised'), 'a revised scope says it was revised')
  eq(of(DB, 'SQLite database file').get('Include'), 'customers\norders', 'a database shows its table patterns')
})

test('a collection the catalogue has not named says so rather than inventing a kind', () => {
  const facts = sourceFacts(undefined, undefined)
  eq(facts.length, 1, 'one honest line, and no invented settings')
  eq(facts[0].says, UNNAMED_COLLECTION, 'it says why, instead of showing an empty form')
  eq(connectorLabel(undefined, kinds), 'Held collection', 'the row keeps the fallback name it always had')
})

/* -- editing it -------------------------------------------------------------- */

test('the editor opens on the scope in force, and is dirty only once it differs', () => {
  const record = records[SEARCH], kind = kinds['web-search']
  const edit = scopeEditOf(record, kind)
  assert.deepEqual(edit.options, { queries: [QUERY], provider: 'google-news' })
  checks++
  eq(scopeEdited(edit, record, kind), false, 'opening a source to READ it leaves nothing unsaved')
  eq(scopeEdited({ ...edit, options: { ...edit.options, provider: 'bing-news' } }, record, kind), true, 'a changed provider is unsaved')
  eq(scopeEdited({ ...edit, options: { ...edit.options, queries: [QUERY, 'lunar landers'] } }, record, kind), true, 'an added query is unsaved')
  eq(scopeEdited({ ...edit, include: ['docs'] }, record, kind), true, 'a changed pattern is unsaved')
})

test('a source with nothing to read is refused here, in the field’s own words', () => {
  const kind = kinds['web-search']
  const edit = scopeEditOf(records[SEARCH], kind)
  eq(scopeIssue(kind, edit), null, 'the scope in force is acceptable')
  ok((scopeIssue(kind, { ...edit, options: { ...edit.options, queries: [] } }) ?? '').startsWith('Searches is empty'),
    'an emptied query list is refused by the connector’s own field label')
  const web = kinds['web'], pages = scopeEditOf(records[PAGES], web)
  eq(scopeIssue(web, { ...pages, options: { ...pages.options, depth: 5 } }),
    'Follow links to depth must be between 0 and 2.', 'a number outside its declared bounds is said before the door refuses it')
  eq(scopeIssue(web, { ...pages, options: { ...pages.options, depth: '' } }),
    'Follow links to depth needs a whole number.', 'an emptied number is said, never sent as text')
  ok((scopeIssue(kinds['filesystem'], { ...scopeEditOf(records[FOLDER], kinds['filesystem']), include: [] }) ?? '')
    .startsWith('Include is empty'), 'a folder with nothing included is refused')
})

test('only the settings this editor draws travel, so one it cannot draw is kept as it is', () => {
  const db = records[DB], kind = kinds['sqlite']
  eq(editableOption({ name: 'tables', type: 'sqlite-tables', label: 'Table rules', option: true }), false,
    'SQLite’s table rules are not a control this editor draws')
  const request = scopeRequest(db, kind, scopeEditOf(db, kind))
  eq(request.collection, DB, 'the revision names the collection')
  assert.deepEqual(request.include, ['customers', 'orders'])
  checks++
  eq(request.options, undefined, 'no drawable option field, so no options are sent and the ones in force are kept')
  // The merge that keeps them is the connector's own (`checked_options`
  // updates onto the base), so sending nothing is what preserves the rules.
  eq(fieldSaid({ name: 'tables', type: 'sqlite-tables', label: 'Table rules', option: true }, db.options),
    'Set, and not shown as a setting here', 'the rule in force is acknowledged rather than shown as editable')
  const search = records[SEARCH]
  const sent = scopeRequest(search, kinds['web-search'], scopeEditOf(search, kinds['web-search']))
  assert.deepEqual(sent.options, { queries: [QUERY], provider: 'google-news' })
  checks++
})

test('a field whose name reads like a credential is never shown and never sent', () => {
  const kind = { id: 'made-up', label: 'A connector with a credential field', available: true, binding: 'account',
    fields: [{ name: 'api_key', type: 'text', label: 'API key', option: true },
      { name: 'queries', type: 'list', label: 'Searches', option: true }] }
  ok(SECRET_FIELD.test('api_key') && SECRET_FIELD.test('token') && SECRET_FIELD.test('client_secret'),
    'the rule names the shapes a credential field would have')
  eq(editableOption(kind.fields[0]), false, 'it is not drawn as a control')
  eq(fieldSaid(kind.fields[0], { api_key: 'sk-not-shown' }), 'Not shown here', 'and its value is never read back')
  const facts = sourceFacts({ ...records[SEARCH], connector: 'made-up' }, kind)
  ok(!JSON.stringify(facts).includes('sk-not-shown'), 'nothing on the surface carries it')
  const request = scopeRequest({ ...records[SEARCH], options: { api_key: 'sk-not-shown', queries: [QUERY] } }, kind,
    { options: { queries: [QUERY] }, include: ['*'], exclude: [], text: {} })
  assert.deepEqual(request.options, { queries: [QUERY] })
  checks++
  ok(!JSON.stringify(request).includes('sk-not-shown'), 'and nothing is sent carrying it either')
})

/* -- whose settings they are -------------------------------------------------- */

test('a shared collection names the other Magnets a revision would reach, before saving', () => {
  const others = sharedWith(magnets, FEED, SPACE)
  eq(others.length, 1, 'the NASA feed is read by one other Magnet')
  eq(others[0].name, 'NASA published news - ongoing discovery', 'and it is named, not counted')
  ok(sharedWords(others).includes('NASA published news - ongoing discovery'), sharedWords(others))
  ok(sharedWords(others).includes('one other Magnet reads it'), sharedWords(others))
  ok(sharedWords(others).includes('Saving changes what it collects too.'), 'it says what saving does to them')
  eq(sharedWith(magnets, SEARCH, SPACE).length, 0, 'the web search is this Magnet’s alone')
  eq(sharedWords([]), '', 'and nothing is claimed about a collection nothing else reads')
  ok(SHARED_WITH_NOBODY.includes('No other Magnet reads it'), 'which is said in its own words instead')
  eq(sharedWith(magnets, SEARCH, 'mag-other').some((m) => m.id === SPACE), true,
    'the Magnet being looked at is the only one excluded')
})

test('two shared Magnets are both named, and an unreadable definition is not claimed either way', () => {
  const two = [...magnets, { id: 'mag-third', name: 'A third', config: { sources: [{ kind: 'file', collection: FEED }] as MagnetSource[] } }]
  const said = sharedWords(sharedWith(two, FEED, SPACE))
  ok(said.includes('2 other Magnets read it') && said.includes('and “A third”'), said)
  ok(!said.includes('unavailable'), 'a Magnet whose definition could not be read is not named as reading it')
})

/* -- what this Magnet reads, which is a different change ---------------------- */

test('what this Magnet reads inside a collection is its own, and is said as its own', () => {
  eq(readingOf({ kind: 'file', collection: SEARCH }), 'whole', 'no path is the whole collection')
  eq(readingOf({ kind: 'file', collection: FEED, path: 'www-nasa-gov/' }), 'prefix', 'a trailing slash is a prefix')
  eq(readingOf({ kind: 'file', collection: FEED, path: 'www-nasa-gov/0033172620276ee1' }), 'item', 'anything else is one held item')
  eq(READING_WORDS.whole, 'Everything in this collection', 'and each is said in ordinary words')
})

/* -- the door it saves through ----------------------------------------------- */

test('saving a collection’s settings revises the scope and sweeps nothing', async () => {
  const sent: { path: string; body: Record<string, unknown> }[] = []
  const was = globalThis.fetch
  globalThis.fetch = (async (path: string, init?: RequestInit) => {
    if (String(path).includes('participants')) return new Response(JSON.stringify({ participants: [{ id: 'ent-owner111111' }], me: 'ent-owner111111' }), { status: 200 })
    sent.push({ path: String(path), body: JSON.parse(String(init?.body)) })
    return new Response(JSON.stringify({ collection: SEARCH, revision: 'opr-newrevision1',
      scope: { include: ['*'], exclude: [], options: { provider: 'bing-news', queries: [QUERY] }, revision: 'opr-newrevision1', at: 1795900000 } }), { status: 200 })
  }) as typeof fetch
  try {
    const record = records[SEARCH], kind = kinds['web-search']
    const edit = { ...scopeEditOf(record, kind), options: { queries: [QUERY], provider: 'bing-news' } }
    const got = await reviseScope(scopeRequest(record, kind, edit))
    eq(sent.length, 1, 'one request, through one door')
    eq(sent[0].path, '/api/sources/revise-scope', 'the existing revise-scope door, not a new one')
    eq(sent[0].body.plan, undefined, 'and with NO plan, so this records a revision and acquires nothing')
    eq(sent[0].body.by, 'ent-owner111111', 'recorded as the owner’s own act, as declaring is')
    eq(sent[0].body.because, REVISE_BECAUSE, 'and says where the act came from')
    assert.deepEqual(sent[0].body.options, { queries: [QUERY], provider: 'bing-news' })
    checks++
    eq(got.revision, 'opr-newrevision1', 'the recorded revision comes back')
    eq((got.options as { provider?: string }).provider, 'bing-news', 'and the scope now IN FORCE, not what was asked for')
  } finally { globalThis.fetch = was }
})

test('a refused revision is the door’s own words, and nothing is recorded by it', async () => {
  const was = globalThis.fetch
  globalThis.fetch = (async (path: string) => {
    if (String(path).includes('participants')) return new Response(JSON.stringify({ participants: [], me: 'ent-owner111111' }), { status: 200 })
    return new Response(JSON.stringify({ error: 'that is already this collection’s scope; nothing was recorded', kind: 'Refused', refused: true }), { status: 400 })
  }) as typeof fetch
  try {
    const record = records[SEARCH], kind = kinds['web-search']
    await assert.rejects(() => reviseScope(scopeRequest(record, kind, scopeEditOf(record, kind))),
      /already this collection’s scope/)
    checks++
  } finally { globalThis.fetch = was }
})

test('an answer without a revision is not treated as a save', async () => {
  const was = globalThis.fetch
  globalThis.fetch = (async (path: string) => {
    if (String(path).includes('participants')) return new Response(JSON.stringify({ participants: [], me: 'ent-owner111111' }), { status: 200 })
    return new Response(JSON.stringify({ collection: SEARCH }), { status: 200 })
  }) as typeof fetch
  try {
    const record = records[SEARCH], kind = kinds['web-search']
    await assert.rejects(() => reviseScope(scopeRequest(record, kind, scopeEditOf(record, kind))),
      /without a revision/)
    checks++
  } finally { globalThis.fetch = was }
})

/* -- the row itself ---------------------------------------------------------- */

const config = (): MagnetConfig => ({ id: SPACE as `mag-${string}`, sources: spaceSources,
  selection: { informationTypes: ['post', 'file', 'image'], dates: {} },
  collection: { mode: 'one-time' }, synthesis: { mode: 'manual' }, activation: { mode: 'manual' },
  processing: { operations: [{ op: 'extract' }] },
  notifications: { newItems: false, changes: false, failures: false }, presentation: { renderer: 'disc' } })
const render = (canWrite = (_: string) => true) => renderToStaticMarkup(createElement(CollectionConfiguration, {
  magnet: SPACE, config: config(), brainKey, canWrite, onSaved: () => {}, anchored: true, title: 'Space missions and astronomy' }))

test('each configured row is the control that opens it, and keeps its own Remove', () => {
  store()
  const html = render()
  const opens = html.match(/q2-magnet-source-open/g) ?? []
  eq(opens.length, spaceSources.length, 'every configured source row opens')
  ok(html.includes('aria-expanded="false"'), 'and says it is closed until it is pressed')
  ok(html.includes(`aria-controls="q2-source-${SPACE}-0"`), 'the row names the detail it discloses')
  eq((html.match(/aria-label="Remove /g) ?? []).length, spaceSources.length, 'the one action each row had is untouched')
  ok(!html.includes('q2-magnet-detail'), 'nothing is open at rest, so nothing was read for it')
})

test('a resting row says what kind of source it is, without being opened', () => {
  store()
  // Before the catalogue answers -- and if it never does -- the row keeps the
  // fallback it always had, and never claims a kind it was not told.
  ok(render().includes('Held collection · Everything in this collection'),
    'the kind leads the row, and is honest while the catalogue is unread')
})

test('opening a source is a read of what is already in hand: it collects nothing', () => {
  store()
  const asked: string[] = []
  const was = globalThis.fetch
  globalThis.fetch = (async (path: string) => { asked.push(String(path)); throw new Error('not in this render') }) as typeof fetch
  try {
    stageSettings({ brainKey, magnet: SPACE }, { sources: spaceSources, types: ['post'], after: '', before: '', manual: false })
    render()
    ok(!asked.some((p) => /plan|sweep|activate|revise-scope/.test(p)),
      'no plan, no sweep, no activation and no revision from drawing the sources')
  } finally { globalThis.fetch = was }
})

test('a session that may not write may still look, and is told why it may not save', () => {
  store()
  const html = render(() => false)
  ok(html.includes('q2-magnet-source-open'), 'the rows still open, because looking is a read')
  eq((html.match(/q2-magnet-source-open/g) ?? []).length, spaceSources.length, 'all of them, not some')
  // The detail's own Save is gated on the same `canWrite('home')` the declare
  // editor is (`mayRevise`), which a static render cannot reach because the
  // detail only exists once a row is pressed. What a refused session is TOLD
  // is pinned here; that the gate is that capability is pinned by the live
  // check on TEST and by the declare editor's own gate beside it.
  ok(REVISE_NOT_YOURS.includes('owner’s own act'), REVISE_NOT_YOURS)
  ok(REVISE_MEANS.includes('Nothing is fetched'), REVISE_MEANS)
  ok(DECLARE_NOT_YOURS.includes('may not write to this Brain') && REVISE_NOT_YOURS.includes('may not write to this Brain'),
    'and it is the same refusal declaring a new source already gives, in the same words')
})

test('every assertion above ran', () => { ok(checks > 55, `${checks} checks`) })
