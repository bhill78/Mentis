/* ------------------------------------------------------------------------ *
 * OPS READS (Part A). THE PEER INTERFACE: Parts B (inspector), F (scope),
 * G (layouts) and H (monitor) consume these names; keep them stable.
 *
 * One read: the EXISTING `/api/work` projection (work/api.ts), unchanged.
 * No new store, no second source of truth — an Ops board draws the same
 * answer the Ledger draws, and staleness is said out loud: `asOf` is when
 * the shown answer settled, `stale` that a newer read failed after it.
 * ------------------------------------------------------------------------ */
import { useEffect, useRef, useState } from 'react'
import type { Id } from '../api'
import { useMe } from '../identity'
import { useWorkOverview } from '../work/api'
import type { TurnLink, WorkItem, WorkOverview } from '../work/contract'

/** Reread the board's work at most this often (ms) on a record advance. */
export const OPS_SPACING = 15_000

export interface OpsRead {
  /** The last settled answer; retained (and said stale) through a failure. */
  overview: WorkOverview | null
  items: WorkItem[]
  /** When the shown answer settled (ms epoch); null before the first. */
  asOf: number | null
  /** The newest read failed; what is shown is the last settled answer. */
  stale: boolean
  error: string | null
  loading: boolean
  reload: () => void
  viewer: Id | null
}

/** A board's work: the whole Brain's, or one conversation's. Needs the
 *  MeProvider above it (the viewer is the owner, as everywhere else). */
export function useOpsWork(opts: { conversation?: Id | null; on?: boolean } = {}): OpsRead {
  const { me } = useMe()
  const read = useWorkOverview({
    viewer: me ?? null,
    conversation: opts.conversation ?? null,
    on: opts.on,
    runs: false,
    spacing: OPS_SPACING,
  })
  /* When THIS data settled: the record's honest "as of". */
  const asOf = useRef<number | null>(null)
  const last = useRef<WorkOverview | null>(null)
  if (read.data !== null && read.data !== last.current) {
    last.current = read.data
    asOf.current = Date.now()
  }
  return {
    overview: read.data,
    items: read.data?.items ?? [],
    asOf: asOf.current,
    stale: read.error !== null && read.data !== null,
    error: read.error,
    loading: read.loading,
    reload: read.reload,
    viewer: me ?? null,
  }
}

/** How a card asks to be inspected: Part B's inspector (or any host) takes
 *  this. The board only SELECTS and ASKS — it never moves or changes Work. */
export type InspectHandler = (expectation: Id, origin: TurnLink | null) => void

/** A clock that ticks a component once a minute, for "3m ago" words that do
 *  not rot while the surface sits on a wall. */
export function useMinute(): number {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 60_000)
    return () => window.clearInterval(t)
  }, [])
  return now
}
