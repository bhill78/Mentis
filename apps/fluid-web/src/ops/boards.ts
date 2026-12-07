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
  return { id: o.id, name, scheme, lane, scope }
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
    return shipped.name !== b.name || shipped.scheme !== b.scheme
      || shipped.lane !== b.lane || (b.scope ?? null) !== null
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
