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
 *
 * CORRECTION (owner ent-93530d9fbc43 §2). The first candidate opened this as
 * a modal full-screen sheet, which covered the board entirely. It is now the
 * prototype's BOUNDED SLIDE-OVER: the board, its surrounding cards and the
 * reader's position stay in sight and interactive beside it, the board gives
 * up only the strip the panel lies over (inspector.css), and closing puts
 * everything back — the board is never unmounted or re-read, so its board
 * choice, scope filter, selection and column scroll are exactly as they were,
 * and focus goes back to the card that was pressed. Full screen is the
 * reader's own Expand control, or a genuinely narrow display, where
 * `DrawerShell`'s existing 600px rule makes every drawer in the app a sheet.
 * ------------------------------------------------------------------------ */
import { useEffect, useState } from 'react'
import type { Id } from '../api'
import { useWorkDetail } from '../work/api'
import type { TurnLink } from '../work/contract'
import { openWorkOrigin, turnHref } from '../work/navigation'
import { stageParts } from '../work/stage'
import { WorkflowSection } from '../work/WorkflowSection'
import { DrawerShell } from '../work/WorkDrawer'
import type { InspectHandler } from './api'
import { laterFindings, missingNotes, openDecisions, presentationOf, runtimeLines, timingOf } from './inspector-logic'
import './inspector.css'

/** What one board card asked to inspect: the open seam a host owns. */
export interface InspectorState {
  expectation: Id | null
  origin: TurnLink | null
}

/** THE CARD THAT OPENED IT. Read where it is certainly still true — inside
 *  the board's own press handler, before anything has been rendered or
 *  focused — so closing can put focus back on that card and the reader is
 *  where they were on the board, not at the top of the page (owner
 *  ent-93530d9fbc43 §2: closing restores the position and the selection).
 *  Module-level for the same reason `DrawerShell`'s one-drawer state is:
 *  there is one inspector in the app, and the shared mount hands the
 *  Inspector state, not refs. A host that names its own return target still
 *  wins (`returnFocus`). */
const opener: { current: HTMLElement | null } = { current: null }

/** The mark on <html> that says the board is giving up the strip the bounded
 *  slide-over lies over; inspector.css owns what it does. */
const BESIDE = 'ops-insp-beside'

/** WHERE THE BOARD STOOD when the reader opened a card — read in the same
 *  press handler, before anything has taken room from it. A narrower board
 *  is a shorter scroll, and a browser moves a scroll position that no longer
 *  fits, so remembering it here is what lets closing put the reader back
 *  exactly where they were. Moving from one card to the next keeps the first
 *  reading: that is the place the reader left. */
const placed: { current: { el: Element; left: number; top: number }[] } = { current: [] }

/** Drives one Inspector from a board: `open` IS an `InspectHandler`, so a
 *  host can wire `<OpsSurface onInspect={inspector.open} />` directly and
 *  mount `<Inspector {...inspector} viewer={viewer} onClose={inspector.close} />`
 *  beside it — the only seam the shared mount (the integrator's) needs. */
export function useInspector(): InspectorState & { open: InspectHandler; close: () => void } {
  const [state, setState] = useState<InspectorState>({ expectation: null, origin: null })
  return {
    ...state,
    open: (expectation, origin) => {
      if (typeof document !== 'undefined') {
        const pressed = document.activeElement
        opener.current = pressed instanceof HTMLElement ? pressed : null
        if (!document.documentElement.classList.contains(BESIDE)) placed.current = scrollPlaces()
      }
      setState({ expectation, origin })
    },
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
  /** ACCEPTED AND NO LONGER OBEYED (owner ent-93530d9fbc43 §2). The shared
   *  mount passes this, and a blanket full-screen sheet is exactly what the
   *  owner rejected: the bounded slide-over is the desktop behaviour and the
   *  reader's Expand control is the only thing that asks for full screen. It
   *  stays in the contract so the integrator's `Host.tsx` keeps compiling
   *  unchanged; dropping it there is a one-line seam reported to them, and
   *  until they do, passing it changes nothing. */
  sheet?: boolean
  returnFocus?: { current: HTMLElement | null }
}

/** THE CARD INSPECTOR. Renders nothing while nothing is asked to be
 *  inspected; the host decides when that is (a card press, Escape, a board
 *  switch) through `onClose`/`expectation`. */
export default function Inspector({ expectation, origin, viewer, onClose, returnFocus }: InspectorProps) {
  const read = useWorkDetail(expectation, viewer)
  // FULL SCREEN IS ASKED FOR, NEVER ASSUMED: this starts false for every card.
  const [expanded, setExpanded] = useState(false)
  const show = presentationOf(expectation !== null, expanded)
  // Closing puts the choice back too, so the next card opens bounded again.
  useEffect(() => { if (!expectation) setExpanded(false) }, [expectation])
  // While the slide-over is bounded the board gives up the strip it lies
  // over (inspector.css) instead of being covered: the surrounding cards and
  // the reader's position stay visible. Removed again on close, so the board
  // is exactly the width it was.
  //
  // Where the board stood was read at the press (`placed`); taking the room
  // back puts every strip and column there again, so closing restores the
  // reader's position exactly and not approximately.
  useEffect(() => {
    if (!show.insetBoard || typeof document === 'undefined') return
    const html = document.documentElement
    html.classList.add(BESIDE)
    return () => {
      html.classList.remove(BESIDE)
      for (const { el, left, top } of placed.current) {
        void el.scrollWidth // the room is back only once the layout is read again
        el.scrollLeft = left
        el.scrollTop = top
      }
    }
  }, [show.insetBoard])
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
      kicker={<>
        {d?.heading ?? 'CARD INSPECTOR'}
        <button
          type="button"
          className="ops-insp-expand"
          aria-pressed={show.expandPressed}
          title={expanded
            ? 'Put the inspector back beside the board'
            : 'Fill the window with the inspector'}
          onClick={() => setExpanded((v) => !v)}
        >{show.expandLabel}</button>
      </>}
      title={d?.title ?? (d ? 'Work title unknown' : 'Reading the record…')}
      closeLabel="Close card inspector"
      onClose={onClose}
      sheet={show.sheet}
      returnFocus={returnFocus ?? opener}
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

/** Where the shown Ops surface is scrolled, right now: every strip and column
 *  inside it that has somewhere to scroll. Read from the DOM rather than
 *  from board state, because that state is the board's and this must not
 *  reach into it — the position lives in the elements either way. */
function scrollPlaces(): { el: Element; left: number; top: number }[] {
  const body = document.querySelector('.ops-host-body:not([hidden])')
  if (!body) return []
  return [body, ...body.querySelectorAll('*')]
    .filter((el) => el.scrollWidth > el.clientWidth || el.scrollHeight > el.clientHeight)
    .map((el) => ({ el, left: el.scrollLeft, top: el.scrollTop }))
}

function time(iso: string) {
  return new Date(iso).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })
}

export { Inspector }
