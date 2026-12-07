/* ------------------------------------------------------------------------ *
 * OPERATIONS MONITOR WALLBOARD (Part H). The prototype's dedicated
 * full-screen presentation mode (reference app.js renderMonitorLayout, 2×3
 * wallboard), rebuilt over the SAME authorized reads the Ops board and
 * Needs You make — `useOpsWork` (the existing /api/work projection) and
 * Part C's queue reads — and nothing else. Read-only throughout: it
 * changes, moves and answers nothing.
 *
 * ONLY WHAT THE RECORD SAYS IS SHOWN. The big numbers are Part A's own
 * wait-state buckets and Part C's own triage; freshness says when each read
 * settled and when a newer one failed; and what the wallboard does not
 * draw — machine and runtime telemetry (Part D's fleet projection lives on
 * the Machines surface) — its panel says explicitly instead of inventing
 * activity; `runtime_why_not` is the server's own word on runtime.
 *
 * INTEGRATION IS BY PROPS, not by this file mounting itself: the integrator
 * decides where it lives and wires `isMonitorToggleKey` (M) to open it,
 * `onExit` to leave it, `onInspect`/`onOpenItem` to its inspector and posts.
 * Preserved prototype keys, without overriding existing app shortcuts:
 * M leaves (toggle), F fullscreens, both only while shown, never from a
 * field, never after something nearer the key handled it; Escape goes
 * through the app's one Esc registry (fluid/escape.ts), below any open
 * drawer or sheet.
 * ------------------------------------------------------------------------ */
import { useEffect, useRef, useState, type ReactNode } from 'react'
import type { Id } from '../api'
import { onEscape } from '../fluid/escape'
import { itemLine, readItems } from '../needsItems'
import type { NeedsItem, NeedsItems } from '../needsItems'
import { readKept } from '../quiet2/needs/queue'
import type { Kept } from '../quiet2/needs/queue'
import type { WorkItem } from '../work/contract'
import { useMinute, useOpsWork, type InspectHandler } from './api'
import { agoWords } from './columns'
import {
  freshnessWords, isMonitorToggleKey, keyFactsOf, keyIntent,
  monitorBuckets, monitorTiles, rowWords, splitNeeds,
} from './monitor-logic'
import './monitor.css'

/** Re-exported for the host that mounts the monitor: wire M to open it. */
export { isMonitorToggleKey }

/** Esc leaves the monitor BELOW an open drawer or sheet (ESC.detail 300,
 *  ESC.pane 250 close first) and ABOVE the surfaces hidden underneath it
 *  (ESC.lens 200 on down), mirroring the prototype's Escape layering:
 *  modals and the inspector close first, then the monitor. */
export const MONITOR_ESC_PRIORITY = 210

/** Reread the decision queue at most this often while visible (ms). */
export const MONITOR_NEEDS_SPACING = 60_000

/** A wallboard row cap: what is beyond it is counted, never silently cut. */
const CAP = 7

export interface MonitorProps {
  /** Scope the work read to one conversation; null reads the whole Brain. */
  conversation?: Id | null
  /** Leave the monitor (M, Esc, the Exit button). Without it the monitor
   *  renders no exit control and M/Esc leave it alone. */
  onExit?: () => void
  /** Part B's inspector seam: rows become buttons that ask, never act. */
  onInspect?: InspectHandler
  /** Open a Needs You item's asking post (the host decides how). */
  onOpenItem?: (item: NeedsItem) => void
}

export default function Monitor({ conversation = null, onExit, onInspect, onOpenItem }: MonitorProps) {
  const root = useRef<HTMLElement>(null)
  const work = useOpsWork({ conversation })
  const minute = useMinute()

  /* ---- the decision queue: Part C's reads, bounded and visible-only ---- */
  const [needsData, setNeedsData] = useState<NeedsItems | null>(null)
  const [kept, setKept] = useState<Kept | null>(null)
  const [needsError, setNeedsError] = useState<string | null>(null)
  const [needsAsOf, setNeedsAsOf] = useState<number | null>(null)
  const refresh = useRef<() => void>(() => {})
  useEffect(() => {
    let live = true
    let inFlight = false
    const read = () => {
      if (!live || inFlight) return
      inFlight = true
      const items = readItems().then((value) => {
        if (!live) return
        if (value.unknown) {
          /* An unknown answer is not a successful observation of the queue. */
          setNeedsError(value.why || 'The current queue is unknown')
          setNeedsData((previous) => previous ?? value)
        } else {
          setNeedsData(value)
          setNeedsAsOf(Date.now())
          setNeedsError(null)
        }
      }, (e: unknown) => { if (live) setNeedsError(String(e)) })
      const progress = readKept().then((value) => {
        if (!live) return
        if (value.unreadable) setKept(null)
        else setKept(value)
      }, () => { if (live) setKept(null) })
      void Promise.all([items, progress]).then(() => { inFlight = false })
    }
    refresh.current = read
    /* The monitor may sit mounted behind a hidden host, like the board. */
    const visible = () =>
      document.visibilityState !== 'hidden' && !root.current?.closest('[hidden]')
    let wasVisible = visible()
    const visibility = () => {
      const now = visible()
      if (now && !wasVisible) read()
      wasVisible = now
    }
    const observer = new MutationObserver(visibility)
    for (let node = root.current?.parentElement; node; node = node.parentElement)
      observer.observe(node, { attributes: true, attributeFilter: ['hidden'] })
    document.addEventListener('visibilitychange', visibility)
    if (wasVisible) read()
    const timer = window.setInterval(() => { if (visible()) read() }, MONITOR_NEEDS_SPACING)
    return () => {
      live = false
      refresh.current = () => {}
      observer.disconnect()
      document.removeEventListener('visibilitychange', visibility)
      window.clearInterval(timer)
    }
  }, [])

  /* ---- preserved keys: M leaves, F fullscreens, Esc via the registry ---- */
  useEffect(() => {
    const covered = () => !!root.current?.closest('[hidden]')
    const flip = () => {
      if (typeof document === 'undefined') return
      if (document.fullscreenElement) void document.exitFullscreen().catch(() => {})
      else void root.current?.requestFullscreen?.().catch(() => {})
    }
    const key = (e: KeyboardEvent) => {
      if (covered()) return
      const intent = keyIntent(keyFactsOf(e))
      if (intent === 'toggle' && onExit) { e.preventDefault(); onExit() }
      else if (intent === 'fullscreen') { e.preventDefault(); flip() }
    }
    window.addEventListener('keydown', key)
    const off = onEscape(MONITOR_ESC_PRIORITY, () => {
      if (covered() || !onExit) return false
      /* Leave real fullscreen first, the monitor on the next Esc — the
         prototype's layering. (In browser fullscreen the browser itself
         usually takes the first Esc.) */
      if (typeof document !== 'undefined' && document.fullscreenElement) {
        void document.exitFullscreen().catch(() => {})
        return true
      }
      onExit()
      return true
    })
    return () => {
      window.removeEventListener('keydown', key)
      off()
    }
  }, [onExit])

  const buckets = monitorBuckets(work.items)
  const needs = splitNeeds(needsData, kept)
  const tiles = monitorTiles(work.overview, buckets, needs)
  const notShown = (['parked', 'settled', 'unknown'] as const)
    .map((k) => ({ k, n: buckets[k].length }))
    .filter((x) => x.n > 0)

  const workRow = (item: WorkItem) => {
    const m = rowWords(item, minute)
    const inner = (
      <>
        <span className="ops-mon-row-title">{item.title ?? item.expectation}</span>
        <span className="ops-mon-row-meta">
          {m.who} · {m.words}{m.ago ? ` · ${m.ago} ago` : ''}
        </span>
      </>
    )
    return onInspect ? (
      <button type="button" className="ops-mon-row" key={item.expectation}
        onClick={() => onInspect(item.expectation, item.origin ?? null)}>{inner}</button>
    ) : (
      <div className="ops-mon-row" key={item.expectation}>{inner}</div>
    )
  }

  const needsRow = (item: NeedsItem) => {
    const line = itemLine(item)
    const ago = item.at ? agoWords(new Date(item.at * 1000).toISOString(), minute) : null
    const inner = (
      <>
        <span className="ops-mon-row-title">{line.what}</span>
        <span className="ops-mon-row-meta">
          {line.kind} · {item.conversation_name ?? 'Conversation unknown'}{ago ? ` · ${ago} ago` : ''}
        </span>
      </>
    )
    return onOpenItem ? (
      <button type="button" className="ops-mon-row" key={item.key}
        onClick={() => onOpenItem(item)}>{inner}</button>
    ) : (
      <div className="ops-mon-row" key={item.key}>{inner}</div>
    )
  }

  const rows = (all: ReactNode[], total: number, empty: string) =>
    total === 0 ? <p className="ops-mon-empty">{empty}</p> : (
      <>
        {all}
        {total > CAP && <p className="ops-mon-more">+{total - CAP} more — open the board</p>}
      </>
    )

  const panel = (label: string, count: string, tone: string, body: ReactNode) => (
    <section className={`ops-mon-panel tone-${tone}`} aria-label={label}>
      <header className="ops-mon-panel-head">
        <h3 className="ops-mon-panel-name">{label}</h3>
        <span className="ops-mon-panel-count">{count}</span>
      </header>
      <div className="ops-mon-panel-body">{body}</div>
    </section>
  )

  const counted = (k: 'active' | 'review' | 'blocked' | 'start') =>
    work.overview === null ? '—' : String(buckets[k].length)

  return (
    <section className="ops-mon" ref={root} aria-label="Operations Monitor">
      <header className="ops-mon-head">
        <h2 className="ops-mon-name">Operations Monitor</h2>
        <p className="ops-mon-fresh" role="status">
          {freshnessWords('Work', work.asOf, work.stale, minute)}
          {' · '}
          {freshnessWords('Decisions', needsAsOf, needsError !== null && needsAsOf !== null, minute)}
        </p>
        <span className="ops-mon-tools">
          <button type="button" className="ops-mon-btn"
            onClick={() => { work.reload(); refresh.current() }} disabled={work.loading}>
            Refresh
          </button>
          <button type="button" className="ops-mon-btn" title="Fullscreen (F)"
            onClick={() => {
              if (document.fullscreenElement) void document.exitFullscreen().catch(() => {})
              else void root.current?.requestFullscreen?.().catch(() => {})
            }}>
            Fullscreen
          </button>
          {onExit && (
            <button type="button" className="ops-mon-btn" title="Exit the monitor (M or Esc)"
              onClick={onExit}>
              Exit
            </button>
          )}
        </span>
      </header>
      {work.error && (
        <p className="ops-mon-note fail" role="alert">
          Could not read Work: {work.error}{work.asOf !== null ? ' — showing the last settled answer.' : ''}
        </p>
      )}
      {needsError && (
        <p className="ops-mon-note fail" role="alert">
          Could not read Needs You: {needsError}{needsAsOf !== null ? ' — showing the last observed queue.' : ''}
        </p>
      )}
      <div className="ops-mon-tiles">
        {tiles.map((t) => (
          <div className={`ops-mon-tile tone-${t.tone}`} key={t.id}>
            <div className="ops-mon-tile-value">{t.value}</div>
            <div className="ops-mon-tile-label">{t.label}</div>
            <div className="ops-mon-tile-sub">{t.sub}</div>
          </div>
        ))}
      </div>
      <div className="ops-mon-grid">
        {panel('Active execution', counted('active'), 'live',
          rows(buckets.active.slice(0, CAP).map(workRow), buckets.active.length,
            work.overview === null ? 'No settled Work read yet.' : 'Nothing is recorded running.'))}
        {panel('Decisions for you', needs.unknown ? '?' : String(needs.actionable.length), 'attention',
          <>
            {rows(needs.actionable.slice(0, CAP).map(needsRow), needs.actionable.length,
              needs.unknown ? `Unknown — ${needs.why}.` : 'Nothing needs you.')}
            {buckets.owner.length > 0 && (
              <>
                <h4 className="ops-mon-panel-sub">Work waiting on you</h4>
                {buckets.owner.slice(0, CAP).map(workRow)}
              </>
            )}
          </>)}
        {panel('Review queue', counted('review'), 'attention',
          rows(buckets.review.slice(0, CAP).map(workRow), buckets.review.length,
            work.overview === null ? 'No settled Work read yet.' : 'The review queue is clear.'))}
        {panel('Blockers', counted('blocked'), 'fail',
          rows(buckets.blocked.slice(0, CAP).map(workRow), buckets.blocked.length,
            work.overview === null ? 'No settled Work read yet.' : 'No recorded blocker.'))}
        {panel('Waiting to start', counted('start'), 'plain',
          rows(buckets.start.slice(0, CAP).map(workRow), buckets.start.length,
            work.overview === null ? 'No settled Work read yet.' : 'Nothing is waiting to start.'))}
        {panel('Machines & runtimes', 'not drawn here', 'dim',
          <>
            <p className="ops-mon-empty">
              This wallboard draws no machine or runtime telemetry yet; the Machines
              surface shows the owner fleet projection. Nothing is inferred here.
            </p>
            {work.overview?.runtime_why_not && (
              <p className="ops-mon-empty">Runtime not observed: {work.overview.runtime_why_not}</p>
            )}
          </>)}
      </div>
      <p className="ops-mon-foot">
        {notShown.length > 0
          ? `Not shown on this wallboard: ${notShown.map((x) => `${x.n} ${x.k}`).join(' · ')} — open the Work board for them. `
          : ''}
        Read-only: the monitor observes Work and changes nothing.
      </p>
    </section>
  )
}
