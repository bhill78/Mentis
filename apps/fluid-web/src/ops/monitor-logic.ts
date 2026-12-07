/* ------------------------------------------------------------------------ *
 * OPS MONITOR LOGIC (Part H). The pure half of the Operations Monitor
 * wallboard: wait-state buckets, the glanceable tile row, truthful
 * freshness words and the preserved keyboard intent — all total functions
 * over the SAME reads the board and Needs You draw (`ops/api.ts`,
 * `needsItems.ts`), so the wallboard can never say something the record
 * does not. Nothing here fetches, stores or writes.
 *
 * The buckets reuse Part A's `waitColumnOf` verbatim: the monitor's Active /
 * Waiting to start / Awaiting review / Blocked / Waiting on you are the same
 * projection the wait-state board draws, never a second classification.
 * ------------------------------------------------------------------------ */
import type { NeedsItem, NeedsItems } from '../needsItems'
import type { Kept } from '../quiet2/needs/queue'
import type { WorkItem, WorkOverview } from '../work/contract'
import { agoWords, waitColumnOf } from './columns'
import { triageItem } from './NeedsYou'

/** The wait-state keys `waitColumnOf` can answer (ops/columns.ts). */
export type MonitorWait =
  | 'active' | 'blocked' | 'owner' | 'review' | 'start' | 'parked' | 'settled' | 'unknown'

export const MONITOR_WAITS: MonitorWait[] =
  ['active', 'blocked', 'owner', 'review', 'start', 'parked', 'settled', 'unknown']

/** Every item in exactly one bucket, by Part A's own assignment. Total:
 *  an answer outside the catalogue lands in `unknown`, never on the floor. */
export function monitorBuckets(items: WorkItem[]): Record<MonitorWait, WorkItem[]> {
  const buckets: Record<MonitorWait, WorkItem[]> = {
    active: [], blocked: [], owner: [], review: [], start: [], parked: [], settled: [], unknown: [],
  }
  for (const item of items) {
    const key = waitColumnOf(item) as MonitorWait
    ;(buckets[key] ?? buckets.unknown).push(item)
  }
  return buckets
}

/* ------------------------------ Needs You -------------------------------- */

/** The queue split the monitor shows. `unknown` is said when there is no
 *  successful observation (or the server itself said unknown) — the counts
 *  are then NOT claimed to be zero. */
export interface NeedsSplit {
  actionable: NeedsItem[]
  parked: NeedsItem[]
  unknown: boolean
  why: string | null
}

/** Part C's triage (`triageItem`), applied to the same read NeedsYou makes:
 *  a form is parked only when every open ask in it was explicitly deferred. */
export function splitNeeds(data: NeedsItems | null, kept: Kept | null): NeedsSplit {
  if (data === null)
    return { actionable: [], parked: [], unknown: true, why: 'No successful queue read yet' }
  if (data.unknown)
    return { actionable: [], parked: [], unknown: true, why: data.why ?? 'The server said the queue is unknown' }
  const actionable: NeedsItem[] = []
  const parked: NeedsItem[] = []
  for (const item of data.items)
    (triageItem(item, kept) === 'parked' ? parked : actionable).push(item)
  return { actionable, parked, unknown: false, why: null }
}

/* -------------------------------- tiles ---------------------------------- */

export interface MonitorTile {
  id: 'active' | 'queued' | 'review' | 'blocked' | 'decisions'
  label: string
  /** The big number as words; '—' before a first settled Work read, '?'
   *  while the decision queue is unobserved. Never an invented zero. */
  value: string
  /** One line under the number; where the value is unknown, why. */
  sub: string
  tone: 'live' | 'attention' | 'fail' | 'plain'
}

const NO_READ = 'No settled Work read yet'

/** The glanceable row. Each number is evidenced by the reads it came from:
 *  work counts by Part A's wait buckets, decisions by Part C's triage.
 *  There is no "queued" in Mark IV's record (work/contract.ts), so the
 *  queued tile is honestly "Waiting to start": asked, nothing has run. */
export function monitorTiles(
  overview: WorkOverview | null,
  buckets: Record<MonitorWait, WorkItem[]>,
  needs: NeedsSplit,
): MonitorTile[] {
  const have = overview !== null
  const count = (k: MonitorWait) => (have ? String(buckets[k].length) : '—')
  const running = have
    ? buckets.active.reduce((a, i) => a + (i.executions?.running ?? 0), 0)
    : 0
  return [
    { id: 'active', label: 'Active', value: count('active'), tone: 'live',
      sub: have ? `${running} recorded running execution${running === 1 ? '' : 's'}` : NO_READ },
    { id: 'queued', label: 'Waiting to start', value: count('start'), tone: 'plain',
      sub: have ? 'Asked · nothing has run yet' : NO_READ },
    { id: 'review', label: 'Awaiting review', value: count('review'), tone: 'attention',
      sub: have ? 'Runs ended · nobody reviewed' : NO_READ },
    { id: 'blocked', label: 'Blocked', value: count('blocked'), tone: 'fail',
      sub: have ? 'A recorded blocker holds each' : NO_READ },
    { id: 'decisions', label: 'Decisions for you', tone: 'attention',
      value: needs.unknown ? '?' : String(needs.actionable.length),
      sub: needs.unknown
        ? (needs.why ?? 'The queue could not be read')
        : `${needs.parked.length} parked` + (overview !== null ? ` · ${buckets.owner.length} work item${buckets.owner.length === 1 ? ' waits' : 's wait'} on you` : '') },
  ]
}

/* ------------------------------ freshness -------------------------------- */

/** Truthful freshness for one read, from the monitor's own clock of when the
 *  shown answer settled. `stale` is the read's own word that a newer attempt
 *  failed after what is shown. */
export function freshnessWords(label: string, asOf: number | null, stale: boolean, now: number): string {
  if (asOf === null) return `${label}: no successful read yet`
  const s = Math.max(0, Math.floor((now - asOf) / 1000))
  const age = s < 60 ? `${s}s` : s < 3600 ? `${Math.floor(s / 60)}m` : `${Math.floor(s / 3600)}h`
  return `${label}: as of ${age} ago${stale ? ' · a newer read failed' : ''}`
}

/* --------------------------------- rows ----------------------------------- */

export interface RowWords {
  /** The carrier (agents[] is carrier-first), or honestly Unassigned. */
  who: string
  /** The server's own stage words; status words where a stage was not sent. */
  words: string
  /** "3m" since the last recorded act; null where the record said nothing. */
  ago: string | null
}

export function rowWords(item: WorkItem, now: number): RowWords {
  return {
    who: item.agents[0] ?? 'Unassigned',
    words: item.stage_words ?? item.status_words,
    ago: agoWords(item.last_activity_at, now),
  }
}

/* ------------------------------- keyboard --------------------------------- *
 * The preserved prototype shortcuts (reference app.js:3207–3216): M toggles
 * the monitor, F fullscreens only inside it, and keys typed into a field are
 * the field's. Pure intent here; Monitor.tsx adapts the DOM event. Escape is
 * NOT decided here — it goes through the app's one Esc registry
 * (fluid/escape.ts), so the monitor never overrides an existing shortcut.  */

export interface KeyFacts {
  key: string
  ctrl: boolean
  alt: boolean
  meta: boolean
  /** The key was typed into an input, textarea, select or editable node. */
  typing: boolean
  /** Something nearer the key already handled it. */
  prevented: boolean
}

export function keyIntent(f: KeyFacts): 'toggle' | 'fullscreen' | null {
  if (f.prevented || f.typing || f.ctrl || f.alt || f.meta) return null
  if (f.key === 'm' || f.key === 'M') return 'toggle'
  if (f.key === 'f' || f.key === 'F') return 'fullscreen'
  return null
}

/** Same words as fluid/escape.ts: a key typed into a field is the field's. */
export function typingTarget(t: EventTarget | null): boolean {
  const el = t as HTMLElement | null
  return !!el && (!!el.matches?.('input, textarea, select') || !!el.isContentEditable)
}

export function keyFactsOf(e: KeyboardEvent): KeyFacts {
  return {
    key: e.key,
    ctrl: e.ctrlKey,
    alt: e.altKey,
    meta: e.metaKey,
    typing: typingTarget(e.target),
    prevented: e.defaultPrevented,
  }
}

/** For the HOST: whether this key asks to open (or leave) the monitor. The
 *  integrator wires entering; the mounted monitor itself handles leaving. */
export const isMonitorToggleKey = (e: KeyboardEvent): boolean =>
  keyIntent(keyFactsOf(e)) === 'toggle'
