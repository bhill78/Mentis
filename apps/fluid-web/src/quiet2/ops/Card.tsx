import type { KeyboardEvent } from 'react'
import type { OpsSurfaceHostProps, OpsWorkItem } from './contract'

export interface CardProps {
  item: OpsWorkItem; selectedWorkId?: string
  onInspect: OpsSurfaceHostProps['onInspect']; onOpenConversation: OpsSurfaceHostProps['onOpenConversation']
}
export function whoColor(name?: string | null): string {
  if (!name) return 'var(--text-faint)'
  let h = 0
  for (let i = 0; i < name.length; i++) h = (h * 31 + name.charCodeAt(i)) >>> 0
  return `var(--who-${(h % 6) + 1})`
}
export function fmtDur(seconds?: number | null): string {
  if (seconds == null || !Number.isFinite(seconds)) return '—'
  const s = Math.max(0, Math.round(seconds)), m = Math.floor(s / 60), h = Math.floor(m / 60)
  if (s < 60) return `${s}s`
  if (m < 60) return s % 60 ? `${m}m ${s % 60}s` : `${m}m`
  if (h < 48) return m % 60 ? `${h}h ${m % 60}m` : `${h}h`
  return h % 24 ? `${Math.floor(h / 24)}d ${h % 24}h` : `${Math.floor(h / 24)}d`
}
export function stateTagClass(item: OpsWorkItem): string {
  if (item.objective_met === true || item.stage === 'deployed') return 'st-ok'
  return ({ active_execution: 'st-active', dependency_waiting: 'st-dep', review_waiting: 'st-review', owner_intervention: 'st-owner', infra_blocker: 'st-blocker' } as Record<string, string>)[item.wait_category] ?? ''
}
export const conversationName = (item: OpsWorkItem) => String(item.origin?.conversation_name || item.origin?.name || '')
export function inspectKey(e: KeyboardEvent, inspect: () => void) {
  if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); inspect() }
}
export default function Card({ item, selectedWorkId, onInspect, onOpenConversation }: CardProps) {
  const liveJob = item.matched_jobs?.find((j) => j.job_state === 'running')
  const convId = item.origin?.conversation, convName = conversationName(item)
  const wait = item.wait_category === 'owner_intervention' ? ['w-owner', item.waiting_for || 'Awaiting owner']
    : item.wait_category === 'infra_blocker' ? ['w-blocker', item.waiting_for || 'Blocked']
    : item.wait_category === 'dependency_waiting' ? ['w-live', item.waiting_for || 'Waiting on dependency'] : null
  const inspect = () => onInspect(item.expectation)
  return <article className={`q-card${selectedWorkId === item.expectation ? ' selected' : ''}${item.is_stale_work ? ' is-stale' : ''}`} data-inspect={item.expectation} role="button" tabIndex={0} aria-label={`Inspect ${item.title}`} onClick={inspect} onKeyDown={(e) => inspectKey(e, inspect)}>
    <div className="q-card-title" title={item.title}>{item.title}</div>
    <div className="q-card-meta"><span className="q-owner"><span className="q-who-dot" style={{ background: whoColor(item.owner) }} />{item.owner ? `@${item.owner}` : 'Unassigned'}</span><span className={`q-state-tag ${stateTagClass(item)}`}>{item.wait_category === 'completed_ended' && item.objective_met === true ? 'Objective met' : item.wait_label || item.stage || '—'}</span></div>
    {liveJob ? <div className="q-card-wait w-live"><span className="q-pulse" /> Running on <strong>{String(liveJob.node_label || liveJob.node || 'Unknown node')}</strong></div> : wait && <div className={`q-card-wait ${wait[0]}`} title={wait[1]}>{wait[1].slice(0, 110)}</div>}
    {/* AN OPEN DECISION ON WORK THAT IS STILL RUNNING (owner feedback 2026-12-07): the
        card stays where its execution puts it and says the decision is waiting */}
    {!!item.decisions_open && item.wait_category !== 'owner_intervention' && <div className="q-card-wait w-owner q-card-decision" data-card-decision>{item.decisions_open} open decision{item.decisions_open === 1 ? '' : 's'} for you</div>}
    <div className="q-card-foot">{convId ? <button type="button" className="q-card-conv" title={`Open originating Conversation '${convName}' beside this board`} onClick={(e) => { e.stopPropagation(); onOpenConversation(convId, undefined, true) }}>{convName.slice(0, 26) || 'Conversation'}</button> : <span className="q-card-conv" title={convName}>{convName.slice(0, 26)}</span>}<span className="q-ops-mono" title={item.state_duration ? `Basis: ${item.state_duration.basis ?? 'Not recorded'}` : undefined}>{fmtDur(item.state_duration?.seconds)}{item.is_stale_work ? ' · stale' : ''}</span></div>
  </article>
}
