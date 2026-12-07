import { useEffect, useState } from 'react'
import { fluidFetch } from '../fluid/http'

/** Additive /api/owner/security fleet v1; all times are epoch seconds. */
export interface FleetMachine {
  node: string
  label: string
  kind: 'server' | 'remote'
  status: 'local' | 'linked' | 'not linked'
  platform: string | null
  commit: string | null
  release_match: boolean | null
  freshness: {
    state: 'measured' | 'stale' | 'unknown'
    reason: string
    received_at: number | null
    age_s: number | null
    stale_after_s: number
  }
  declared: { capabilities: string[]; job_slots: number | null; job_cpus: number | null; job_memory_mb: number | null }
  measured: {
    cpus: number | null
    memory_total_mb: number | null
    memory_available_mb: number | null
    cpu_utilization_pct: null
    memory_utilization_pct: null
  }
  unavailable: { utilization: string; runtimes: string; disk: string }
}

export interface Fleet { format: 1; observed_at: number; machines: FleetMachine[] }
export interface MachinesRead { fleet: Fleet | null; loading: boolean; error: string | null; stale: boolean }

class FleetReadError extends Error {
  constructor(message: string, readonly denied = false) { super(message) }
}

export async function readFleet(): Promise<Fleet> {
  const response = await fluidFetch('/api/owner/security', { credentials: 'same-origin' })
  if (response.status === 401 || response.status === 403) throw new FleetReadError('Owner sign-in required.', true)
  if (!response.ok) throw new FleetReadError('Machine read failed. Refresh to try again.')
  const body = await response.json() as { fleet?: Fleet }
  if (body.fleet?.format !== 1 || !Array.isArray(body.fleet.machines)) {
    throw new Error('Machine projection is unavailable on this server.')
  }
  return body.fleet
}

export function failedFleetRead(old: MachinesRead, error: unknown): MachinesRead {
  const fleet = error instanceof FleetReadError && error.denied ? null : old.fleet
  return { fleet, loading: false, stale: fleet !== null,
    error: error instanceof Error ? error.message : 'Machine read failed.' }
}

/** Missing values stay missing; zero is meaningful for budgets (0 MiB means unbounded). */
export function quantity(value: number | null, unit = ''): string {
  return value === null || !Number.isFinite(value) ? 'Unknown' : `${value.toLocaleString('en-US')}${unit}`
}

export function machineFreshness(machine: FleetMachine, observedAt: number, now: number) {
  const fresh = machine.freshness
  const age = fresh.age_s === null ? null : fresh.age_s + Math.max(0, now - observedAt)
  const state = fresh.state === 'measured' && age !== null && age > fresh.stale_after_s ? 'stale' : fresh.state
  return { state, age, reason: state === 'stale' ? 'Last measurement is older than 300 seconds.' : fresh.reason }
}

const style = `
.ops-machines{height:100%;min-height:0;display:flex;flex-direction:column;background:var(--surface);color:var(--text)}
.ops-machines header{display:flex;align-items:center;gap:10px;padding:8px 12px;border-bottom:1px solid var(--line);flex-wrap:wrap}
.ops-machines h2,.ops-machines h3,.ops-machines p{margin:0}.ops-machines h2{font-size:14px}.ops-machines h3{font-size:14px}
.ops-machines button{margin-left:auto;font:inherit;color:inherit;background:var(--wash);border:1px solid var(--line);border-radius:6px;padding:3px 9px}
.ops-machines .machine-grid{overflow:auto;display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,330px),1fr));gap:10px;padding:12px;align-content:start}
.ops-machines article{border:1px solid var(--line);border-radius:var(--radius-lg,8px);padding:12px 14px;display:grid;gap:10px;background:var(--surface)}
.ops-machines .machine-head{display:flex;justify-content:space-between;gap:8px;padding-bottom:8px;border-bottom:1px solid var(--line)}.ops-machines small,.ops-machines .dim{color:var(--text-dim);font-size:11px}
.ops-machines .chip{display:inline-block;font-size:11px;padding:2px 7px;border:1px solid var(--line);border-radius:99px;margin:2px 4px 2px 0}
.ops-machines .metrics{display:grid;grid-template-columns:1fr 1fr;gap:10px}.ops-machines .metric{padding:8px 10px;border:1px solid var(--line);border-radius:6px;font-size:12px;display:grid;gap:5px;align-content:start;background:var(--surface-sunken,var(--wash))}
.ops-machines .kicker{font-size:10px;text-transform:uppercase;letter-spacing:.06em;color:var(--text-dim)}
.ops-machines .unreported{height:8px;border:1px solid var(--line);background:repeating-linear-gradient(135deg,transparent,transparent 4px,var(--line) 4px,var(--line) 5px)}
.ops-machines summary{cursor:pointer;font-size:12px}.ops-machines ul{font-size:11px;padding-left:18px;margin:6px 0 0}.ops-machines .notice{padding:8px 12px;font-size:12px}
`

/** Exported view lets the host/reviewer inspect every read state without another data source. */
export function MachinesView({ read, reload, now = Date.now() / 1000 }: {
  read: MachinesRead; reload: () => void; now?: number
}) {
  const { fleet, error, stale, loading } = read
  return <section className="ops-machines" aria-label="Machines and runtimes">
    <style>{style}</style>
    <header><span className="kicker">Resources</span><h2>Machines &amp; Runtimes</h2>
      <span className="chip">{fleet?.machines.length ?? '—'}</span><small>Declared vs measured</small>
      <button type="button" onClick={reload} disabled={loading}>{loading ? 'Refreshing…' : 'Refresh'}</button>
    </header>
    {error && <p className="notice" role="alert">{stale ? 'Stale snapshot. ' : ''}{error}</p>}
    {fleet && <p className="notice dim">As of {new Date(fleet.observed_at * 1000).toLocaleString()}{stale ? ' · STALE' : ''}. Read only.</p>}
    {!fleet && <p className="notice" role="status">{loading ? 'Loading machines…' : 'Machine information unavailable.'}</p>}
    {fleet?.machines.length === 0 && <p className="notice">No machines reported.</p>}
    <div className="machine-grid">{fleet?.machines.map(machine => {
      const freshness = machineFreshness(machine, fleet.observed_at, now)
      const measured = machine.measured
      const declared = machine.declared
      return <article key={machine.node}>
        <div className="machine-head"><div><h3>{machine.label || machine.node}</h3><small>{machine.kind === 'server' ? 'Mentis server' : 'Execution node'} · {machine.node}</small></div>
          <span className="chip">{machine.status}</span></div>
        <div><span className="chip">{machine.platform ?? 'OS unknown'}</span><small>Release {machine.commit?.slice(0, 12) ?? 'unknown'} · {machine.release_match === null ? 'comparison unknown' : machine.release_match ? 'matches server' : 'differs from server'}</small>
          {declared.capabilities.map(cap => <span className="chip" key={cap}>{cap} · declared</span>)}</div>
        <div className="metrics">
          <div className="metric"><div className="kicker">Declared job budget</div>
            <div>{quantity(declared.job_slots)} slots · {quantity(declared.job_cpus)} CPUs</div>
            <small>Memory cap: {declared.job_memory_mb === 0 ? 'Unbounded (0 MiB)' : quantity(declared.job_memory_mb, ' MiB')}</small>
            <small>Allocation and occupied slots unknown.</small></div>
          <div className="metric"><div className="kicker">Measured host facts · {freshness.state}</div>
            <div>{quantity(measured.cpus)} logical CPUs</div>
            <div>RAM {quantity(measured.memory_available_mb, ' MiB')} available / {quantity(measured.memory_total_mb, ' MiB')} total</div>
            <small>{freshness.reason}{freshness.age !== null ? ` Age ${Math.floor(freshness.age)}s.` : ''}</small>
            <div className="kicker">Measured utilization · unavailable</div>
            <div className="unreported" aria-label="Utilization unavailable" />
            <small>{machine.unavailable.utilization} Hatched means missing telemetry.</small></div>
        </div>
        <details><summary>Runtimes &amp; missing telemetry</summary><ul>
          <li>{machine.unavailable.runtimes}</li><li>{machine.unavailable.disk}</li>
          {measured.cpus === null && <li>Logical CPU count is unknown.</li>}
          {(measured.memory_total_mb === null || measured.memory_available_mb === null) && <li>Host memory measurement is incomplete or unavailable.</li>}
          {declared.capabilities.length === 0 && <li>No machine capabilities declared.</li>}
        </ul></details>
      </article>
    })}</div>
  </section>
}

export function Machines() {
  const [read, setRead] = useState<MachinesRead>({ fleet: null, loading: true, error: null, stale: false })
  const [revision, setRevision] = useState(0)
  const [now, setNow] = useState(() => Date.now() / 1000)
  useEffect(() => {
    let live = true
    let pending = false
    const load = async () => {
      if (pending) return
      pending = true
      setRead(old => ({ ...old, loading: true }))
      try {
        const fleet = await readFleet()
        if (live) setRead({ fleet, loading: false, error: null, stale: false })
      } catch (e) {
        if (live) setRead(old => failedFleetRead(old, e))
      } finally { pending = false }
    }
    void load()
    const timer = window.setInterval(() => { setNow(Date.now() / 1000); void load() }, 15_000)
    return () => { live = false; window.clearInterval(timer) }
  }, [revision])
  return <MachinesView read={read} reload={() => setRevision(n => n + 1)} now={now} />
}
