/* ------------------------------------------------------------------------ *
 * MULTI-CONVERSATION BOARD SCOPE (Part F). A board's `scope.conversations`
 * (boards.ts) selects a read-only SUBSET of the items ONE existing
 * `/api/work` read already returned (Part A's `useOpsWork`, called
 * unscoped so it carries every conversation). `filterByScope` is a PURE
 * filter over that array: it fetches nothing, writes nothing, never merges
 * separate reads, and never invents a record. The same `WorkItem` objects
 * are reused by reference, so any number of boards sharing or overlapping
 * in a scope project the same underlying work without copying or
 * duplicating it.
 *
 * SCOPE DATA CAN BE INCOMPLETE TWO WAYS, and both are said, never folded
 * into a confident count:
 *   1. a requested conversation id matched no item in the read — it may
 *      genuinely have no open work right now, or the read may simply not
 *      have carried it (e.g. it was scoped to one conversation already, or
 *      the id does not exist at all). This filter cannot tell those apart,
 *      so it reports the id as `unmatched` rather than guessing.
 *   2. the source read was itself truncated (`WorkOverview.omitted`), so
 *      conversations outside the visible window cannot be ruled out either.
 * `complete` is true only when neither applies. No authorization is
 * broadened by this filter: it only narrows what the caller already read.
 * ------------------------------------------------------------------------ */
import type { Id } from '../api'
import type { WorkItem, WorkOverview } from '../work/contract'
import type { BoardScope } from './boards'

export interface ScopeResult {
  /** The input items restricted to the scope's conversations, same object
   *  references, in their original order. Equal to the input array when
   *  the board has no scope (whole Brain, per boards.ts's `BoardScope`). */
  items: WorkItem[]
  /** False when the board names no conversations: `items` is the
   *  unfiltered input and `matched`/`unmatched` are both empty. */
  scoped: boolean
  /** Requested ids (de-duplicated) this read carried at least one item for. */
  matched: Id[]
  /** Requested ids (de-duplicated) this read carried no item for. NOT proof
   *  the id is wrong or that the conversation has no work — only that this
   *  particular read did not show any. Callers must say so, never present
   *  the scoped result as a complete picture of those conversations. */
  unmatched: Id[]
  /** Items the SOURCE read itself omitted by its own limit (summed across
   *  `WorkOverview.omitted`'s groups), carried through so a caller can
   *  explain an incomplete scope even when every requested id matched.
   *  0 when the caller did not supply `omitted` or it held nothing. */
  sourceOmitted: number
  /** True only when every requested id matched AND the source read was not
   *  itself truncated. False is the honest default for any gap; a caller
   *  must expose it rather than imply a complete multi-conversation result. */
  complete: boolean
}

const sumOmitted = (omitted: WorkOverview['omitted'] | null | undefined): number =>
  omitted ? Object.values(omitted).reduce((total, n) => total + n, 0) : 0

/** Filter `items` — an existing, already-authorized `/api/work` read, read
 *  UNSCOPED so every conversation is represented — down to a board's
 *  `scope`. `omitted` is that same read's `WorkOverview.omitted`, when the
 *  caller has it, so the source read's own truncation is reflected in
 *  `complete` rather than silently dropped. */
export function filterByScope(
  items: WorkItem[],
  scope: BoardScope | null | undefined,
  omitted?: WorkOverview['omitted'] | null,
): ScopeResult {
  const sourceOmitted = sumOmitted(omitted)
  const requested = scope?.conversations
  if (!requested || requested.length === 0) {
    return { items, scoped: false, matched: [], unmatched: [], sourceOmitted, complete: sourceOmitted === 0 }
  }
  const ids = [...new Set(requested)]
  const wanted = new Set(ids)
  const present = new Set<Id>()
  const filtered = items.filter((item) => {
    const id = item.origin?.conversation
    if (id === undefined || !wanted.has(id)) return false
    present.add(id)
    return true
  })
  const matched = ids.filter((id) => present.has(id))
  const unmatched = ids.filter((id) => !present.has(id))
  return {
    items: filtered,
    scoped: true,
    matched,
    unmatched,
    sourceOmitted,
    complete: unmatched.length === 0 && sourceOmitted === 0,
  }
}
