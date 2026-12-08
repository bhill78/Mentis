/** Honest disclosure for Operations surfaces: what a board leaves out and why, how much of the
 * window's history the snapshot carries, and how fresh the snapshot is. Presentation only:
 * membership itself stays in filter.ts / columns.ts, which these functions mirror reason by
 * reason so every hidden item is counted exactly once, under the first reason that hides it. */
import type { OpsConversation, OpsFilters, OpsProjection, OpsSnapshot, OpsWorkItem } from './contract'
import { itemMatchesBoard } from './columns'
import { itemWorkflows, matchesGlobalFilters, searchHaystack, workflowKnown } from './filter'

export type HiddenReason = 'load_harness' | 'search' | 'owner' | 'wait' | 'test_marked' | 'conversation' | 'participant' | 'workflow_unknown' | 'workflow' | 'columns'
export const HIDDEN_WORDS: Record<HiddenReason, string> = {
  load_harness: 'load-harness', search: 'by search', owner: 'by owner filter', wait: 'by signal filter',
  test_marked: 'test-marked', conversation: 'outside its conversations', participant: 'outside its participants',
  workflow_unknown: 'workflow unreported', workflow: 'other workflows', columns: 'outside its columns',
}

/** The first reason an item is not on this board, or null when it is shown. */
export function hiddenReason(item: OpsWorkItem, filters: OpsFilters, board: OpsProjection | undefined, conversations: OpsConversation[] = []): HiddenReason | null {
  if (item.is_load_harness && (filters.hideLoadHarness || board?.hideLoadHarness)) return 'load_harness'
  const q = filters.search.trim().toLowerCase()
  if (q && !searchHaystack(item, conversations).includes(q)) return 'search'
  if (filters.participant && !(item.agents ?? []).includes(filters.participant)) return 'owner'
  if (filters.waitFilter && item.wait_category !== filters.waitFilter) return 'wait'
  if (!board) return null
  if (board.hideTestMarked && item.is_test_marked) return 'test_marked'
  if (board.conversations.length && !board.conversations.includes(item.origin?.conversation ?? '')) return 'conversation'
  if (board.participants.length && !(item.agents ?? []).some((a) => board.participants.includes(a))) return 'participant'
  if (board.workflow && !workflowKnown(item)) return 'workflow_unknown'
  if (board.workflow) {
    const workflows = itemWorkflows(item)
    if (board.workflow === '__none__' ? workflows.length > 0 : !workflows.includes(board.workflow)) return 'workflow'
  }
  return itemMatchesBoard(board, item) ? null : 'columns'
}

export interface BoardDisclosure { shown: number; total: number; hidden: Partial<Record<HiddenReason, number>> }
export function boardDisclosure(items: OpsWorkItem[], filters: OpsFilters, board?: OpsProjection, conversations: OpsConversation[] = []): BoardDisclosure {
  const hidden: Partial<Record<HiddenReason, number>> = {}
  let shown = 0
  for (const item of items) {
    const why = hiddenReason(item, filters, board, conversations)
    if (why) hidden[why] = (hidden[why] ?? 0) + 1
    else shown++
  }
  return { shown, total: items.length, hidden }
}
/** Consistency check used by tests: the disclosure agrees with real membership. */
export function shownByMembership(items: OpsWorkItem[], filters: OpsFilters, board: OpsProjection, conversations: OpsConversation[] = []): number {
  return items.filter((i) => matchesGlobalFilters(i, filters, conversations) && itemMatchesBoard(board, i)).length
}

export function hiddenWords(d: BoardDisclosure): string {
  return (Object.keys(HIDDEN_WORDS) as HiddenReason[]).filter((why) => (d.hidden[why] ?? 0) > 0).map((why) => `${d.hidden[why]} ${HIDDEN_WORDS[why]}`).join(' · ')
}

/** Why a board is empty, in the owner's terms. */
export function emptyBoardWords(d: BoardDisclosure, snapshot: OpsSnapshot | null): string {
  if (!snapshot) return 'No snapshot has been read yet.'
  if (!d.total) return `No Work in the ${snapshot.meta.window} window. Widen the window to see older Work.`
  const words = hiddenWords(d)
  return `None of the ${d.total} Work item(s) in this snapshot match this projection: ${words}.`
}

interface Pagination { open_total?: number; open_returned?: number; open_omitted?: number; history_total?: number; history_returned?: number; offset?: number }
export function pagination(snapshot: OpsSnapshot | null): Pagination | null {
  const p = snapshot?.meta.pagination
  return p && typeof p === 'object' ? p as Pagination : null
}
/** "N of M" for the paged history; null when the snapshot holds all of it. */
export function historyWords(snapshot: OpsSnapshot | null): string | null {
  const p = pagination(snapshot)
  if (!p || typeof p.history_total !== 'number' || typeof p.history_returned !== 'number') return null
  if (p.history_returned >= p.history_total) return null
  return `Completed: newest ${p.history_returned} of ${p.history_total} in this window`
}
/** Open Work the snapshot could not carry (beyond its bound). Never silent. */
export function openOmittedWords(snapshot: OpsSnapshot | null): string | null {
  const p = pagination(snapshot)
  return p && typeof p.open_omitted === 'number' && p.open_omitted > 0 ? `${p.open_omitted} open Work item(s) beyond the snapshot bound are not shown (${p.open_returned} of ${p.open_total}).` : null
}

/** Port of app.js updateFreshnessUI: Live · Ns, Stale after 90 s, Paused · old, Offline. */
export function opsFreshness(snapshot: OpsSnapshot | null, now: number, paused: boolean, error: string | null): { label: string; tone: 'live' | 'stale' | 'offline' | 'connecting' } {
  const at = snapshot ? Date.parse(snapshot.meta.fetched_at) : NaN
  const age = Number.isFinite(at) ? Math.max(0, Math.round((now - at) / 1000)) : null
  const old = (s: number) => s < 60 ? `${s}s` : s < 3600 ? `${Math.floor(s / 60)}m` : `${Math.floor(s / 3600)}h ${Math.floor(s % 3600 / 60)}m`
  // Before the first snapshot a failed read is retried: never call that "Offline" (D-3).
  if (!snapshot) return error ? { label: /timed out/i.test(error) ? 'Timed out · retrying' : 'Busy · retrying', tone: 'connecting' } : { label: 'Loading…', tone: 'connecting' }
  if (snapshot.meta.instance_reachable === false) return { label: 'Offline', tone: 'offline' }
  // The Work model was read as it stood, behind the record: never shown as Live (review R1).
  // (a round asking git again is said in the notes, `modelLag`; the record itself is current)
  const lag = recordLag(snapshot)
  if (lag) return { label: lag.label, tone: 'stale' }
  if (error) return { label: age === null ? 'Read failed' : `Read failed · showing ${old(age)} old`, tone: 'stale' }
  if (paused) return { label: age === null ? 'Paused' : `Paused · ${old(age)} old`, tone: 'stale' }
  if (age !== null && age > 90) return { label: `Stale · ${old(age)} old`, tone: 'stale' }
  return { label: age === null ? 'Snapshot' : `Live · ${age}s`, tone: 'live' }
}

/** A failed read never presents the kept snapshot as current (N3/N4). */
export function readFailureWords(error: string, hasSnapshot: boolean, ageS: number | null): string {
  return hasSnapshot ? `${error} Showing the last snapshot, read ${ageS === null ? 'earlier' : `${ageS}s ago`}; it may be stale.` : `${error} No snapshot has been read yet.`
}

/** Open Work beyond the snapshot bound: every open-Work count is then a lower bound. */
export function openPartial(snapshot: OpsSnapshot | null): { shown: number; total: number } | null {
  const p = pagination(snapshot)
  return p && typeof p.open_omitted === 'number' && p.open_omitted > 0 ? { shown: p.open_returned ?? 0, total: p.open_total ?? 0 } : null
}
/** A count that may not be complete says so: "≥12" rather than "12". */
export const atLeast = (n: number, partial: boolean): string => partial ? `≥${n}` : String(n)
export const partialTitle = (p: { shown: number; total: number } | null): string | undefined =>
  p ? `Partial: this snapshot holds ${p.shown} of ${p.total} open Work items (the most signalling); counts are lower bounds` : undefined

/** What the poller is doing, for every pane: a status line and whether Resume/Retry applies.
 * Null only when the board is live (a snapshot, no failure, not paused). */
export interface SourceView {
  snapshot: OpsSnapshot | null; error: string | null; paused: boolean; manualPause?: boolean; guardReason: string | null
  retryAt: number | null; loading: boolean; readStartedAt: number | null; readAt: number | null; now: number
}
export function opsStatus(s: SourceView): { kind: 'loading' | 'retrying' | 'paused' | 'failed'; text: string; action: 'Resume' | 'Retry now' | null } | null {
  const secs = (ms: number) => Math.max(0, Math.ceil(ms / 1000))
  if (!s.snapshot) {
    if (s.paused) return { kind: 'paused', text: 'Auto-refresh paused; no Operations snapshot has been read yet.', action: 'Resume' }
    if (s.retryAt !== null) return { kind: 'retrying', text: `${s.error ? `${sentence(s.error)} Retrying` : 'The server is busy; retrying'} in ${secs(s.retryAt - s.now)}s.`, action: 'Retry now' }
    const slow = s.readStartedAt !== null ? secs(s.now - s.readStartedAt) : 0
    return { kind: 'loading', text: `Reading the Operations snapshot…${slow >= 3 ? ` (${slow}s)` : ''}`, action: null }
  }
  const age = s.readAt === null ? null : secs(s.now - s.readAt)
  if (s.error) return { kind: 'failed', text: readFailureWords(s.error, true, age) + (s.guardReason ? ` Auto-refresh paused: ${s.guardReason}.` : ''), action: s.paused ? 'Resume' : null }
  if (s.guardReason) return { kind: 'paused', text: `Auto-refresh paused: ${s.guardReason}.`, action: 'Resume' }
  if (s.paused) return { kind: 'paused', text: `Auto-refresh paused${age === null ? '' : `; showing the snapshot read ${age}s ago`}.`, action: 'Resume' }
  return null
}

/** The snapshot's measured Work-model lag (`meta.model`), when it was read behind the record. */
export function modelLag(snapshot: OpsSnapshot | null): { label: string; words: string } | null {
  const lag = recordLag(snapshot)
  const m = snapshot?.meta.model as { git_items_left?: unknown } | undefined
  const left = typeof m?.git_items_left === 'number' && m.git_items_left > 0 ? m.git_items_left : null
  if (left === null) return lag
  // A merge or deploy writes nothing to the record: it reaches a Work item's stage only when its
  // repository is asked again, a round at a time (ops-delegated review N4)
  const git = `Merges and deploys are still being checked for ${left} Work item${left === 1 ? '' : 's'}; their stage may lag.`
  return lag
    ? { label: lag.label, words: `${lag.words} ${git}` }
    : { label: `Checking git · ${left}`, words: git }
}

function recordLag(snapshot: OpsSnapshot | null): { label: string; words: string } | null {
  const m = snapshot?.meta.model as { behind?: unknown; why?: unknown; changes_behind?: unknown } | undefined
  if (!m || m.behind !== true) return null
  const n = typeof m.changes_behind === 'number' ? m.changes_behind : null
  const changes = n === null ? 'an unmeasured amount' : `${n} record change${n === 1 ? '' : 's'}`
  // The record was busy (its readers were all in use): the model is not known to be wrong, only
  // not confirmed current. Never "Rebuilding", never "Live".
  if (m.why === 'unchecked') {
    return n === null
      ? { label: 'Not confirmed current', words: 'The record was busy (its readers were all in use), so this snapshot is not confirmed current; counts and states may lag.' }
      : { label: `Unconfirmed · ${n} behind`, words: `The record was busy (its readers were all in use), so currency could not be confirmed; as last measured, the Work model was ${changes} behind the record.` }
  }
  return m.why === 'failed'
    ? { label: n === null ? 'Rebuilding' : `Rebuilding · ${n} behind`, words: `The Work model is being rebuilt; this shows it as it stood, ${changes} behind the record.` }
    : { label: n === null ? 'Behind' : `Behind · ${n} change${n === 1 ? '' : 's'}`, words: `The Work model was ${changes} behind the record when this was read; counts and states may lag.` }
}

/** Words ending as a sentence, so the next one does not run on ("Busy Retrying"). */
export const sentence = (words: string): string => /[.!?…]$/.test(words.trim()) ? words.trim() : `${words.trim()}.`
