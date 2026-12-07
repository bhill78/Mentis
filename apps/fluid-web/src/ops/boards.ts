/* ------------------------------------------------------------------------ *
 * OPS BOARD DEFINITIONS (Part A). A board is a reusable, saved PROJECTION of
 * Work — a scheme, a swimlane choice and (Part F) a conversation scope. It
 * is VIEW STATE, persisted locally like the prototype's boards.local.json;
 * it is never a second operational source of truth, and nothing here writes
 * Work. Several boards may project the same Work without duplicating it.
 * ------------------------------------------------------------------------ */
import type { Id } from '../api'
import type { WorkItem } from '../work/contract'
import { SCHEMES, type SchemeId } from './columns'
import type { ScopeResult } from './scope'

/** Swimlane grouping: by the assignment's carrier (its agents, carrier
 *  first) or by originating conversation. Grouping only where the record
 *  gives the evidence; anything without it lands in a visible unknown lane. */
export type LaneBy = 'none' | 'owner' | 'conversation'

/** A board's conversation scope. THE FIELD is published here as a stable
 *  shape for peers; its model and the read-only multi-conversation FILTER
 *  are Part F's (`src/ops/scope.ts`). `null`/absent means the whole Brain. */
export interface BoardScope {
  conversations?: Id[]
}

export interface BoardDef {
  id: string
  name: string
  scheme: SchemeId
  lane: LaneBy
  scope?: BoardScope | null
  /** Built-ins ship with the surface; custom boards are the owner's. */
  builtIn?: boolean
  /** OPERATIONAL RELEVANCE (owner feedback ent-93530d9fbc43 §4), mirroring
   *  the preserved prototype's saved boards (boards.local.json: every board
   *  ships hideLoadHarness true, hideTestMarked false; the global window
   *  defaults to 48h). Absent fields mean those defaults (`relevanceOf`).
   *  These HIDE NOTHING SILENTLY: `filterByRelevance` counts what each
   *  choice excluded and the board says it next to explicit controls. */
  window?: WindowKey
  hideLoadHarness?: boolean
  hideTestMarked?: boolean
}

export const BUILT_IN_BOARDS: BoardDef[] = [
  { id: 'sdlc', name: 'Development', scheme: 'sdlc', lane: 'none', builtIn: true },
  { id: 'wait', name: 'Wait-state triage', scheme: 'wait', lane: 'none', builtIn: true },
  { id: 'general', name: 'All work', scheme: 'general', lane: 'none', builtIn: true },
]

/* ------------------------------- Lanes ----------------------------------- */

export const UNASSIGNED_LANE = 'Unassigned'
export const UNKNOWN_LANE = 'Unknown conversation'

/** The lane an item belongs to under a lane choice. Evidence only: the
 *  carrier is agents[0] (the contract orders carrier first); a conversation
 *  lane is named by the origin's current name, else its id; missing
 *  evidence is an explicit lane, never a silent merge. */
export function laneOf(item: WorkItem, lane: LaneBy): string | null {
  if (lane === 'none') return null
  if (lane === 'owner') return item.agents?.[0] ?? UNASSIGNED_LANE
  const origin = item.origin
  return origin?.conversation_name ?? origin?.conversation ?? UNKNOWN_LANE
}

export interface Lane {
  name: string
  items: WorkItem[]
}

/** Lanes in first-seen order (the read orders by urgency), each item in
 *  exactly one lane. A 'none' choice answers one unnamed lane. */
export function lanesOf(items: WorkItem[], lane: LaneBy): Lane[] {
  if (lane === 'none') return [{ name: '', items }]
  const by = new Map<string, WorkItem[]>()
  for (const item of items) {
    const name = laneOf(item, lane) ?? UNKNOWN_LANE
    const bucket = by.get(name)
    if (bucket) bucket.push(item)
    else by.set(name, [item])
  }
  return [...by.entries()].map(([name, laneItems]) => ({ name, items: laneItems }))
}

/* ---------------------------- Persistence -------------------------------- *
 * localStorage, versioned key. Loading NEVER throws: anything unreadable or
 * ill-shaped answers the built-ins, and each stored board is sanitized
 * field by field. Only custom boards and overrides of built-ins are stored. */

export const BOARDS_KEY = 'mentis.ops.boards.v1'

/** The storage used: injectable for tests; window.localStorage in the app. */
export interface BoardStorage {
  getItem(key: string): string | null
  setItem(key: string, value: string): void
}

const isScheme = (v: unknown): v is SchemeId => typeof v === 'string' && v in SCHEMES
const isLane = (v: unknown): v is LaneBy => v === 'none' || v === 'owner' || v === 'conversation'
const isWindow = (v: unknown): v is WindowKey => typeof v === 'string' && (WINDOW_KEYS as string[]).includes(v)

/** One stored board made safe, or null where it cannot name itself. */
export function sanitizeBoard(raw: unknown): BoardDef | null {
  if (typeof raw !== 'object' || raw === null) return null
  const o = raw as Record<string, unknown>
  if (typeof o.id !== 'string' || o.id === '') return null
  const scheme = isScheme(o.scheme) ? o.scheme : 'general'
  const lane = isLane(o.lane) ? o.lane : 'none'
  const name = typeof o.name === 'string' && o.name !== '' ? o.name : o.id
  let scope: BoardScope | null = null
  if (typeof o.scope === 'object' && o.scope !== null) {
    const s = o.scope as Record<string, unknown>
    if (Array.isArray(s.conversations)) {
      const conversations = s.conversations.filter((c): c is Id => typeof c === 'string')
      if (conversations.length > 0) scope = { conversations }
    }
  }
  return {
    id: o.id, name, scheme, lane, scope,
    /* Relevance fields ride along only when stored and well-typed, so a
     * board without them keeps meaning "the defaults" (relevanceOf). */
    ...(isWindow(o.window) ? { window: o.window } : {}),
    ...(typeof o.hideLoadHarness === 'boolean' ? { hideLoadHarness: o.hideLoadHarness } : {}),
    ...(typeof o.hideTestMarked === 'boolean' ? { hideTestMarked: o.hideTestMarked } : {}),
  }
}

/** Built-ins (with any stored overrides applied), then custom boards in
 *  stored order. Unreadable storage answers the built-ins. */
export function loadBoards(storage: BoardStorage | null): BoardDef[] {
  let stored: BoardDef[] = []
  try {
    const raw = storage?.getItem(BOARDS_KEY)
    const parsed: unknown = raw ? JSON.parse(raw) : []
    if (Array.isArray(parsed)) {
      stored = parsed.map(sanitizeBoard).filter((b): b is BoardDef => b !== null)
    }
  } catch {
    stored = []
  }
  const overrides = new Map(stored.map((b) => [b.id, b]))
  const builtIns = BUILT_IN_BOARDS.map((b) => {
    const over = overrides.get(b.id)
    return over ? { ...b, ...over, builtIn: true } : b
  })
  const custom = stored.filter((b) => !BUILT_IN_BOARDS.some((s) => s.id === b.id))
    .map((b) => ({ ...b, builtIn: false }))
  return [...builtIns, ...custom]
}

/** Persist every board that differs from a shipped built-in. */
export function saveBoards(boards: BoardDef[], storage: BoardStorage | null): void {
  const worth = boards.filter((b) => {
    const shipped = BUILT_IN_BOARDS.find((s) => s.id === b.id)
    if (!shipped) return true
    const was = relevanceOf(shipped)
    const is = relevanceOf(b)
    return shipped.name !== b.name || shipped.scheme !== b.scheme
      || shipped.lane !== b.lane || (b.scope ?? null) !== null
      || was.window !== is.window || was.hideLoadHarness !== is.hideLoadHarness
      || was.hideTestMarked !== is.hideTestMarked
  }).map(({ builtIn: _omitted, ...b }) => b)
  try {
    storage?.setItem(BOARDS_KEY, JSON.stringify(worth))
  } catch {
    /* storage full or denied: the boards still work for this session */
  }
}

/* ------------------------------- Scope ----------------------------------- *
 * Integration of Part F (scope.ts): the words a board edits and says its
 * scope with. The FILTER itself stays scope.ts's; these only parse the
 * owner's typed ids and word the result honestly. */

/** The ids typed into a board's scope field — space or comma separated,
 *  de-duplicated. An empty field means the whole Brain (`null`), matching
 *  `BoardScope`'s contract. Nothing is validated against the Brain here:
 *  an id that matches nothing is REPORTED by the filter, never dropped. */
export function parseScopeInput(text: string): BoardScope | null {
  const conversations = [...new Set(text.split(/[\s,]+/).filter((s) => s !== ''))]
  return conversations.length > 0 ? { conversations } : null
}

/** The honest sentence a scoped board's header carries (scope.ts says why
 *  each part matters): what was asked, what this read matched, which ids
 *  this read did NOT carry (not proof they are wrong or idle), the source
 *  read's own truncation, and "may be incomplete" whenever any gap applies.
 *  Null for an unscoped board — nothing to say. */
export function scopeWords(scope: ScopeResult): string | null {
  if (!scope.scoped) return null
  const asked = scope.matched.length + scope.unmatched.length
  const parts = [`scoped to ${asked} conversation${asked === 1 ? '' : 's'}`]
  if (scope.unmatched.length > 0) {
    parts.push(`${scope.unmatched.length} not in this read (no open work shown, or not carried): ${scope.unmatched.join(', ')}`)
  }
  if (scope.sourceOmitted > 0) parts.push(`source read omitted ${scope.sourceOmitted}`)
  parts.push(scope.complete ? 'complete for this read' : 'may be incomplete')
  return parts.join(' · ')
}

/** A fresh custom board: unique id, the scheme's label as a starting name. */
export function newBoard(boards: BoardDef[], scheme: SchemeId): BoardDef {
  let n = 1
  while (boards.some((b) => b.id === `custom-${n}`)) n += 1
  return { id: `custom-${n}`, name: `${SCHEMES[scheme].label} ${n}`, scheme, lane: 'none' }
}

/* --------------------- Operational relevance filter ----------------------- *
 * Owner feedback ent-93530d9fbc43 §4: the native candidate drew the whole
 * unscoped read (4,968 items on TEST, the pending lane flooded with
 * load-harness records) where the prototype showed a 48h activity window
 * with load-harness hidden and the exclusion COUNTED on its controls.
 *
 * This reproduces the prototype's actual behavior from its preserved source
 * (reference/antigravity @ 3155da1e):
 *   - time window: server.py `iso_since` (24h/48h/7d/14d/30d/all, default
 *     48h) — here applied to each item's `last_activity_at` because this
 *     surface's read is unscoped; `windowSince` gives the integrator the
 *     same moment to pass as `/api/work?active_since=` for the server-side
 *     window (which also fills `WorkOverview.scope.left_out_by`).
 *   - load-harness: server.py `is_load_harness_item` (conversation name
 *     starts with "load harness ", contains "load harness lh", or title
 *     contains "[r11 load").
 *   - test markers: server.py `TEST_MARKERS_RE`, verbatim; a load-harness
 *     item is test-marked too (`is_test_marked = markers or is_lh`).
 *   - defaults: every saved prototype board hides load-harness and shows
 *     test-marked (boards.local.json), window 48h (app.js state.window).
 *
 * NOTHING IS HIDDEN SILENTLY OR LOST: the filter is pure over an
 * already-read array, every exclusion is counted by its reason (each item
 * once), an item whose age the record does not say is KEPT and counted as
 * `unknownAge` rather than guessed old, and `relevanceWords` says what was
 * filtered next to the explicit controls that undo it.                     */

export type WindowKey = '24h' | '48h' | '7d' | '14d' | '30d' | 'all'
export const WINDOW_KEYS: WindowKey[] = ['24h', '48h', '7d', '14d', '30d', 'all']
const WINDOW_HOURS: Record<Exclude<WindowKey, 'all'>, number> =
  { '24h': 24, '48h': 48, '7d': 168, '14d': 336, '30d': 720 }

/** The window's start as ISO, for a server-scoped read (`active_since=`);
 *  null for 'all' — the prototype then sent no `active_since` at all. */
export function windowSince(key: WindowKey, now: number = Date.now()): string | null {
  if (key === 'all') return null
  return new Date(now - WINDOW_HOURS[key] * 3_600_000).toISOString()
}

/** The prototype's TEST_MARKERS_RE, verbatim (case-insensitive, no global
 *  flag so `.test` carries no lastIndex state). */
const TEST_MARKERS =
  /\bdisposable\b|\bload harness\b|\bperf check\b|\bnativecoord e2e\b|\bdemoe\b|\be2e\b|\bcliconv\b|\bevaluation only\b|\btest only\b|\bdisposable test\b|\bboundary probe\b|\bfictional sample\b|\blh\d{6,}\b/i

/** The prototype's `is_load_harness_item`, over the words this read holds. */
export function isLoadHarness(item: WorkItem): boolean {
  const cname = (item.origin?.conversation_name ?? '').toLowerCase()
  const title = (item.title ?? '').toLowerCase()
  return cname.startsWith('load harness ') || cname.includes('load harness lh')
    || title.includes('[r11 load')
}

/** The prototype's `is_test_marked`: an explicit marker in the conversation
 *  name or title, or being a load-harness item. Markers only — operational
 *  work is never inferred to be a test. */
export function isTestMarked(item: WorkItem): boolean {
  if (isLoadHarness(item)) return true
  return TEST_MARKERS.test(`${item.origin?.conversation_name ?? ''}\n${item.title ?? ''}`)
}

/** A board's effective relevance choice; absent fields mean the prototype's
 *  shipped defaults. */
export interface RelevanceChoice {
  window: WindowKey
  hideLoadHarness: boolean
  hideTestMarked: boolean
}

export const DEFAULT_RELEVANCE: RelevanceChoice =
  { window: '48h', hideLoadHarness: true, hideTestMarked: false }

export function relevanceOf(def: Pick<BoardDef, 'window' | 'hideLoadHarness' | 'hideTestMarked'>): RelevanceChoice {
  return {
    window: def.window ?? DEFAULT_RELEVANCE.window,
    hideLoadHarness: def.hideLoadHarness ?? DEFAULT_RELEVANCE.hideLoadHarness,
    hideTestMarked: def.hideTestMarked ?? DEFAULT_RELEVANCE.hideTestMarked,
  }
}

export interface RelevanceResult {
  /** The kept items: same object references, original order. */
  items: WorkItem[]
  /** How many of the INPUT match each marker, independent of the hide
   *  choices — the controls' "(N)" labels, as the prototype's "Hide (N)". */
  present: { loadHarness: number; testMarked: number }
  /** What this filter excluded, each item counted exactly once under the
   *  first reason that took it (load-harness, then test-marked, then the
   *  window). `total` is their sum: input length = items.length + total. */
  excluded: { loadHarness: number; testMarked: number; outsideWindow: number; total: number }
  /** Items KEPT although the record says no `last_activity_at` (or an
   *  unreadable one): their age is unknown, so the window never takes them. */
  unknownAge: number
}

/** The prototype's board filter (app.js:829–830 + the window), pure over an
 *  already-authorized read. Exclusion is by evidence only: the window takes
 *  an item only when its recorded `last_activity_at` is actually older. */
export function filterByRelevance(
  items: WorkItem[],
  choice: RelevanceChoice,
  now: number = Date.now(),
): RelevanceResult {
  const cutoff = choice.window === 'all' ? null : now - WINDOW_HOURS[choice.window] * 3_600_000
  const kept: WorkItem[] = []
  const present = { loadHarness: 0, testMarked: 0 }
  const excluded = { loadHarness: 0, testMarked: 0, outsideWindow: 0, total: 0 }
  let unknownAge = 0
  for (const item of items) {
    const lh = isLoadHarness(item)
    const tm = isTestMarked(item)
    if (lh) present.loadHarness += 1
    if (tm) present.testMarked += 1
    if (choice.hideLoadHarness && lh) { excluded.loadHarness += 1; continue }
    if (choice.hideTestMarked && tm) { excluded.testMarked += 1; continue }
    /* The server's own active_since rule (contract scope.why: "neither
       needs you nor is moving, and nothing under it since then"): the
       window NEVER takes work that needs the viewer or is running now,
       however old its newest act. On TEST, a plain last-activity cutoff
       would have dropped 5 of 7 awaiting_owner items. */
    const needsOrMoving = item.group === 'needs_you' || item.decisions_open > 0
      || (item.executions?.running ?? 0) > 0
    if (cutoff !== null && !needsOrMoving) {
      const at = item.last_activity_at ? Date.parse(item.last_activity_at) : NaN
      if (Number.isNaN(at)) unknownAge += 1
      else if (at < cutoff) { excluded.outsideWindow += 1; continue }
    }
    kept.push(item)
  }
  excluded.total = excluded.loadHarness + excluded.testMarked + excluded.outsideWindow
  return { items: kept, present, excluded, unknownAge }
}

/** The disclosure a filtering board owes (owner: visibility into excluded
 *  or historical items; nothing hidden silently). Null when the filter took
 *  nothing and no age was unknown — there is then nothing to say. */
export function relevanceWords(rel: RelevanceResult, choice: RelevanceChoice): string | null {
  const taken: string[] = []
  if (rel.excluded.loadHarness > 0) taken.push(`${rel.excluded.loadHarness} load-harness`)
  if (rel.excluded.testMarked > 0) taken.push(`${rel.excluded.testMarked} test-marked`)
  if (rel.excluded.outsideWindow > 0) {
    taken.push(`${rel.excluded.outsideWindow} with no recorded activity in ${choice.window}`)
  }
  const parts: string[] = []
  if (taken.length > 0) {
    parts.push(`filtered here, still in the record: ${taken.join(' · ')} — widen the controls to see them`)
  }
  if (rel.unknownAge > 0 && choice.window !== 'all') {
    parts.push(`${rel.unknownAge} of unknown age kept visible`)
  }
  return parts.length > 0 ? parts.join(' · ') : null
}
