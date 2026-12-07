/* ------------------------------------------------------------------------ *
 * OPS BOARD COLUMN SCHEMES (Part A). Pure and total: every WorkItem lands in
 * exactly ONE column of a scheme, and nothing the read returned is ever
 * dropped or hidden. Columns are PROJECTIONS of the server's own words
 * (`group`, `stage`, counts) — nothing is derived that the record does not
 * say, there is no card movement, and unknown is a visible column, never a
 * guess. Mirrors the Antigravity prototype's three schemes: SDLC,
 * wait-state triage, and general/non-SDLC (owner: not all Work follows a
 * software development lifecycle).
 * ------------------------------------------------------------------------ */
import type { WorkGroup, WorkItem, WorkStage } from '../work/contract'

export type SchemeId = 'sdlc' | 'wait' | 'general'

export interface OpsColumn {
  id: string
  label: string
  /** What lands here, for the column header's tooltip. */
  hint: string
  /** Auxiliary: part of the scheme but shown only while occupied, so the
   *  board stays dense without ever hiding occupied states. */
  aux?: boolean
  /** Visual emphasis: attention (needs somebody), live (running), fail
   *  (blocked), dim (settled/unknown). */
  tone?: 'attention' | 'live' | 'fail' | 'dim'
}

export interface ColumnScheme {
  id: SchemeId
  label: string
  columns: OpsColumn[]
  /** Total: answers a column id of `columns` for EVERY item. */
  assign: (item: WorkItem) => string
}

/** The stage the server sent, or 'unknown' where an older server sent none.
 *  Missing is said as unknown, never inferred from anything else. */
export const stageOf = (item: WorkItem): WorkStage => item.stage ?? 'unknown'

/* --------------------------- SDLC (7 + aux) ------------------------------ *
 * The development lifecycle board, one column per server stage. Parked,
 * ended and unknown are auxiliary: real columns, drawn while occupied.     */
const SDLC_COLUMNS: OpsColumn[] = [
  { id: 'pending', label: 'Pending', hint: 'Not started: asked, nothing has run' },
  { id: 'building', label: 'Building', hint: 'Being built now or between runs', tone: 'live' },
  { id: 'review', label: 'Awaiting review', hint: 'Runs ended with commits nobody reviewed', tone: 'attention' },
  { id: 'owner', label: 'Needs owner', hint: 'Waiting on your decision', tone: 'attention' },
  { id: 'blocked', label: 'Blocked', hint: 'A recorded blocker holds it', tone: 'fail' },
  { id: 'ready', label: 'Ready to deploy', hint: 'Merged, not deployed' },
  { id: 'done', label: 'Deployed', hint: 'Running where it was aimed' },
  { id: 'parked', label: 'Parked', hint: 'Deliberately set aside', aux: true, tone: 'dim' },
  { id: 'ended', label: 'Ended', hint: 'Ended or answered; see each card’s own words', aux: true, tone: 'dim' },
  { id: 'unknown', label: 'Unknown', hint: 'The server could not determine a stage', aux: true, tone: 'dim' },
]

const SDLC_BY_STAGE: Record<WorkStage, string> = {
  not_started: 'pending',
  building: 'building',
  awaiting_review: 'review',
  awaiting_owner: 'owner',
  blocked: 'blocked',
  ready_to_deploy: 'ready',
  deployed: 'done',
  parked: 'parked',
  ended: 'ended',
  unknown: 'unknown',
}

/* ------------------------- Wait-state triage ----------------------------- *
 * What each piece of work is waiting FOR, most urgent first. The record
 * does not classify a blocker as dependency vs infrastructure, so there is
 * one Blocked column and each card shows the recorded why — never an
 * invented subclass.                                                        */
const WAIT_COLUMNS: OpsColumn[] = [
  { id: 'active', label: 'Active', hint: 'An execution is running now — not waiting', tone: 'live' },
  { id: 'blocked', label: 'Blocked', hint: 'A recorded blocker; the card says why', tone: 'fail' },
  { id: 'owner', label: 'Waiting on you', hint: 'An open decision or owner intervention', tone: 'attention' },
  { id: 'review', label: 'Waiting on review', hint: 'Done building; nobody has reviewed it', tone: 'attention' },
  { id: 'start', label: 'Waiting to start', hint: 'Asked; nothing has run yet' },
  { id: 'parked', label: 'Parked', hint: 'Deliberately set aside', tone: 'dim' },
  { id: 'settled', label: 'Not waiting', hint: 'Ready to deploy, deployed or ended; each card says which', tone: 'dim' },
  { id: 'unknown', label: 'Unknown', hint: 'Not enough record to say what it waits for', aux: true, tone: 'dim' },
]

/** Running NOW per the record's execution counts; waiting states otherwise.
 *  Precedence: an actually-running item is not waiting on anything. */
export function waitColumnOf(item: WorkItem): string {
  if ((item.executions?.running ?? 0) > 0) return 'active'
  const stage = stageOf(item)
  if (stage === 'blocked') return 'blocked'
  if (stage === 'awaiting_owner' || item.decisions_open > 0) return 'owner'
  if (stage === 'awaiting_review') return 'review'
  if (stage === 'not_started') return 'start'
  if (stage === 'parked') return 'parked'
  if (stage === 'building') return 'active'
  if (stage === 'ready_to_deploy' || stage === 'deployed' || stage === 'ended') return 'settled'
  return 'unknown'
}

/* ------------------------ General / non-SDLC ----------------------------- *
 * The server's own exclusive Ledger grouping, passed through untouched:
 * governance, research and anything that is not a build lifecycle.          */
const GENERAL_COLUMNS: OpsColumn[] = [
  { id: 'needs_you', label: 'Needs you', hint: 'Decisions or answers you owe', tone: 'attention' },
  { id: 'in_flight', label: 'In flight', hint: 'Moving work', tone: 'live' },
  { id: 'completed', label: 'Completed', hint: 'Claimed and recorded met' },
  { id: 'returned', label: 'Returned · no outcome', hint: 'Runs ended; nothing recorded it met', tone: 'attention' },
  { id: 'unknown', label: 'Unknown', hint: 'The server could not group it', aux: true, tone: 'dim' },
]

const GENERAL_GROUPS: WorkGroup[] = ['needs_you', 'in_flight', 'completed', 'returned', 'unknown']

export const SCHEMES: Record<SchemeId, ColumnScheme> = {
  sdlc: {
    id: 'sdlc',
    label: 'Development',
    columns: SDLC_COLUMNS,
    assign: (item) => SDLC_BY_STAGE[stageOf(item)] ?? 'unknown',
  },
  wait: {
    id: 'wait',
    label: 'Wait states',
    columns: WAIT_COLUMNS,
    assign: waitColumnOf,
  },
  general: {
    id: 'general',
    label: 'General',
    columns: GENERAL_COLUMNS,
    assign: (item) => (GENERAL_GROUPS.includes(item.group) ? item.group : 'unknown'),
  },
}

export const SCHEME_IDS = Object.keys(SCHEMES) as SchemeId[]

export interface FilledColumn extends OpsColumn {
  items: WorkItem[]
}

/** The scheme's columns in order, each with its items in the order the read
 *  returned them. Core columns always appear (an empty column is honest
 *  information on a dense board); auxiliary ones only while occupied.
 *  Flattening the answer returns every item given, exactly once. */
export function columnsOf(scheme: ColumnScheme, items: WorkItem[]): FilledColumn[] {
  const by = new Map<string, WorkItem[]>(scheme.columns.map((c) => [c.id, []]))
  for (const item of items) {
    const id = scheme.assign(item)
    const bucket = by.get(id)
    if (bucket) bucket.push(item)
    else by.get('unknown')?.push(item)
  }
  return scheme.columns
    .filter((c) => !c.aux || (by.get(c.id) ?? []).length > 0)
    .map((c) => ({ ...c, items: by.get(c.id) ?? [] }))
}

/** "3m", "2h", "5d" since an ISO moment; null where the record said nothing
 *  (the card then says nothing rather than inventing a duration). */
export function agoWords(iso: string | null | undefined, now: number = Date.now()): string | null {
  if (!iso) return null
  const at = Date.parse(iso)
  if (Number.isNaN(at)) return null
  const s = Math.max(0, Math.floor((now - at) / 1000))
  if (s < 60) return `${s}s`
  if (s < 3600) return `${Math.floor(s / 60)}m`
  if (s < 86400) return `${Math.floor(s / 3600)}h`
  return `${Math.floor(s / 86400)}d`
}
