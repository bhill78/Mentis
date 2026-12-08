/** Wallboard port of prototype/app.js renderMonitorLayout and index.html monitor. */
import { useEffect, useRef, useState, type ReactNode } from 'react'
import type { OpsSnapshot, OpsWorkItem } from './contract'
import { duration, hygieneRows } from './NeedsYou'
import { Meter, number, numeric, record, records, words } from './Machines'
import { modelLag, openPartial } from './notes'
import './monitor.css'

export function monitorData(snapshot: OpsSnapshot | null) {
  const items = (snapshot?.mentis.items ?? []).filter((w) => !w.is_load_harness)
  const mentis = snapshot?.mentis
  const machines = records(mentis?.machines_inventory?.machines)
  const linked = machines.filter((m) => record(m.allocated).kind === 'job_slots')
  const sum = (key: string) => linked.length && linked.every((m) => number(record(m.allocated)[key]) !== null) ? linked.reduce((n, m) => n + Number(record(m.allocated)[key]), 0) : null
  return {
    active: items.filter((w) => w.wait_category === 'active_execution'),
    review: items.filter((w) => w.wait_category === 'review_waiting' || ['awaiting_review', 'in_review', 'verification'].includes(w.column)),
    blockers: items.filter((w) => w.wait_category === 'infra_blocker'),
    depWait: items.filter((w) => w.wait_category === 'dependency_waiting'),
    decisions: hygieneRows(mentis?.needs_you_hygiene?.buckets.actionable),
    openRuns: records(record(mentis?.working).open), runningJobs: records(record(mentis?.jobs).running),
    runsReported: Array.isArray(record(mentis?.working).open), jobsReported: Array.isArray(record(mentis?.jobs).running),
    machines, linked, slotsUsed: sum('slots_used'), slotsTotal: sum('slots_total'),
  }
}
/** A live run's title: the Participant running it, where `/api/working` could name them (it says
 * "?" where it could not), else its Persona, else the run (ops-delegated D5, review N6). */
export function runTitle(r: Record<string, unknown>): unknown {
  const named = typeof r.name === 'string' && r.name && r.name !== '?' ? r.name : null
  return named ?? r.persona_name ?? r.run
}
/** The Persona beside the title, only where the title is the Participant and the two differ. */
export function runPersona(r: Record<string, unknown>): string | null {
  const title = runTitle(r)
  return typeof r.persona_name === 'string' && r.persona_name && title !== r.persona_name && title === r.name ? r.persona_name : null
}
export function monitorTiming(fetched: string | undefined, now: number, paused: boolean, hidden: boolean, nextRefreshAt?: number | null) {
  const at = fetched ? Date.parse(fetched) : NaN
  const age = Number.isFinite(at) ? Math.max(0, Math.floor((now - at) / 1000)) : null
  return {
    // As the top bar and app.js updateFreshnessUI: Live · Ns, Stale after 90 s, Paused · old.
    freshness: age === null ? 'No snapshot' : paused ? `Paused · ${duration(age)} old` : age > 90 ? `Stale · ${duration(age)} old` : `Live · ${duration(age)}`,
    countdown: paused ? 'Paused' : hidden ? 'Tab hidden' : nextRefreshAt == null ? 'Refresh unreported' : `Refresh ${Math.max(0, Math.ceil((nextRefreshAt - now) / 1000))}s`,
  }
}
export function monitorShortcut(key: string, blocked: boolean): 'back' | 'fullscreen' | null {
  if (blocked) return null
  return key === 'Escape' || key.toLowerCase() === 'm' ? 'back' : key.toLowerCase() === 'f' ? 'fullscreen' : null
}
export interface MonitorProps {
  snapshot: OpsSnapshot | null; onInspect: (expectation: string) => void; onBack: () => void
  onOpenConversation?: (conversation: string, post?: string, beside?: boolean) => void
  paused?: boolean; onPause?: () => void; onRefresh?: () => void; nextRefreshAt?: number | null
  /** Existing inspector/editor/settings above the host must block global shortcuts. */
  shortcutsBlocked?: boolean
  /** External collector's own projection; never substitute native Work. */
  externalActivity?: ReactNode
  /** The source's status line (loading, retrying, paused, failed) with its Resume/Retry. */
  status?: ReactNode
}
function Panel({ title, count, children, external = false }: { title: string; count?: number | string; children: ReactNode; external?: boolean }) {
  return <section className={`q-mon-panel${external ? ' is-ext' : ''}`}><div className="q-mon-panel-head"><h3>{title}</h3>{count != null && <span className="q-count">{count}</span>}{external && <span className="q-pill q-pill-ext">External</span>}</div><div className="q-mon-panel-body">{children}</div></section>
}
function WorkRow({ item: w, onInspect, blocker = false }: { item: OpsWorkItem; onInspect: MonitorProps['onInspect']; blocker?: boolean }) {
  return <button type="button" className="q-mon-row" data-inspect={w.expectation} onClick={() => onInspect(w.expectation)}><div className="q-mon-row-title">{w.title.slice(0, blocker ? 82 : 88)}</div><div className="q-mon-row-meta"><strong>{w.owner ? `@${w.owner.replace(/^@/, '')}` : 'Unassigned'}</strong><span className={blocker ? 'q-ops-fail' : undefined}>{blocker ? w.waiting_for?.slice(0, 75) : w.wait_label}</span><span className="mono">{duration(w.state_duration?.seconds)}</span></div></button>
}
export default function Monitor(props: MonitorProps) {
  const { snapshot, onInspect, onBack, paused = false } = props
  const data = monitorData(snapshot), ny = snapshot?.mentis.needs_you_hygiene
  const guard = snapshot?.meta.load_test_guard, host = record(record(guard).local_host), memory = record(host.memory)
  const [now, setNow] = useState(Date.now), [hidden, setHidden] = useState(() => typeof document !== 'undefined' && document.hidden)
  const [fullscreenError, setFullscreenError] = useState<string | null>(null)
  const root = useRef<HTMLDivElement>(null)
  const back = () => {
    // Keep the shell keyboard target alive when the focused monitor control
    // unmounts, so the existing workspace m shortcut can enter again.
    ;(root.current?.closest('.q-shell') as HTMLElement | null)?.focus()
    if (document.fullscreenElement) void document.exitFullscreen().catch(() => {})
    onBack()
  }
  const fullscreen = async () => {
    try {
      if (document.fullscreenElement) await document.exitFullscreen()
      else await (root.current?.closest('.q-shell') ?? root.current)?.requestFullscreen()
      setFullscreenError(null)
    } catch { setFullscreenError('Fullscreen is unavailable in this browser.') }
  }
  useEffect(() => {
    const tick = () => { setNow(Date.now()); setHidden(document.hidden) }
    const timer = window.setInterval(tick, 1000)
    document.addEventListener('visibilitychange', tick)
    return () => { window.clearInterval(timer); document.removeEventListener('visibilitychange', tick) }
  }, [])
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null
      const modal = [...document.querySelectorAll<HTMLElement>('[aria-modal="true"],[role="dialog"],[role="menu"]')].some((el) => el.getClientRects().length > 0)
      // P0 also owns an m handler on its root. Leaving a modal's key untouched
      // here would let that parent act behind the modal. Preserve text insertion
      // (no preventDefault) while keeping m/f out of the underlying host.
      if (props.shortcutsBlocked || modal) {
        if (['m', 'f'].includes(e.key.toLowerCase())) e.stopPropagation()
        return
      }
      const action = monitorShortcut(e.key, !!(props.shortcutsBlocked || modal || e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey || target?.closest('input,textarea,select,[contenteditable="true"]')))
      if (!action) return
      e.preventDefault(); e.stopPropagation()
      if (action === 'back') back(); else void fullscreen()
    }
    document.addEventListener('keydown', key, true)
    return () => document.removeEventListener('keydown', key, true)
  }, [onBack, props.shortcutsBlocked])
  // Open Work beyond the snapshot bound: Work counts are lower bounds and empty panels say so.
  const partial = openPartial(snapshot), ge = partial ? '≥' : ''
  const partialSub = partial ? ` · partial: ${partial.shown} of ${partial.total} open shown` : ''
  const none = (said: string) => partial ? `None among the ${partial.shown} of ${partial.total} open Work items in this snapshot.` : said
  const timing = monitorTiming(snapshot?.meta.fetched_at, now, paused || guard?.paused === true, hidden, props.nextRefreshAt)
  const lag = modelLag(snapshot)
  if (lag && !paused) timing.freshness = lag.label
  const kpis = [
    { label: 'Active Execution', value: snapshot ? `${ge}${data.active.length + data.openRuns.length + data.runningJobs.length}${data.runsReported && data.jobsReported ? '' : '+'}` : '—', sub: `${data.runsReported ? data.openRuns.length : 'unreported'} runs · ${data.jobsReported ? data.runningJobs.length : 'unreported'} jobs${partialSub}`, color: '--live' },
    { label: 'Actionable Decisions', value: ny ? data.decisions.length : '—', sub: ny ? `${ny.total} open (${ny.bucket_counts.test_related ?? 'unreported'} test-marked)` : 'Unreported', color: '--attention' },
    { label: 'Review & Verify', value: snapshot ? `${ge}${data.review.length}` : '—', sub: `Awaiting review or verification${partialSub}`, color: '--accent' },
    { label: 'Blockers', value: snapshot ? `${ge}${data.blockers.length}` : '—', sub: `${ge}${data.depWait.length} dependency waiting${partialSub}`, color: '--fail' },
    { label: 'Job Slots Allocated', value: `${numeric(data.slotsUsed)}/${numeric(data.slotsTotal)}`, sub: `${data.linked.length} linked nodes`, color: '--live' },
    { label: 'This Host (Measured)', value: number(memory.load_pct) !== null ? `${memory.load_pct}% RAM` : '—', sub: number(memory.free_gb) !== null ? `${memory.free_gb} GB free · ${numeric(host.cpu_pct, '% CPU')}` : 'Host OS CPU/RAM unreported', color: '--ok' },
  ]
  return <div className="q-layout-monitor" ref={root} aria-label="Operations Monitor"><div className="q-mon-top"><div className="q-mon-brand"><span className="q-mon-title">Mentis Operations Monitor</span><span className="q-pill q-pill-instance">{snapshot?.meta.instance_name ?? 'Mentis'}</span><span className="q-pill q-pill-fresh" role="status">{timing.freshness}</span></div><time className="q-mon-clock">{new Date(now).toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit', second: '2-digit' })}</time><div className="q-mon-controls"><span className="q-countdown">{timing.countdown}</span><button type="button" className="q-btn q-btn-attention q-btn-sm" disabled={!props.onPause} onClick={props.onPause}>{paused ? 'Resume' : 'Pause (R11)'}</button>{props.onRefresh && <button type="button" className="q-btn q-btn-sm" onClick={props.onRefresh}>Refresh</button>}<button type="button" className="q-btn q-btn-sm" title="Fullscreen (F)" onClick={() => void fullscreen()}>Fullscreen</button><button type="button" className="q-btn q-btn-sm q-btn-accent" title="Return to Quiet Workspace (Esc / M)" onClick={back}>← Quiet Workspace</button></div></div>
    {props.status}
    {fullscreenError && <div role="status">{fullscreenError}</div>}
    <div className="q-mon-ribbon">{kpis.map((k) => <div className="q-mon-kpi" key={k.label}><div className="q-mon-kpi-val" style={{ color: `var(${k.color})` }}>{k.value}</div><div className="q-mon-kpi-lbl">{k.label}</div><div className="q-mon-kpi-sub">{k.sub}</div></div>)}</div>
    <div className="q-mon-grid"><Panel title="Active Execution & Live Agents" count={snapshot ? `${ge}${data.active.length + data.openRuns.length + data.runningJobs.length}` : undefined}>{data.openRuns.map((r, i) => <div className="q-mon-row" key={`run:${i}`}><div className="q-mon-row-title">{words(runTitle(r))}</div><div className="q-mon-row-meta"><span className="mono">{words(r.runtime)}</span>{runPersona(r) ? <span>{words(runPersona(r))}</span> : null}<span>{words(r.words ?? r.state)}</span></div></div>)}{data.runningJobs.map((j, i) => <div className="q-mon-row" key={`job:${i}`}><div className="q-mon-row-title">Job {words(j.operation)}</div><div className="q-mon-row-meta">{words(record(record(snapshot?.mentis.machines_inventory).node_labels)[words(j.node)] ?? j.node)} · {numeric(j.cpus)} CPU</div></div>)}{data.active.slice(0, 6).map((w) => <WorkRow key={w.expectation} item={w} onInspect={onInspect} />)}{!data.active.length && !data.openRuns.length && !data.runningJobs.length && <div className="q-empty">{snapshot ? none('No active executions right now.') : 'No snapshot returned.'}</div>}</Panel>
      <Panel title="Actionable Owner Decisions" count={ny ? data.decisions.length : undefined}>{data.decisions.slice(0, 6).map((r, i) => {
        const row = <><div className="q-mon-row-title">{r.question.slice(0, 96)}</div><div className="q-mon-row-meta"><span>{r.conversation_name}</span><span className="mono">{duration(r.age_s)}</span></div></>
        return r.work_expectation || (r.conversation && props.onOpenConversation) ? <button type="button" className="q-mon-row" key={i} onClick={() => r.work_expectation ? onInspect(r.work_expectation) : props.onOpenConversation?.(r.conversation!, r.post ?? r.turn, true)}>{row}</button> : <div className="q-mon-row" key={i}>{row}</div>
      })}{!data.decisions.length && <div className="q-empty">{ny ? 'No actionable non-test decisions.' : 'Needs You unreported.'}</div>}</Panel>
      <Panel title="Review & Verification Queue" count={snapshot ? `${ge}${data.review.length}` : undefined}>{data.review.slice(0, 6).map((w) => <WorkRow key={w.expectation} item={w} onInspect={onInspect} />)}{!data.review.length && <div className="q-empty">{snapshot ? none('Review queue clear.') : 'No snapshot returned.'}</div>}</Panel>
      <Panel title="Blockers & Stalls" count={snapshot ? `${ge}${data.blockers.length}` : undefined}>{data.blockers.slice(0, 6).map((w) => <WorkRow key={w.expectation} item={w} onInspect={onInspect} blocker />)}{!data.blockers.length && <div className="q-empty">{snapshot ? none('No blocked items.') : 'No snapshot returned.'}</div>}</Panel>
      <Panel title="Linked Machines & Runtimes" count={snapshot?.mentis.machines_inventory ? data.machines.length : undefined}>{data.machines.map((m, i) => {
        const alloc = record(m.allocated), meas = record(m.measured)
        return <div className="q-mon-row" key={i}><div className="q-mon-row-title q-ops-row-title"><span>{words(m.name)}</span><span className="mono muted">{words(record(m.connectivity).status)}</span></div><div className="q-mon-row-meta"><span>{alloc.kind === 'job_slots' ? `Alloc: ${numeric(alloc.slots_used)}/${numeric(alloc.slots_total)} slots · ${numeric(alloc.cpus_used)}/${numeric(alloc.cpus_total)}c` : `${numeric(alloc.slots_used)} open runs · ${records(m.local_models).length} Ollama models`}</span><span>{number(meas.ram_pct) !== null ? `Measured: ${meas.ram_pct}% RAM · ${numeric(meas.cpu_pct, '% CPU')}` : 'OS CPU/RAM unreported'}</span></div><Meter value={alloc.kind === 'job_slots' ? alloc.slots_pct : null} /></div>
      })}{!data.machines.length && <div className="q-empty">{!snapshot ? 'Reading the Operations snapshot…' : snapshot.mentis.machines_inventory ? 'No machines reported.' : 'Machines unavailable in this read.'}</div>}</Panel>
      <Panel title="External Coordinator Activity" external>{props.externalActivity ?? <div className="q-empty">External activity unavailable · no snapshot received. Native Mentis Work is shown in the other tiles.</div>}</Panel>
    </div></div>
}
