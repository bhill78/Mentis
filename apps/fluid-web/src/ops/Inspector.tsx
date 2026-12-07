/* ------------------------------------------------------------------------ *
 * WORK CARD INSPECTOR (Part B). The Ops board's card detail, opened by a
 * board's `onInspect` (`ops/api.ts`'s `InspectHandler`). READ-ONLY: draws
 * the SAME `/api/work/<id>` detail the Work drawer reads
 * (`work/api.ts`'s `useWorkDetail`), through the same drawer shell
 * (`work/WorkDrawer.tsx`'s `DrawerShell`) so focus, Escape and
 * one-drawer-at-a-time behave exactly as everywhere else Work opens.
 *
 * Nothing here writes Work (`WorkflowSection` is mounted `owner={false}`:
 * read-only history and progress, its change form never renders) or infers
 * a status the record did not give — active/wait timing, runtime/model,
 * lineage and decisions are the server's own words, and anything the
 * record does not support is said as unsupported, not drawn.
 *
 * Reference: the Antigravity prototype's card inspector (app.js:2822) shows
 * status, timing, execution and decision evidence; ported deliberately onto
 * the actual Mentis WorkDetail contract, not copied from it — fields the
 * prototype showed that this contract does not carry (e.g. per-model token
 * counts) are not fabricated here. The prototype itself is untouched.
 * ------------------------------------------------------------------------ */
import { useState } from 'react'
import type { Id } from '../api'
import { useWorkDetail } from '../work/api'
import type { TurnLink } from '../work/contract'
import { openWorkOrigin, turnHref } from '../work/navigation'
import { stageParts } from '../work/stage'
import { WorkflowSection } from '../work/WorkflowSection'
import { DrawerShell } from '../work/WorkDrawer'
import type { InspectHandler } from './api'
import { laterFindings, missingNotes, openDecisions, runtimeLines, timingOf } from './inspector-logic'
import './inspector.css'

/** What one board card asked to inspect: the open seam a host owns. */
export interface InspectorState {
  expectation: Id | null
  origin: TurnLink | null
}

/** Drives one Inspector from a board: `open` IS an `InspectHandler`, so a
 *  host can wire `<OpsSurface onInspect={inspector.open} />` directly and
 *  mount `<Inspector {...inspector} viewer={viewer} onClose={inspector.close} />`
 *  beside it — the only seam the shared mount (the integrator's) needs. */
export function useInspector(): InspectorState & { open: InspectHandler; close: () => void } {
  const [state, setState] = useState<InspectorState>({ expectation: null, origin: null })
  return {
    ...state,
    open: (expectation, origin) => setState({ expectation, origin }),
    close: () => setState({ expectation: null, origin: null }),
  }
}

export interface InspectorProps {
  expectation: Id | null
  /** The board's own link for the card, shown while the detail read settles. */
  origin: TurnLink | null
  /** Who is looking; null is nobody, and then no decision is "yours". */
  viewer: Id | null
  onClose: () => void
  sheet?: boolean
  returnFocus?: { current: HTMLElement | null }
}

/** THE CARD INSPECTOR. Renders nothing while nothing is asked to be
 *  inspected; the host decides when that is (a card press, Escape, a board
 *  switch) through `onClose`/`expectation`. */
export default function Inspector({ expectation, origin, viewer, onClose, sheet, returnFocus }: InspectorProps) {
  const read = useWorkDetail(expectation, viewer)
  const d = expectation && read.data?.expectation === expectation ? read.data : null
  if (!expectation) return null

  const link = (o: TurnLink, words: string, view: 'turn' | 'replies' | 'activity' = 'turn') => (
    <a href={turnHref(o)} onClick={(e) => {
      if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return
      e.preventDefault()
      onClose()
      openWorkOrigin(o, view)
    }}>{words}</a>
  )

  const parts = d ? stageParts(d) : null
  const timing = d ? timingOf(d) : null
  const groups = d ? runtimeLines(d.agents_detail) : []
  const decisions = d ? openDecisions(d.decisions) : []
  const later = d ? laterFindings(d) : []
  const missing = d ? missingNotes(d) : []
  const displayOrigin = d?.origin ?? origin

  return (
    <DrawerShell
      kicker={d?.heading ?? 'CARD INSPECTOR'}
      title={d?.title ?? (d ? 'Work title unknown' : 'Reading the record…')}
      closeLabel="Close card inspector"
      onClose={onClose}
      sheet={sheet}
      returnFocus={returnFocus}
      showing={expectation}
    >
      {displayOrigin && (
        <div className="ops-insp-meta">
          {displayOrigin.conversation_name ?? 'Conversation unknown'}
          {' · from Turn '}
          {link(displayOrigin, displayOrigin.number === null ? 'number unknown' : `#${displayOrigin.number}`)}
          {d?.started_at && <> · started {time(d.started_at)}</>}
        </div>
      )}
      {read.error && (
        <p role="alert" className="ops-insp-note fail">
          Details unavailable: {read.error}{' '}
          <button className="work-link" onClick={read.reload}>Try again</button>
        </p>
      )}
      {!d && !read.error && <p className="work-muted">Reading the record…</p>}
      {d && <>
        <section className="ops-insp-status" aria-label="Status">
          <span className="ops-insp-status-word">{parts ? parts.word : d.status_words}</span>
          {parts?.detail ? <span className="ops-insp-status-detail"> · {parts.detail}</span> : null}
          <span className="ops-insp-group">{d.group.replace('_', ' ')}</span>
          {d.objective_met !== null ? (
            <span className="ops-insp-met">{d.objective_met ? 'Objective met' : 'Objective not met'}</span>
          ) : null}
        </section>

        {timing && (
          <p className={`ops-insp-timing${timing.tone ? ` tone-${timing.tone}` : ''}`} title={timing.hint}>
            {timing.label}
            {timing.ago
              ? <span className="work-muted"> · last activity {timing.ago} ago</span>
              : <span className="work-muted"> · timing not reported</span>}
          </p>
        )}

        <dl className="work-kv">
          <dt>Completes when</dt><dd>{d.completes_when ?? 'Unknown'}</dd>
          <dt>Executions</dt><dd>{d.executions_words}</dd>
        </dl>

        <h3 className="work-section-title">Runtime</h3>
        {groups.length === 0 && <p className="work-muted">No agent details recorded.</p>}
        {groups.map((g) => (
          <section className="work-agent" key={g.agent}>
            <div className="work-agent-heading"><strong>{g.agent}</strong><span>{g.stateWords}</span></div>
            {g.executions.map((e) => (
              <div className="work-execution ops-insp-runtime-row" key={e.key}>
                <span>{e.task ?? 'Task unknown'}{e.summary ? ` — ${e.summary}` : ''}</span>
                <span className="ops-insp-runtime">{e.runtime ?? 'runtime not reported'}</span>
                <span className="work-execution-state">
                  {e.state.replaceAll('_', ' ')}
                  {e.exitCode !== null && e.exitCode !== 0 ? ` · exit ${e.exitCode}` : ''}
                </span>
              </div>
            ))}
          </section>
        ))}

        <WorkflowSection view={d.workflow} expectation={expectation} owner={false} onChanged={read.reload} />

        <h3 className="work-section-title">Decisions</h3>
        {decisions.length === 0 && <p className="work-muted">No open decisions.</p>}
        {decisions.map((decision) => (
          <section className={`work-decision${viewer && decision.owed_by === viewer ? ' for-you' : ''}`} key={decision.expectation}>
            <h4>{viewer && decision.owed_by === viewer ? 'Your decision' : `Decision · ${decision.owed_by_alias ?? 'owner unknown'}`}</h4>
            <p>{decision.question ?? 'Question unknown'}</p>
            {decision.options.length > 0 && <p className="work-muted">Options: {decision.options.join(' · ')}</p>}
            {decision.origin
              ? <div className="work-decision-actions">{link(decision.origin, 'Open the question ›')}</div>
              : <p className="work-muted">Question Turn unknown</p>}
          </section>
        ))}

        {later.length > 0 && (
          <>
            <h3 className="work-section-title">Later findings</h3>
            <ul className="ops-insp-later">
              {later.map((f) => (
                <li key={f.id}>{f.id}{f.kind ? ` · ${f.kind}` : ''}{f.at ? ` · ${time(f.at)}` : ''}</li>
              ))}
            </ul>
          </>
        )}

        <h3 className="work-section-title">Outcome so far</h3>
        <p className="work-outcome">{d.outcome ?? 'No outcome recorded yet.'}</p>

        {missing.length > 0 && (
          <>
            <h3 className="work-section-title">Missing information</h3>
            <ul className="ops-insp-missing">
              {missing.map((note, i) => <li key={i}>{note}</li>)}
            </ul>
          </>
        )}

        <nav className="ops-insp-links" aria-label="Card links">
          {link(d.origin, `Open Turn${d.origin.number === null ? '' : ` #${d.origin.number}`} ›`)}
          {link(d.origin, `Reply chain${d.replies === null ? ' (unknown)' : ` (${d.replies})`} ›`, 'replies')}
          {link(d.origin, 'Full activity ›', 'activity')}
        </nav>
      </>}
    </DrawerShell>
  )
}

function time(iso: string) {
  return new Date(iso).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })
}

export { Inspector }
