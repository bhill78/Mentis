/** Slide-over port of Antigravity app.js renderInspector. */
import { useCallback, useEffect, useId, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import { CLIENT_HEADERS } from '../../api'
import { fluidFetch } from '../../fluid/http'
import { useLayer } from '../../fluid/frame/layer'
import type { OpsProjection, OpsSnapshot, OpsSurfaceHostProps, OpsWorkItem } from './contract'
import { detailSummary, matchesProjection, mergedDetail, object, rows, strings, words, type Detail } from './filter'
import { store } from '../../fluid/store'
import type { NeedsItem } from '../../needsItems'
import Inbox from '../needs/Inbox'
import { NeedsItemRow } from '../GlobalDock'
import { useNeedsBound } from '../needs/about'
import { READ_ONLY } from '../live'
import { leftNeedsYou, stillOwed } from './answered'
import { modelLag } from './notes'
import './inspector.css'

/* THE OWNER'S OPEN DECISIONS ON THIS WORK, ANSWERABLE HERE (owner feedback
   2026-12-07). Not a second decision system: the items are Quiet's own Needs
   You items (`/fluid/api/needs-you/items`, the store's one read that the bell
   and the dock count), and they are drawn and answered by Quiet's own inbox
   (needs/Inbox.tsx), which sends each answer through the decision forms' own
   path (experimental/decisions.ts). Which of them belong to this Work is the
   record's: the decision expectations the native work detail lists under it
   (`/api/work/<id>` `decisions`, its whole tree, delegated child requests
   included), matched by exact id to each item's asks. */
export function decisionItemsFor(items: readonly NeedsItem[] | null | undefined, decisionIds: readonly string[]): NeedsItem[] {
  if (!items || !decisionIds.length) return []
  const want = new Set(decisionIds)
  return items.filter((it) => it.kind === 'decision' && it.asks.some((a) => want.has(a)))
}

/* EVERYTHING THE OWNER OWES ON THIS WORK (review F1): not only decisions. The record's own list
   of what the viewer owes under the Work (the trunk status `you_owe`, carried by the board
   snapshot as `owed`), the open decisions of its tree, and the Work itself where it is owed to
   the owner -- each matched by exact id to Needs You's items of any kind (decision, input,
   request), which are answered here with Quiet's own controls. */
export interface OwedRow { expectation: string; expects?: string | null; turn?: string | null; number?: number | null; conversation?: string | null; asked_by_alias?: string | null; because?: string | null }
export function owedRows(v: unknown): OwedRow[] {
  return Array.isArray(v) ? v.filter((r): r is OwedRow => !!r && typeof r === 'object' && typeof (r as OwedRow).expectation === 'string') : []
}
export function owedItemsFor(items: readonly NeedsItem[] | null | undefined, ids: readonly string[]): NeedsItem[] {
  if (!items || !ids.length) return []
  const want = new Set(ids)
  return items.filter((it) => it.asks.some((a) => want.has(a)) || want.has(it.key))
}
function useNeedsItemsHere(): { items: NeedsItem[] | null; owner: string | null } {
  useEffect(() => store.follow(), [])
  const sub = useCallback((fn: () => void) => store.subscribe('needs-items', fn), [])
  const got = useSyncExternalStore(sub, () => store.needsItems)
  useEffect(() => { void store.loadNeedsItems().catch(() => {}) }, [])
  return { items: got?.items ?? null, owner: got?.owner ?? null }
}

export interface InspectorProps {
  expectation: string | null
  snapshot: OpsSnapshot | null
  projections?: OpsProjection[]
  onClose: () => void
  onOpenConversation: OpsSurfaceHostProps['onOpenConversation']
  onOpenProjection?: (id: string) => void
  /** Integrator may retain enrichment for board search without replacing it
   * with the next slim snapshot. Full data is cached separately in this drawer. */
  onDetail?: (expectation: string, summary: Detail) => void
  loadDetail?: (expectation: string, signal: AbortSignal) => Promise<unknown>
  monitor?: boolean
  /** go to a conversation (and post) in Quiet, from a decision's own links */
  onGo?: (conversation: string, post?: string) => void
  /** Quiet's Needs You inbox, where what the snapshot did not carry is listed */
  onOpenInbox?: () => void
  /** An ask shown here left Needs You (answered): the host reads the board again at once (D-5). */
  onAnswered?: () => void
}

export async function loadWorkDetail(expectation: string, signal: AbortSignal): Promise<unknown> {
  const res = await fluidFetch(`/api/work/${encodeURIComponent(expectation)}`, { headers: CLIENT_HEADERS, signal, cache: 'no-store' })
  if (!res.ok) throw new Error(`HTTP ${res.status}`)
  const data: unknown = await res.json()
  if (!data || typeof data !== 'object' || Array.isArray(data) || object(data).error) throw new Error(words(object(data).error, 'Invalid work-detail response'))
  return data
}

export function formatDuration(value: unknown): string {
  if (typeof value !== 'number' || !Number.isFinite(value)) return '—'
  const s = Math.max(0, Math.round(value)), m = Math.floor(s / 60), h = Math.floor(m / 60), d = Math.floor(h / 24)
  if (s < 60) return `${s}s`
  if (m < 60) return s % 60 ? `${m}m ${s % 60}s` : `${m}m`
  if (h < 48) return m % 60 ? `${h}h ${m % 60}m` : `${h}h`
  return h % 24 ? `${d}d ${h % 24}h` : `${d}d`
}
export function formatRelative(value: unknown, now = Date.now()): string {
  const iso = typeof value === 'string' && /^\d{4}-\d\d-\d\dT/.test(value) && !/(Z|[+-]\d\d:\d\d)$/i.test(value) ? `${value}Z` : value
  const ms = typeof iso === 'number' ? iso * (iso > 1e12 ? 1 : 1000) : typeof iso === 'string' ? Date.parse(iso) : NaN
  if (!Number.isFinite(ms)) return words(value)
  const s = Math.round((now - ms) / 1000)
  if (s < 0) return `in ${formatDuration(-s)}`
  return s < 60 ? `${s}s ago` : s < 3600 ? `${Math.floor(s / 60)}m ago` : s < 86400 ? `${Math.floor(s / 3600)}h ago` : `${Math.floor(s / 86400)}d ago`
}
const tokens = (v: unknown) => typeof v !== 'number' ? '—' : v >= 1e6 ? `${(v / 1e6).toFixed(2)}M` : v >= 1e3 ? `${(v / 1e3).toFixed(1)}k` : String(v)
const alias = (v: unknown) => '@' + words(v, '?').replace(/^@/, '')

export default function Inspector(props: InspectorProps) {
  // Per mounted Operations place and Brain, never a module-global cross-Brain cache.
  const cache = useRef(new Map<string, unknown>())
  const key = `${props.snapshot?.meta.brain_id ?? ''}:${props.expectation ?? ''}`
  return props.expectation ? <OpenInspector key={key} {...props} expectation={props.expectation} cache={cache.current} cacheKey={key} /> : null
}

function OpenInspector(props: InspectorProps & { expectation: string; cache: Map<string, unknown>; cacheKey: string }) {
  const { expectation, snapshot, onClose, onOpenConversation, cache, cacheKey } = props
  const [full, setFull] = useState<unknown>(() => cache.get(cacheKey))
  const [loading, setLoading] = useState(!cache.has(cacheKey))
  const [error, setError] = useState<string | null>(null)
  const [attempt, retry] = useState(0)
  const [jsonUrl, setJsonUrl] = useState<string | null>(null)
  const id = useId()
  const close = useRef(onClose); close.current = onClose
  const onDetail = useRef(props.onDetail); onDetail.current = props.onDetail
  const item = snapshot?.mentis.items.find((i) => i.expectation === expectation)
  /* NOT ON THIS SNAPSHOT'S PAGE: its real status is the native detail's own (review F2) */
  const f = object(full)
  const fallback: OpsWorkItem = { expectation, title: words(f.title, snapshot ? 'Work item outside current window' : 'Work item'), column: '', column_reason: '', wait_category: '',
    wait_label: typeof f.status_words === 'string' ? f.status_words : 'Unknown', stage: typeof f.stage === 'string' ? f.stage : '', state: typeof f.state === 'string' ? f.state : undefined,
    group: typeof f.group === 'string' ? f.group : undefined, status_words: typeof f.status_words === 'string' ? f.status_words : undefined,
    origin: f.origin && typeof f.origin === 'object' ? f.origin as OpsWorkItem['origin'] : undefined, state_duration: null, is_stale_work: false }
  const work = item ?? fallback
  const detail = mergedDetail(work, full)
  const origin = { ...object(object(full).origin), ...work.origin }
  const conv = typeof origin.conversation === 'string' ? origin.conversation : null
  const turn = typeof origin.turn === 'string' ? origin.turn : undefined
  const boards = (props.projections ?? []).filter((b) => matchesProjection({ ...work, detail }, b))
  const timing = object(detail.timing)
  const ex = typeof timing.execution_s === 'number' ? timing.execution_s : null
  const wait = typeof timing.waiting_s === 'number' ? timing.waiting_s : null
  const timed = ex != null && wait != null && ex >= 0 && wait >= 0 && ex + wait > 0
  const execPct = timed ? Math.max(ex > 0 ? 3 : 0, Math.min(100, Math.round(ex / (ex + wait) * 100))) : 0
  const machines = rows(detail.machines)
  const models = rows(detail.models)
  const executions = rows(detail.executions_list)
  const decisions = rows(detail.decisions)
  const detached = rows(detail.detached)
  const members = rows(detail.members).filter((m) => m.request !== expectation)
  const openDecisionIds = useMemo(() => decisions.filter((d) => !d.answered && typeof d.expectation === 'string').map((d) => d.expectation as string), [decisions])
  const { items: needs, owner } = useNeedsItemsHere()
  const owed = useMemo(() => owedRows(work.owed), [work.owed])
  const owedIds = useMemo(() => [...new Set([...openDecisionIds, ...owed.map((r) => r.expectation), expectation])], [openDecisionIds, owed, expectation])
  const mine = useMemo(() => owedItemsFor(needs, owedIds), [needs, owedIds])
  const yours = useMemo(() => mine.filter((it) => it.kind === 'decision'), [mine])
  const otherAsks = useMemo(() => mine.filter((it) => it.kind !== 'decision'), [mine])
  const answerable = useMemo(() => new Set(mine.flatMap((it) => it.asks)), [mine])
  /* asks answered while this inspector is open: never offered as owed again, even before the
     next snapshot says so (D-5) */
  const [answeredHere, setAnsweredHere] = useState<ReadonlySet<string>>(() => new Set())
  const owedUnlisted = stillOwed(owed, answerable, answeredHere)
  const waitsOnYou = work.state === 'waiting-on-you' || /waiting on you/i.test(work.status_words ?? '') || /waiting on you/i.test(work.waiting_for ?? '')
  /* the details Needs You shows for its items (what each is about), from the same one answer */
  const [opened] = useState(() => Date.now())
  const listedKey = useMemo(() => (needs === null ? null : JSON.stringify(otherAsks.map((it) => it.key))), [needs, otherAsks])
  const bound = useNeedsBound(opened, otherAsks.length ? listedKey : null)
  /* AN ANSWER GIVEN HERE (or anywhere) takes its question off Needs You: the
     work detail is read again, so the inspector says what the record now says */
  const shownAsks = useRef(new Set<string>())
  const answeredRef = useRef(props.onAnswered); answeredRef.current = props.onAnswered
  useEffect(() => {
    // Answered only on positive evidence: a Needs You read that no longer lists an ask it listed
    // (an ask leaving this Work's owed set is not evidence of an answer). No read, no inference.
    if (needs === null) return
    const listed = new Set(needs.flatMap((it) => it.asks))
    const gone = leftNeedsYou(shownAsks.current, listed)
    shownAsks.current = new Set([...[...shownAsks.current].filter((a) => listed.has(a)), ...answerable])
    if (gone.length) {
      setAnsweredHere((was) => new Set([...was, ...gone]))
      retry((n) => n + 1)
      answeredRef.current?.()
    }
  }, [answerable, needs])
  const othersOwe = openDecisionIds.filter((id) => !answerable.has(id) && decisions.find((d) => d.expectation === id)?.owed_by !== owner)
  const goDecision = (c: string, post?: string) => { if (props.onGo) { onClose(); props.onGo(c, post) } else { onClose(); onOpenConversation(c, post) } }
  const missing = error ? 'Detail unavailable (read failed)' : loading ? 'Loading detail…' : 'Not recorded'

  useEffect(() => {
    const controller = new AbortController()
    let active = true
    const timer = setTimeout(() => controller.abort(), 20_000)
    setLoading(true); setError(null)
    ;(props.loadDetail ?? loadWorkDetail)(expectation, controller.signal).then((data) => {
      if (!active) return
      cache.set(cacheKey, data); setFull(data)
      onDetail.current?.(expectation, detailSummary(data))
    }).catch((err: unknown) => {
      if (active) setError(controller.signal.aborted ? 'Work-detail request timed out.' : err instanceof Error ? err.message : String(err))
    }).finally(() => { clearTimeout(timer); if (active) setLoading(false) })
    return () => { active = false; clearTimeout(timer); controller.abort() }
  }, [expectation, cache, cacheKey, attempt, props.loadDetail])

  useEffect(() => {
    if (full === undefined) return
    const url = URL.createObjectURL(new Blob([JSON.stringify(full, null, 2)], { type: 'application/json' }))
    setJsonUrl(url)
    return () => URL.revokeObjectURL(url)
  }, [full])

  useEffect(() => {
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null
    const focus = requestAnimationFrame(() => document.getElementById(id)?.querySelector<HTMLButtonElement>('[data-inspector-close]')?.focus())
    const keyboard = (event: KeyboardEvent) => {
      if (event.key === 'Escape') { event.preventDefault(); event.stopImmediatePropagation(); close.current(); return }
      if (event.key !== 'Tab') return
      const pane = document.getElementById(id)
      const buttons = pane ? [...pane.querySelectorAll<HTMLElement>('button:not(:disabled),a[href],input,select,[tabindex="0"]')].filter((e) => e.getClientRects().length) : []
      const first = buttons[0], last = buttons[buttons.length - 1]
      if (event.shiftKey && (document.activeElement === first || !pane?.contains(document.activeElement))) { event.preventDefault(); last?.focus() }
      else if (!event.shiftKey && (document.activeElement === last || !pane?.contains(document.activeElement))) { event.preventDefault(); first?.focus() }
    }
    window.addEventListener('keydown', keyboard, true)
    return () => { cancelAnimationFrame(focus); window.removeEventListener('keydown', keyboard, true); if (opener?.isConnected) opener.focus() }
  }, [id])

  const navigate = (beside: boolean, post?: string) => { if (conv) { onClose(); onOpenConversation(conv, post, beside) } }
  useLayer(<div className="q-shell q-ops-inspector-layer">
    <aside id={id} className="q-inspector" data-monitor={props.monitor || undefined} role="dialog" aria-modal="false" aria-labelledby={`${id}-title`}>
      <header className="q-inspector-head"><div><span className="q-kicker">Native Mentis Work · {work.instance_name ?? snapshot?.meta.instance_name ?? 'this Brain'} · {expectation}</span><h2 id={`${id}-title`}>{work.title}</h2></div><button type="button" className="q-btn" aria-label="Close inspector" data-inspector-close onClick={onClose}>×</button></header>
      <div className="q-inspector-body" aria-busy={loading}>
        {modelLag(snapshot) && <p className="q-insp-muted" role="note" data-model-behind>{modelLag(snapshot)!.words}</p>}
        {item?.owed_status === 'unreported' && <p className="q-insp-muted" role="note" data-owed-unreported>What you owe under this Work could not be read in this snapshot; the record below is the native detail's own.</p>}
        {!item && !snapshot && <p className="q-insp-muted" role="status" data-no-snapshot>The Operations snapshot has not been read yet (the server may be busy; it is retried). The status below is read from the native work detail.</p>}
        {!item && snapshot && <p className="q-insp-muted" data-outside-snapshot>{snapshot.meta.window === 'all' ? 'This Work is not among the Work this board snapshot holds, so it has no card here; its status below is read from the native work detail.' : 'Work item outside current window. Expand the time window to include it on the board.'}</p>}
        {loading && <p className="q-insp-muted" role="status">Loading /api/work/{expectation}…</p>}
        {error && <div className="q-insp-error" role="alert">Could not load work detail: {error}{full !== undefined && <p>Showing previously loaded detail.</p>}<button type="button" className="q-btn" onClick={() => retry((n) => n + 1)}>Retry detail</button></div>}
        <div className="q-insp-actions">
          <button type="button" className="q-btn q-btn-accent" disabled={!conv} onClick={() => navigate(true)}>Open Conversation beside</button>
          <button type="button" className="q-btn" disabled={!conv || !turn} onClick={() => navigate(false, turn)}>Work Turn ↗</button>
          <button type="button" className="q-btn" disabled={!conv} onClick={() => navigate(false)}>Mentis Conv ↗</button>
          {jsonUrl ? <a className="q-btn" href={jsonUrl} target="_blank" rel="noopener">JSON ↗</a> : <button type="button" className="q-btn" disabled>JSON ↗</button>}
        </div>
        {(mine.length > 0 || openDecisionIds.length > 0 || owed.length > 0 || waitsOnYou) && <section className="q-insp-section q-insp-decisions" data-inspector-decisions aria-label="What this Work needs from you">
          <h3 className="q-kicker">Needs you on this Work{mine.length > 0 && ` · ${mine.reduce((n, it) => n + (it.kind === 'decision' ? Math.max(1, it.asks.length) : 1), 0)}`}{openDecisionIds.length > 0 && ` · open decisions ${openDecisionIds.length}`}</h3>
          {yours.length > 0 && <ul className="q2-gdock-list q-insp-inbox"><Inbox items={yours} go={goDecision} readOnly={READ_ONLY} listed={needs !== null} /></ul>}
          {otherAsks.length > 0 && <ul className="q2-gdock-list q-insp-asks" data-inspector-asks>{otherAsks.map((it) => <NeedsItemRow key={it.key} it={it} about={bound.of(it)} aboutError={bound.errorOf(it)} rereading={bound.reading && !!bound.shown}
            stale={bound.brainChanged} go={(c, post) => goDecision(c, post)} beside={null} openers={{ record: undefined, file: undefined }} remember={false} />)}</ul>}
          {needs !== null && owedUnlisted.map((r) => <div className="q-insp-row" key={r.expectation} data-owed={r.expectation}><span className="q-insp-state" data-state="owed">Owed by you · {words(r.expects, 'request')}</span><div>{words(r.because, 'Asked of you under this Work')}{r.asked_by_alias ? ` — asked by ${alias(r.asked_by_alias)}` : ''}</div>{r.conversation && <button type="button" className="q-link-btn" onClick={() => goDecision(r.conversation!, r.turn ?? undefined)}>Go to the asking post to answer ↗</button>}</div>)}
          {needs !== null && waitsOnYou && !mine.length && !owedUnlisted.length && <p className="q-insp-muted" data-owed-unmatched>The record says this Work waits on you, but what is owed was not in this snapshot.{props.onOpenInbox && <> <button type="button" className="q-link-btn" onClick={() => { onClose(); props.onOpenInbox?.() }}>Open Needs You ↗</button></>}</p>}
          {needs === null && (openDecisionIds.length > 0 || owed.length > 0 || waitsOnYou) && <p className="q-insp-muted" role="status">Reading what needs you…</p>}
          {needs !== null && othersOwe.length > 0 && <p className="q-insp-muted">{othersOwe.length} open decision(s) here are owed by someone else; they are listed below.</p>}
        </section>}
        <section className="q-insp-section"><h3 className="q-kicker">Saved Board Projections ({boards.length})</h3><div className="q-insp-chips">{boards.length ? boards.map((b) => <button type="button" className="q-proj-chip" key={b.id} disabled={!props.onOpenProjection} onClick={() => { onClose(); props.onOpenProjection?.(b.id) }}>{b.name}</button>) : <span className="q-insp-muted">Not matched by any saved projection</span>}</div></section>
        <section className="q-insp-section"><h3 className="q-kicker">Operational Status</h3><dl className="q-kv">
          <dt>Wait state</dt><dd><strong>{work.wait_label}</strong>{work.waiting_for && ` — ${work.waiting_for}`}</dd>
          <dt>State duration</dt><dd className="q-insp-mono">{work.state_duration ? `${formatDuration(work.state_duration.seconds)} (${work.state_duration.basis ?? 'basis not recorded'})` : 'Not recorded'}</dd>
          <dt>Mentis record</dt><dd className="q-insp-mono">group={work.group ?? '—'} · stage={work.stage || '—'} · state={work.state ?? '—'}</dd>
          <dt>Conversation</dt><dd>{words(origin.conversation_name, snapshot?.mentis.conversations.find((c) => c.id === conv)?.name ?? '—')}</dd>
          <dt>Workflow</dt><dd>{strings(detail.workflow_names).join(', ') || work.workflows?.join(', ') || (error || loading ? missing : 'No named workflow')}</dd>
          <dt>Participants</dt><dd>{work.agents?.map(alias).join(', ') || 'Unassigned'}</dd>
          <dt>Runtimes</dt><dd className="q-insp-mono">{strings(detail.runtimes).join(', ') || missing}</dd>
          <dt>Models</dt><dd className="q-insp-mono">{models.length ? models.map((m) => `${words(m.model)} (${tokens(object(m.tokens).total)})`).join(', ') : missing}</dd>
          <dt>Machine</dt><dd>{machines.length ? machines.map((m) => `${words(m.label ?? m.node)} (${words(m.status ?? m.source)})`).join(', ') : work.matched_jobs?.length ? work.matched_jobs.map((j) => `${words(j.node_label ?? j.node)} (${words(j.job_state)})`).join(', ') : missing}</dd>
          {detail.outcome != null && <><dt>Outcome</dt><dd>{words(detail.outcome)}</dd></>}
        </dl></section>
        <section className="q-insp-section"><h3 className="q-kicker">Active Execution vs Waiting Time</h3>{Object.keys(timing).length ? <>
          {timed && <div className="q-time-bar" aria-hidden="true"><div className="q-time-exec" style={{ width: `${execPct}%` }} /><div className="q-time-wait" style={{ width: `${100 - execPct}%` }} /></div>}
          <dl className="q-kv"><dt>Active execution</dt><dd className="q-insp-mono">{formatDuration(timing.execution_s)}</dd><dt>Waiting time</dt><dd className="q-insp-mono">{formatDuration(timing.waiting_s)}</dd><dt>Total elapsed</dt><dd className="q-insp-mono">{formatDuration(timing.elapsed_s)}</dd></dl>
        </> : <p className="q-insp-muted">{error || loading ? missing : 'No timing evidence in Mentis lineage record.'}</p>}</section>
        <section className="q-insp-section"><h3 className="q-kicker">Dependencies, Decisions &amp; Detached Jobs</h3>
          {decisions.map((dec, i) => { const at = object(dec.origin); const c = typeof at.conversation === 'string' ? at.conversation : null; const t = typeof at.turn === 'string' ? at.turn : typeof at.post === 'string' ? at.post : undefined; return <div className="q-insp-row" key={words(dec.expectation, String(i))} data-decision={words(dec.expectation, '')}><span className="q-insp-state" data-state={dec.answered ? 'answered' : 'owner'}>{dec.answered ? 'Answered' : 'Open Decision'}</span>{!dec.answered && (answerable.has(words(dec.expectation, '')) ? <span className="q-insp-muted" data-decision-note> · answer above</span> : (dec.owed_by_alias ?? dec.owed_by) ? <span className="q-insp-muted" data-decision-note> · owed by {alias(dec.owed_by_alias ?? dec.owed_by)}</span> : null)}<div>{words(dec.question, '(no question)')}</div>{!dec.answered && c && <button type="button" className="q-link-btn" onClick={() => goDecision(c, t)}>Go to the asking post ↗</button>}</div> })}
          {detached.map((dt, i) => <div className="q-insp-row" key={words(dt.operation, String(i))}><span className="q-insp-mono">{words(dt.operation)}</span>{dt.live_job != null && <span className="q-insp-state">{words(object(dt.live_job).job_state)} on {words(object(dt.live_job).node_label ?? object(dt.live_job).node)}</span>}<div>{words(dt.what, '')}</div>{dt.report_because != null && <div className="q-insp-muted">{words(dt.report_because)}</div>}</div>)}
          {members.length > 0 && <div className="q-insp-row"><span className="q-insp-muted">Lineage children:</span><div className="q-insp-chips">{members.map((m, i) => <span className="q-insp-member q-insp-mono" key={i}>{words(m.role)}: {words(m.request)}</span>)}</div></div>}
          {!decisions.length && !detached.length && !members.length && <p className="q-insp-muted">{error || loading ? missing : 'None recorded.'}</p>}
        </section>
        <section className="q-insp-section"><h3 className="q-kicker">Executions ({words(detail.executions_words, error ? 'unavailable' : loading ? 'loading' : String(executions.length))})</h3>
          {executions.map((run, i) => <div className="q-insp-execution" key={words(run.execution, String(i))}><strong>{alias(run.agent)}</strong> · <span className="q-insp-mono">{words(run.runtime)}</span> · <span className="q-insp-state" data-state={words(run.state)}>{words(run.state)}</span>{run.started_at != null && <time className="q-insp-muted" dateTime={words(run.started_at)} title={words(run.started_at)}> {formatRelative(run.started_at)}</time>}{run.summary != null && <div className="q-insp-muted">{words(run.summary)}</div>}</div>)}
          {!executions.length && <p className="q-insp-muted">{error || loading ? missing : 'No executions recorded.'}</p>}
        </section>
      </div>
    </aside>
  </div>)
  return null
}
