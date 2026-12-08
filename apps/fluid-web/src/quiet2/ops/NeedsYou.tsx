/** Port of prototype/app.js renderNeedsYouSurface. Decisions stay in native Inbox. */
import type { OpsSurfaceHostProps } from './contract'
import { modelLag } from './notes'
import './surfaces.css'

export const hygieneBuckets = [
  { id: 'actionable', title: 'Actionable Now', description: 'Active conversation, non-parked, non-test-marked', open: true },
  { id: 'parked', title: 'Parked (Mentis stage=parked)', description: 'Explicitly parked Work', open: true },
  { id: 'historical_legacy', title: 'Historical / Legacy (Unresolved)', description: 'Open > 7d, legacy, or archived — not inferred abandoned', open: true },
  { id: 'test_related', title: 'Test / Disposable / Evaluation Marked', description: 'Explicit TEST / DISPOSABLE / e2e / Perf check markers', open: false },
] as const

export interface HygieneRow {
  question: string; conversation?: string; conversation_name?: string; post?: string; turn?: string
  kind?: string; age_s?: number | null; signals?: string[]; work_expectation?: string
  links?: { turn_url?: string }
}
export function hygieneRows(value: unknown): HygieneRow[] {
  return Array.isArray(value) ? value.filter((r): r is HygieneRow => !!r && typeof r === 'object' && typeof r.question === 'string') : []
}
export function duration(seconds: number | null | undefined): string {
  if (seconds == null || !Number.isFinite(seconds)) return '—'
  const s = Math.max(0, Math.floor(seconds))
  if (s < 60) return `${s}s`
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`
  if (s < 86400) return `${Math.floor(s / 3600)}h ${Math.floor(s % 3600 / 60)}m`
  return `${Math.floor(s / 86400)}d ${Math.floor(s % 86400 / 3600)}h`
}
/** No prototype instance links or executable URL schemes reach native navigation. */
export function safeTurnURL(value: string | undefined): string | undefined {
  if (!value || !/^\/(?!\/)/.test(value)) return undefined
  return value
}
export function SurfaceHead({ host, kind, title, count, children }: { host: OpsSurfaceHostProps; kind: string; title: string; count?: number; children?: import('react').ReactNode }) {
  return <div className="q-pane-head"><div className="q-pane-head-left"><span className="q-pane-kind">{kind}</span><span className="q-pane-title">{title}</span>{count != null && <span className="q-count">{count}</span>}{children}</div><div className="q-pane-head-actions">{host.totalPanes > 1 && host.slot === 's1' && <button type="button" className="q-btn q-btn-sm" onClick={host.onRecede}>Recede</button>}{host.totalPanes > 1 && <button type="button" className="q-icon-btn" aria-label="Close pane" onClick={host.onClose}>×</button>}</div></div>
}
export default function NeedsYou(host: OpsSurfaceHostProps & { onOpenInbox: () => void }) {
  const ny = host.snapshot?.mentis.needs_you_hygiene
  // P0's provisional policy spelling is accepted alongside the original API spelling.
  const policy = ny && ('hygiene_policy' in ny ? String(ny.hygiene_policy ?? '') : ny.policy)
  return <><SurfaceHead host={host} kind="Surface" title="Needs You Hygiene" count={ny?.total}><span className="q-pill q-pill-instance">{host.snapshot?.meta.instance_name ?? 'Loading…'}</span></SurfaceHead><div className="q-surface-scroll">{modelLag(host.snapshot) && <p className="q-ops-notes" role="note" data-model-behind>{modelLag(host.snapshot)!.words}</p>}
    <button type="button" className="q-link-btn" onClick={host.onOpenInbox}>Open Needs You inbox</button>
    {!ny ? <div className="q-empty">{!host.snapshot ? 'Reading the Operations snapshot…' : 'Needs You unavailable in this read; no count is asserted. Open the Needs You inbox for it.'}</div> : <><p className="q-ops-policy">{policy}</p>{hygieneBuckets.map((bucket) => {
      const rows = hygieneRows(ny.buckets[bucket.id])
      return <details className="q-hygiene-section" key={bucket.id} open={bucket.open}><summary><span>{bucket.title} <span className="q-ops-bucket-description">— {bucket.description}</span></span><span className="q-count">{rows.length}</span></summary>{rows.length ? rows.map((r, i) => <div className="q-ny-row" key={`${r.work_expectation ?? r.post ?? r.question}:${i}`}><div className="q-ops-row-title"><span>{r.question}</span><span className="mono muted">{duration(r.age_s)}</span></div><div className="q-ops-row-meta"><span>{r.conversation_name} · <span className="mono">{r.kind}</span>{r.signals?.length ? ` · ${r.signals[0]}` : ''}</span><span className="q-ops-row-actions">{r.conversation && <button type="button" className="q-link-btn" onClick={() => host.onOpenConversation(r.conversation!, undefined, true)}>Open Conv beside</button>}{r.conversation && (r.post || r.turn) ? <button type="button" className="q-link-btn" onClick={() => host.onOpenConversation(r.conversation!, r.post ?? r.turn)}>Turn ↗</button> : safeTurnURL(r.links?.turn_url) && <a href={safeTurnURL(r.links?.turn_url)}>Turn ↗</a>}{r.work_expectation && <button type="button" className="q-link-btn" onClick={() => host.onInspect(r.work_expectation!)}>Inspect Work</button>}</span></div></div>) : <div className="q-empty">None in this category</div>}</details>
    })}</>}
  </div></>
}
