import { useEffect, useRef, useState } from 'react'
import type { OpsFilters, OpsSnapshot, OpsSurfaceKey } from './contract'
import { object } from './filter'
import { atLeast, openPartial, partialTitle } from './notes'
import './filters.css'

export interface FiltersProps {
  snapshot: OpsSnapshot | null
  filters: OpsFilters
  onFilters: (filters: OpsFilters) => void
  countdown?: string
  paused?: boolean
  onOpenSurface?: (surface: OpsSurfaceKey) => void
  activeSurfaces?: OpsSurfaceKey[]
  /** Lanes received from the machines that reported them (External.tsx); null: none reported. */
  externalLanes?: number | null
}
export default function Filters({ snapshot, filters, onFilters, countdown, paused, onOpenSurface, activeSurfaces = [], externalLanes }: FiltersProps) {
  const [search, setSearch] = useState(filters.search)
  const latest = useRef({ filters, onFilters })
  latest.current = { filters, onFilters }
  useEffect(() => { setSearch(filters.search) }, [filters.search])
  useEffect(() => {
    if (search === latest.current.filters.search) return
    const timer = setTimeout(() => latest.current.onFilters({ ...latest.current.filters, search }), 180)
    return () => clearTimeout(timer)
  }, [search])
  const items = snapshot?.mentis.items ?? []
  const partial = openPartial(snapshot)
  const base = items.filter((i) => !(filters.hideLoadHarness && i.is_load_harness))
  const owners = [...new Set(items.flatMap((i) => i.agents ?? []))].sort((a, b) => a.localeCompare(b))
  // The original's "Hide (N)": every load-harness item in the snapshot, hidden or not.
  const harness = items.filter((i) => i.is_load_harness).length
  const ny = snapshot?.mentis.needs_you_hygiene
  const machines = snapshot?.mentis.machines_inventory?.machines
  const linked = machines?.filter((m) => ['linked', 'connected'].includes(String(object(m.connectivity).status))).length
  const waits = [
    ['active_execution', 'Active', 'st-live'], ['dependency_waiting', 'Dep Wait', 'st-live'],
    ['review_waiting', 'Review', ''], ['infra_blocker', 'Blocked', 'st-fail'],
  ]
  const jumps: [OpsSurfaceKey, string, string, string][] = [
    ['surface:needs_you', 'Needs You', ny ? `${ny.bucket_counts.actionable ?? '—'}/${ny.total}` : '—', 'st-attention'],
    ['surface:machines', 'Machines', machines ? `${linked}/${machines.length}` : '—', 'st-ok'],
    ['surface:external', 'External', externalLanes == null ? '—' : `${externalLanes} lanes`, 'st-ext'],
  ]
  return <>
    <div className="q-ops-counts" aria-label="Operations signals">
      {waits.map(([id, label, cls]) => <button type="button" key={id} className={`q-stat-btn ${cls}${filters.waitFilter === id ? ' on' : ''}`} aria-pressed={filters.waitFilter === id} title={partialTitle(partial)} onClick={() => onFilters({ ...filters, waitFilter: filters.waitFilter === id ? '' : id })}><b>{snapshot ? atLeast(base.filter((i) => i.wait_category === id).length, !!partial) : '—'}</b> {label}</button>)}
      {jumps.map(([id, label, value, cls]) => <button type="button" key={id} className={`q-stat-btn ${cls}${activeSurfaces.includes(id) ? ' on' : ''}`} aria-pressed={activeSurfaces.includes(id)} disabled={!onOpenSurface} onClick={() => onOpenSurface?.(id)} title={id === 'surface:external' && externalLanes == null ? 'No machine has reported lanes' : undefined}><b>{value}</b> {label}</button>)}
    </div>
    <div className="q-ops-filters">
      <input className="q-search" type="search" aria-label="Search Operations" placeholder="Search work…" value={search} onChange={(e) => setSearch(e.target.value)} />
      <select className="q-select" aria-label="Owner filter" value={filters.participant} onChange={(e) => onFilters({ ...filters, participant: e.target.value })}>
        <option value="">All owners ({owners.length})</option>
        {filters.participant && !owners.includes(filters.participant) && <option value={filters.participant}>@{filters.participant.replace(/^@/, '')} (outside window)</option>}
        {owners.map((o) => <option value={o} key={o}>@{o.replace(/^@/, '')}</option>)}
      </select>
      <label className="q-chk q-ops-harness" title="Load-harness Work (R11 load tests) on every board, the signal counts and the Monitor"><input type="checkbox" aria-label={`Hide load-harness Work (${harness})`} checked={filters.hideLoadHarness} onChange={(e) => onFilters({ ...filters, hideLoadHarness: e.target.checked })} /><span>Hide load-harness ({snapshot ? harness : '—'})</span></label>
      <span className="q-countdown">{paused ? 'Paused' : countdown ?? 'Refresh not scheduled'}</span>
    </div>
  </>
}
