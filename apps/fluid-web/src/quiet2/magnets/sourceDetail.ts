/** A CONFIGURED SOURCE, OPENED: WHAT IT ACTUALLY IS, AND WHAT MAY BE CHANGED.
 *
 *  Owner request §4 (`ent-1d2a3d8de77b`): "I have no clear way to edit or even
 *  see what a sources existing configuration is. I can't even tell if the one I
 *  just setup is the 'Web Search' one I created because there's no way to click
 *  into it and see details or change them." So a configured row opens, in the
 *  same anchored Sources panel, on what the record already says about it.
 *
 *  NOTHING HERE IS GUESSED, AND NOTHING HERE IS A SECOND SOURCE MODEL. Every
 *  fact and every field comes from the one `/api/sources` read the panel
 *  already makes when it opens:
 *
 *    `collections[]`  each declared collection as the record holds it -- its
 *                     own name, its CONNECTOR, the scope in force
 *                     (`reading.overview` -> `sources.effective_scope`), what
 *                     is held, and when it was last swept.
 *    `descriptors[]`  each connector's own label and its own scope fields
 *                     (`registry.Descriptor.public`), which is what the editor
 *                     draws. Nothing in this file knows what a feed, a query
 *                     or a commit window is.
 *
 *  So a row that says "Web search" says it because the record says the
 *  collection's connector is `web-search`, and the query under it is the
 *  `queries` the effective scope carries -- not a shape this panel assumed
 *  from a Magnet source whose `kind` is `file` for every held collection.
 *
 *  ONE DOOR, THE EXISTING ONE. A change to a collection's own settings is
 *  recorded by `POST /api/sources/revise-scope` without a `plan`
 *  (`mentis.sources.registry.revise_scope`): the same door Manage Sources
 *  revises a scope through, the same owner attribution, the same
 *  `checked_options` refusals in the connector's own words. It records a
 *  revision and ACQUIRES NOTHING -- there is no plan and no sweep here, so
 *  opening a source never collects and saving one never fetches. What this
 *  MAGNET reads inside a collection is a different change, to the Magnet's own
 *  definition, and goes through the Magnet's own reconfigure save exactly as
 *  it always has.
 *
 *  SHARED IS SAID BEFORE IT IS SAVED. A collection is not the Magnet's: other
 *  Magnets may read the same one, and a revision reaches all of them. The
 *  Magnets that do are read from `/fluid/api/magnets` and named on the editor,
 *  above its Save, rather than discovered afterwards. */
import { post } from '../../api'
import { store } from '../../fluid/store'
import type { MagnetSource } from '../../fluid/surface/magnet/types'
import type { ScopeField } from '../../surfaces/sources/route'

/** One choice a connector offers for a `text` scope field (`web-search`'s
 *  providers, each with its own terms-of-use note). The registry puts it on
 *  the field; `ScopeField` does not name it, so it is named here rather than
 *  by widening the wizard's own type. */
export interface ScopeChoice { id: string; label: string; terms?: string; terms_url?: string | null }
export type DetailField = ScopeField & { choices?: ScopeChoice[] }
/** A connector as the catalogue describes it: every one the registry names,
 *  not only the ones a new source may be declared with. A collection whose
 *  connector is unavailable on this machine is still a collection this Magnet
 *  reads, and still has to say what it is. */
export interface ConnectorKind { id: string; label: string; available: boolean; binding: string; fields: DetailField[] }
/** A declared collection as the record holds it. */
export interface CollectionRecord {
  collection: string
  name: string
  connector: string
  /** `_row`'s own words: "acquired · not refreshing", "declared · nothing
   *  acquired yet", "not bound on this machine". */
  state: string
  include: string[]
  exclude: string[]
  options: Record<string, unknown>
  /** The act that put the scope in force, and who revised it, where a
   *  revision rather than the declaration did. */
  revision: string | null
  revisedBy: string | null
  at: number | null
  declaredAt: number | null
  present: number | null
  absent: number | null
  swept: number | null
}

const text = (v: unknown): string => typeof v === 'string' ? v : ''
const whole = (v: unknown): number | null => typeof v === 'number' && Number.isFinite(v) ? v : null
const lines = (v: unknown): string[] => Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []
const object = (v: unknown): Record<string, unknown> =>
  v && typeof v === 'object' && !Array.isArray(v) ? v as Record<string, unknown> : {}

/** EVERY CONNECTOR THE CATALOGUE DESCRIBES, by id. `endpointKinds` in the
 *  panel is the narrower question -- which kinds a NEW source may be declared
 *  as -- and is unchanged; this is the one a configured row asks. */
export function connectorKinds(descriptors: unknown): Record<string, ConnectorKind> {
  const out: Record<string, ConnectorKind> = {}
  for (const row of Array.isArray(descriptors) ? descriptors : []) {
    const d = row as Record<string, unknown>
    const id = text(d.id)
    if (!id) continue
    out[id] = { id, label: text(d.label) || id, available: d.available === true,
      binding: text(d.binding), fields: (Array.isArray(d.scope_fields) ? d.scope_fields : []) as DetailField[] }
  }
  return out
}

/** Every declared collection as the record holds it, by id. */
export function collectionRecords(collections: unknown): Record<string, CollectionRecord> {
  const out: Record<string, CollectionRecord> = {}
  for (const row of Array.isArray(collections) ? collections : []) {
    const c = row as Record<string, unknown>
    const id = text(c.collection)
    if (!id) continue
    const scope = object(c.scope), counts = object(c.counts), sweep = object(c.last_sweep)
    out[id] = { collection: id, name: text(c.name) || id, connector: text(c.connector),
      state: text(c.state), include: lines(scope.include), exclude: lines(scope.exclude),
      options: object(scope.options),
      revision: text(scope.revision) || null, revisedBy: text(scope.revised_by) || null,
      at: whole(scope.at), declaredAt: whole(c.declared_at),
      present: whole(counts.present), absent: whole(counts.absent), swept: whole(sweep.at) }
  }
  return out
}

/** A FIELD WHOSE NAME READS LIKE A CREDENTIAL IS NEVER SHOWN AND NEVER SENT.
 *
 *  No connector this build declares has one -- the scope fields are patterns,
 *  addresses, queries, a provider, a ref, a commit window, a date and a depth
 *  -- and none of this is where a credential would live in any case: a
 *  collection's credential, where its connector has one, is the machine's own
 *  binding and is never in the record. This is the same rule the relational
 *  connector states for a column (`mentis.sources.relational.SECRET`), stated
 *  here as well so that a connector added later cannot put one on this
 *  surface by accident. */
export const SECRET_FIELD = /password|passwd|secret|token|credential|api[_-]?key|private[_-]?key/i
/** The field types this editor can actually draw and check. Anything else --
 *  a `bool`, SQLite's table rules -- is said to be settable elsewhere rather
 *  than drawn as a control that would misread it. */
const SETTABLE = ['list', 'text', 'number', 'date']
export const editableOption = (f: DetailField): boolean =>
  f.option === true && SETTABLE.includes(f.type) && !SECRET_FIELD.test(f.name)
export const editablePatterns = (f: DetailField): boolean => f.type === 'patterns' && f.option !== true

/** What a configured source IS, in the reader's words: the connector's own
 *  label, and the honest unknown where the catalogue has not named it. */
export const UNNAMED_COLLECTION = 'Its kind and settings cannot be shown until the source catalogue is read.'
export function connectorLabel(record: CollectionRecord | undefined, kinds: Record<string, ConnectorKind>): string {
  if (!record) return 'Held collection'
  return kinds[record.connector]?.label || record.connector || 'Held collection'
}

/** ONE SCOPE FIELD'S VALUE, SAID. A `list` field is its own lines, which is
 *  how the addresses, feeds and queries were typed; everything else is the
 *  single value it is. `Not set` where there is none -- never an invented
 *  default, because the default is the connector's and the record is what is
 *  in force. */
export function fieldSaid(f: DetailField, options: Record<string, unknown>): string {
  if (SECRET_FIELD.test(f.name)) return 'Not shown here'
  const v = options[f.name]
  if (Array.isArray(v)) return v.length ? v.map(String).join('\n') : 'Not set'
  if (typeof v === 'number') return String(v)
  if (typeof v === 'string' && v) {
    const choice = (f.choices ?? []).find((c) => c.id === v)
    return choice ? choice.label : v
  }
  if (v === undefined || v === null || v === '') return 'Not set'
  return 'Set, and not shown as a setting here'
}

export interface SourceFact { label: string; says: string }
/** WHAT THE RECORD SAYS ABOUT THIS SOURCE, as the lines a reader recognises:
 *  what kind it is, then what it reads -- each of the connector's own scope
 *  fields, in the connector's own order -- then what is held and when the
 *  scope was last changed. The connector's fields are the effective URL, feed
 *  or query: they come out of `effective_scope`, so a revision in force is
 *  what is shown and not what was declared. */
export function sourceFacts(record: CollectionRecord | undefined, kind: ConnectorKind | undefined): SourceFact[] {
  if (!record) return [{ label: 'Kind', says: UNNAMED_COLLECTION }]
  const out: SourceFact[] = [{ label: 'Kind', says: connectorLabel(record, kind ? { [kind.id]: kind } : {}) }]
  for (const f of kind?.fields ?? []) {
    if (f.option !== true) continue
    out.push({ label: f.label, says: fieldSaid(f, record.options) })
  }
  for (const f of kind?.fields ?? []) {
    if (!editablePatterns(f)) continue
    const v = f.name === 'exclude' ? record.exclude : record.include
    out.push({ label: f.label, says: v.length ? v.join('\n') : 'Not set' })
  }
  out.push({ label: 'Held here', says: record.present === null ? 'Not recorded'
    : `${record.present} ${record.present === 1 ? 'item' : 'items'}${record.absent ? `, ${record.absent} no longer present` : ''} · ${record.state || 'declared'}` })
  out.push({ label: 'Scope in force', says: record.revision
    ? `Revised${record.at ? ` ${when(record.at)}` : ''}`
    : `As declared${record.at ? ` ${when(record.at)}` : ''}` })
  return out
}
const when = (at: number): string => new Date(at * 1000).toLocaleDateString([], { year: 'numeric', month: 'short', day: 'numeric' })

/** THE STAGED EDIT OF ONE COLLECTION'S OWN SETTINGS. `text` keeps each list
 *  field's raw lines while they are being typed, so a half-typed address is
 *  not thrown away by the split -- the declare editor's own idiom. */
export interface ScopeEdit {
  options: Record<string, string | number | string[]>
  include: string[]
  exclude: string[]
  text: Record<string, string>
}
/** The scope in force, as an edit to start from: the record's own values for
 *  the fields this editor draws, and nothing invented for the ones it does
 *  not. */
export function scopeEditOf(record: CollectionRecord, kind: ConnectorKind | undefined): ScopeEdit {
  const options: Record<string, string | number | string[]> = {}
  for (const f of kind?.fields ?? []) {
    if (!editableOption(f)) continue
    const v = record.options[f.name]
    if (Array.isArray(v)) options[f.name] = v.map(String)
    else if (typeof v === 'number') options[f.name] = v
    else if (typeof v === 'string') options[f.name] = v
    else options[f.name] = f.type === 'list' ? [] : ''
  }
  return { options, include: [...record.include], exclude: [...record.exclude], text: {} }
}
const same = (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((v, i) => v === b[i])
/** Whether the staged edit says anything the record does not. The editor is
 *  opened to be READ as much as to be changed, so Save follows this and not
 *  the editor's existence -- and the door refuses a revision that changes
 *  nothing in any case ("that is already this collection's scope"). */
export function scopeEdited(edit: ScopeEdit, record: CollectionRecord, kind: ConnectorKind | undefined): boolean {
  if (!same(edit.include, record.include) || !same(edit.exclude, record.exclude)) return true
  for (const f of kind?.fields ?? []) {
    if (!editableOption(f)) continue
    const was = record.options[f.name], now = edit.options[f.name]
    if (Array.isArray(now) || Array.isArray(was)) {
      if (!same(Array.isArray(now) ? now : [], Array.isArray(was) ? was.map(String) : [])) return true
    } else if (String(now ?? '') !== String(was ?? '')) return true
  }
  return false
}

/** THE RULES THIS EDITOR CHECKS BEFORE IT ASKS, and no others. A source with
 *  nothing to read is not a source, and a number outside its declared bounds
 *  is a slip the picker itself states -- both are better said here than by a
 *  refusal from the door. Everything else about the options -- how many
 *  addresses are allowed, whether one is an address, which providers exist --
 *  belongs to the connector (`checked_options`) and is said in its own words
 *  where it refuses. */
export function scopeIssue(kind: ConnectorKind | undefined, edit: ScopeEdit): string | null {
  for (const f of kind?.fields ?? []) {
    if (!editableOption(f)) continue
    const v = edit.options[f.name]
    if (f.type === 'list' && (!Array.isArray(v) || !v.length))
      return `${f.label} is empty. This source reads what you put there, one per line.`
    if (f.type === 'number') {
      if (v === '' || v === undefined || typeof v === 'string')
        return `${f.label} needs a whole number.`
      if (typeof v === 'number' && ((f.min !== undefined && v < f.min) || (f.max !== undefined && v > f.max)))
        return `${f.label} must be between ${f.min ?? 0} and ${f.max ?? v}.`
    }
  }
  if (!edit.include.length) return 'Include is empty, so nothing in this collection would be in scope.'
  return null
}

/** WHAT THE DOOR IS SENT. Only the option fields this editor actually draws
 *  travel: a field it cannot draw -- SQLite's table rules -- is left out, and
 *  `checked_options` then keeps the one in force (`options` merge onto the
 *  base), so inspecting a collection can never quietly flatten a setting this
 *  surface does not understand. A connector with no option fields at all
 *  sends none, which is what a folder has always recorded. */
export function scopeRequest(record: CollectionRecord, kind: ConnectorKind | undefined, edit: ScopeEdit):
{ collection: string; include: string[]; exclude: string[]; options?: Record<string, string | number | string[]> } {
  const options: Record<string, string | number | string[]> = {}
  let any = false
  for (const f of kind?.fields ?? []) {
    if (!editableOption(f)) continue
    any = true
    options[f.name] = edit.options[f.name] ?? (f.type === 'list' ? [] : '')
  }
  return { collection: record.collection, include: edit.include, exclude: edit.exclude,
    ...(any ? { options } : {}) }
}

/** What a recorded revision means, said where it is asked for: the scope
 *  moved, and nothing was fetched by saying so. */
export const REVISE_MEANS = 'Saving records this change to the collection’s own settings. Nothing is fetched until you press Collect now.'
/** Said where this session may not make the owner's act. */
export const REVISE_NOT_YOURS = 'Changing a collection’s own settings is the owner’s own act, and this session may not write to this Brain.'
/** Why the act says it happened, which is the one thing about it this panel
 *  knows and the owner did not type. */
export const REVISE_BECAUSE = 'Revised from the Magnet’s Sources panel.'

/** REVISING ONE COLLECTION'S SCOPE, THROUGH THE ONE DOOR THAT REVISES ONE
 *  (`POST /api/sources/revise-scope` -> `registry.revise_scope`). No `plan`,
 *  so this records the revision and acquires nothing: there is no sweep on
 *  this path. The same owner attribution the declare and sweep routes take.
 *  Answers the scope now in force, so the editor shows what was saved rather
 *  than what was asked for. */
export async function reviseScope(request: ReturnType<typeof scopeRequest>): Promise<{ include: string[]; exclude: string[]; options: Record<string, unknown>; revision: string | null; at: number | null }> {
  const by = await store.loadMe()
  const got = await post<{ revision?: string; scope?: Record<string, unknown> }>(
    '/api/sources/revise-scope', { ...request, by, because: REVISE_BECAUSE })
  const scope = object(got?.scope)
  if (typeof got?.revision !== 'string' || !got.revision)
    throw new Error('The settings were not saved: the door answered without a revision, so nothing was changed.')
  return { include: lines(scope.include), exclude: lines(scope.exclude), options: object(scope.options),
    revision: got.revision, at: whole(scope.at) }
}

/** OTHER MAGNETS THAT READ THE SAME COLLECTION. A collection belongs to the
 *  Brain, not to one Magnet, so a revision reaches every Magnet whose sources
 *  name it. Read from `/fluid/api/magnets`, the list Magnet Management already
 *  reads; this one is excluded, and a Magnet whose definition is unavailable
 *  cannot be examined and so is not claimed either way. */
export function sharedWith(magnets: readonly { id: string; name: string; config?: { sources?: readonly MagnetSource[] } }[],
  collection: string, magnet: string): { id: string; name: string }[] {
  return magnets
    .filter((m) => m.id !== magnet && (m.config?.sources ?? []).some((s) => s.kind === 'file' && s.collection === collection))
    .map((m) => ({ id: m.id, name: m.name }))
}
/** Said above Save, before a shared revision is made. */
export function sharedWords(others: readonly { name: string }[]): string {
  if (!others.length) return ''
  const names = others.map((m) => `“${m.name}”`)
  const listed = names.length === 1 ? names[0] : `${names.slice(0, -1).join(', ')} and ${names[names.length - 1]}`
  return `These are the collection’s own settings, and ${names.length === 1 ? 'one other Magnet reads it' : `${names.length} other Magnets read it`}: ${listed}. Saving changes what ${names.length === 1 ? 'it collects' : 'they collect'} too.`
}
/** Said where nothing else reads it, so the reader knows the scope of a save
 *  either way rather than only when it is wide. */
export const SHARED_WITH_NOBODY = 'These are the collection’s own settings. No other Magnet reads it, so this change reaches this Magnet only.'

/** WHAT THIS MAGNET READS INSIDE A COLLECTION, which is the Magnet's own
 *  definition and not the collection's (`activation.file_choice`): the whole
 *  collection, everything under a path prefix, or one held item. It is saved
 *  by the Magnet's own Save, through the reconfigure door, exactly as every
 *  other source change on this panel is. */
export type Reading = 'whole' | 'prefix' | 'item'
export function readingOf(s: MagnetSource): Reading {
  if (s.kind !== 'file' || s.path === undefined) return 'whole'
  return s.path.endsWith('/') ? 'prefix' : 'item'
}
export const READING_WORDS: Record<Reading, string> = {
  whole: 'Everything in this collection',
  prefix: 'Everything under a path prefix',
  item: 'One held item of this collection',
}
/** Said under what this Magnet reads, so the two saves on an open row are
 *  never mistaken for each other. */
export const READING_IS_THE_MAGNETS = 'This is this Magnet’s own choice inside the collection. It is saved by this panel’s Save, and the collection itself is unchanged by it.'
/** A Conversation source has one selection, and it is this Magnet's, set once.
 *  Saying so here is why the open row offers no second place to set it. */
export const CONVERSATION_SELECTION = 'What is taken from a Conversation is this Magnet’s own selection, set once under “What to collect”, and it applies to every Conversation this Magnet reads. A Conversation has no collection settings of its own.'
/** A connector that declares no scope field has nothing to change here, which
 *  is an answer and not a missing editor. */
export const NO_SETTABLE_SCOPE = 'This kind of collection declares no settings that can be changed. What it reads was fixed when it was declared.'
/** While the reach of a shared save is still being read. */
export const SHARED_READING = 'Checking which other Magnets read this collection…'
