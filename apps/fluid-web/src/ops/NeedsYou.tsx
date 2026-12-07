import { useEffect, useRef, useState } from 'react'
import { itemLine, itemUnclear, readItems, UNCLEAR_SAYS } from '../needsItems'
import type { NeedsItem, NeedsItems } from '../needsItems'
import { readKept } from '../quiet2/needs/queue'
import type { Kept } from '../quiet2/needs/queue'
import './ops.css'

/** A form is parked only when every open ask in it was explicitly deferred. */
export function triageItem(item: NeedsItem, kept: Kept | null): 'actionable' | 'parked' {
  return item.kind === 'decision' && item.asks.length > 0 && kept !== null &&
    item.asks.every((ask) => kept.decisions[ask]?.deferred === true) ? 'parked' : 'actionable'
}

/** Read-only triage of the existing inbox. The host opens the original ask. */
export function NeedsYou({ onOpen }: { onOpen: (item: NeedsItem) => void }) {
  const [data, setData] = useState<NeedsItems | null>(null)
  const [kept, setKept] = useState<Kept | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [progressError, setProgressError] = useState<string | null>(null)
  const [asOf, setAsOf] = useState<number | null>(null)
  const [progressAsOf, setProgressAsOf] = useState<number | null>(null)
  const [loading, setLoading] = useState(false)
  const root = useRef<HTMLDivElement>(null)
  const refresh = useRef<() => void>(() => {})
  useEffect(() => {
    let live = true
    let inFlight = false
    let pending = false
    const read = () => {
      if (!live) return
      if (inFlight) { pending = true; return }
      inFlight = true
      setLoading(true)
      const itemsRead = readItems().then((value) => {
        if (!live) return
        if (value.unknown) {
          // An unknown response is not a successful observation of the queue.
          setError(value.why || 'The current queue is unknown')
          setData((previous) => previous ?? value)
        } else {
          setData(value)
          setAsOf(Date.now())
          setError(null)
        }
      }, (e: unknown) => { if (live) setError(String(e)) })
      const progressRead = readKept().then((value) => {
        if (!live) return
        if (value.unreadable) setProgressError(value.unreadable)
        else { setKept(value); setProgressAsOf(Date.now()); setProgressError(null) }
      }, (e: unknown) => { if (live) setProgressError(String(e)) })
      void Promise.all([itemsRead, progressRead]).then(() => {
        if (!live) return
        inFlight = false
        setLoading(false)
        if (pending) { pending = false; read() }
      })
    }
    refresh.current = read
    // The host and its parent both stay mounted behind hidden ancestors.
    const visible = () => document.visibilityState !== 'hidden' && !root.current?.closest('[hidden]')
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
    const timer = window.setInterval(() => { if (visible()) read() }, 60_000)
    return () => {
      live = false
      refresh.current = () => {}
      observer.disconnect()
      document.removeEventListener('visibilitychange', visibility)
      window.clearInterval(timer)
    }
  }, [])
  const items = data?.items ?? []
  const sections = [
    { label: error || progressError || loading ? 'Last observed open' : 'Actionable now', items: items.filter((item) => triageItem(item, kept) === 'actionable') },
    { label: 'Parked', items: items.filter((item) => triageItem(item, kept) === 'parked') },
  ]
  return <div className="ops-board" ref={root}>
    <header className="ops-board-head"><h2 className="ops-board-name">Needs You</h2><span className="ops-board-counts">{data ? `${items.length} open` : 'Reading…'}</span><button type="button" onClick={() => refresh.current()} disabled={loading}>Refresh</button></header>
    <p className="ops-board-note" role="status">{asOf === null ? 'No successful queue observation yet.' : `Queue last observed ${new Date(asOf).toLocaleString()}.`}{progressAsOf !== null ? ` Deferred decisions last observed ${new Date(progressAsOf).toLocaleString()}.` : ' Deferred decisions not yet observed.'}{loading ? ' Refreshing?' : ''}{(error || progressError) && asOf !== null ? ' Showing last observed data; it may be stale.' : ''}</p>
    {error && <p className="ops-board-note fail" role="alert">Could not read Needs You: {error}</p>}
    {data?.unknown && <p className="ops-board-note" role="status">Needs You is unknown{data.why ? `: ${data.why}` : '.'}</p>}
    {progressError && <p className="ops-board-note" role="status">Could not read deferred decisions; open items remain visible: {progressError}</p>}
    {data && !data.unknown && !error && !loading && items.length === 0 && <p className="ops-board-note">Nothing needs you.</p>}
    <div className="ops-cols">{sections.map((section) => <section className="ops-col" aria-label={section.label} key={section.label}>
      <header className="ops-col-head"><span className="ops-col-label">{section.label}</span><span className="ops-col-count">{section.items.length}</span></header>
      <div className="ops-col-cards">{section.items.map((item) => {
        const line = itemLine(item)
        const deferred = item.asks.filter((ask) => kept?.decisions[ask]?.deferred === true).length
        return <button type="button" className="ops-card" key={item.key} onClick={() => onOpen(item)}>
          <span className="ops-card-title">{line.what}</span><span className="ops-card-stage">{line.kind}</span>
          <span className="ops-card-meta">{item.conversation_name || 'Conversation unknown'} · {item.asked_by_name}{deferred > 0 && deferred < item.asks.length ? ` · ${deferred} deferred` : ''}</span>
          {itemUnclear(item) && <span className="ops-card-unknown">{UNCLEAR_SAYS}</span>}
        </button>
      })}</div>
    </section>)}</div>
  </div>
}

export default NeedsYou
