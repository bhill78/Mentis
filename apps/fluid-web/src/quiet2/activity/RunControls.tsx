/* A LIVE RUN'S CONTROLS, IN QUIET CHAT:
 * - Activity: the run's live feed (`GET /api/runs/<run>/feed`, Fluid's `useRunFeed`).
 * - Stop: `POST /api/runs/<run>/stop` (Fluid's `stopRun`): asks MARS to end this run's session. */

import { useContext, useState } from 'react'
import { ago } from '../../api'
import { endedWords, rereadRunFeed, stopRun, useRunFeed, waitingPermissions, type FeedEntry, type FeedState } from '../../fluid/runs/feed'
import { RefWordsContext, type RefWords } from '../../experimental/refWords'
import { callState, feedTree, launchOnly, nativeWorkerLimit, recordedEntries, usageLines, workerLine, type FeedNode, type Recorded, type RunEnd } from './hierarchy'
import { READ_ONLY } from '../live'
import { repairText } from '../text'

type Open = null | 'activity' | 'stop'

type ControlsProps = { run: string; who: string; ended?: boolean; runtime?: string | null; referenceWords?: RefWords }

/** The existing guarded opener stays with the host/navigation owner. */
export default function RunControls(props: ControlsProps) {
  const inherited = useContext(RefWordsContext)
  return <RefWordsContext.Provider value={props.referenceWords ?? inherited}><Controls {...props} /></RefWordsContext.Provider>
}

function Controls({ run, who, ended, runtime }: ControlsProps) {
  const [open, setOpen] = useState<Open>(null)
  /* AN ENDED RUN keeps what can still be read of it: its activity, with its
     native workers and what it used. Permission and Stop are a live run's. */
  if (ended) return (
    <div className="q2-runctl" aria-label={`What ${who}'s run did`}>
      <div className="q2-runctl-bar" role="group">
        <button type="button" aria-expanded={open === 'activity'} onClick={() => setOpen(open === 'activity' ? null : 'activity')}>Activity</button>
      </div>
      {open === 'activity' && <Activity run={run} runtime={runtime} />}
    </div>
  )
  const toggle = (o: Open) => setOpen((was) => (was === o ? null : o))
  return (
    <div className="q2-runctl" aria-label={`Controls for ${who}'s run`}>
      <div className="q2-runctl-bar" role="group">
        <button type="button" aria-expanded={open === 'activity'} onClick={() => toggle('activity')}>Activity</button>
        {!READ_ONLY && <button type="button" className="q2-runctl-stop" aria-expanded={open === 'stop'} onClick={() => toggle('stop')}>Stop</button>}
      </div>
      {open === 'activity' && <Activity run={run} runtime={runtime} />}
      {open === 'stop' && <Stop run={run} who={who} onDone={() => {}} onCancel={() => setOpen(null)} />}
    </div>
  )
}

const LAST = 8

function entryWords(e: FeedEntry, end: RunEnd = { ended: false, cancelled: false }): string | null {
  if (e.kind === 'tool') return `${callState(e.status, end, e.open_at_end)} · ${repairText(e.title ?? e.tool_kind ?? 'a tool call')}`
  if (e.kind === 'message' && e.text) return repairText(e.text).slice(-240)
  if (e.kind === 'permission') return `asked: ${repairText(e.title ?? 'a permission')}${e.outcome ? ` · ${e.outcome}` : ''}`
  if (e.kind === 'plan' && e.entries?.length) return `plan: ${e.entries.filter((p) => p.status !== 'completed').length} open of ${e.entries.length}`
  return null
}

/** How many of a native worker's own calls are listed when it is opened. */
const CHILDREN = 12

/** A NATIVE WORKER (a Claude sub-agent) in the run's feed: one line, closed by
 *  default once it has ended, opening to its own tool calls, the permissions
 *  it asked for and what it handed back. It is a tool call of this run. */
function WorkerItem({ node, end }: { node: FeedNode; end: RunEnd }) {
  const e = node.entry
  const state = callState(e.status, end, e.open_at_end)
  const live = (state === 'running' || state === 'pending') && !launchOnly(e.worker)
  const [open, setOpen] = useState<boolean | null>(null)
  const shown = open ?? live
  const kids = node.children
  const result = typeof e.raw_output === 'string' ? e.raw_output : e.raw_output != null ? JSON.stringify(e.raw_output) : null
  return (
    <li className="q2-runctl-worker" data-state={launchOnly(e.worker) ? 'launched' : state}>
      <button type="button" className="q2-runctl-worker-head" aria-expanded={shown} onClick={() => setOpen(!shown)}>
        <span className="q2-runctl-caret" aria-hidden="true">{shown ? '▾' : '▸'}</span>
        {workerLine(e.title ? repairText(e.title) : null, e.worker ?? {}, state, kids.filter((k) => k.entry.kind === 'tool').length)}
      </button>
      {shown && (
        <ol className="q2-runctl-feed q2-runctl-nested">
          {kids.length > CHILDREN && <li className="q2-runctl-note">{kids.length - CHILDREN} earlier not shown</li>}
          {kids.slice(-CHILDREN).map((k) => <FeedItem key={k.entry.id} node={k} end={end} />)}
          {!kids.length && <li className="q2-runctl-note">{e.worker?.event ? 'This runtime does not expose its tool calls.' : live ? 'No tool call of its own reported yet.' : 'It reported no tool call of its own.'}</li>}
          {result && !live && <li className="q2-runctl-result">Handed back: {repairText(result).slice(0, 600)}</li>}
        </ol>
      )}
    </li>
  )
}

function FeedItem({ node, end }: { node: FeedNode; end: RunEnd }) {
  const e = node.entry
  if (e.kind === 'tool' && e.worker) return <WorkerItem node={node} end={end} />
  const words = entryWords(e, end)
  if (!words) return null
  return <li className={'q2-runctl-' + e.kind}>{words}{node.orphan ? ' · of a native sub-agent no longer listed' : ''}</li>
}

function Activity({ run, runtime }: { run: string; runtime?: string | null }) {
  const state = useRunFeed(run)
  const [reading, setReading] = useState(false)
  const reread = async () => {
    if (reading) return
    setReading(true)
    try { await rereadRunFeed(run) } finally { setReading(false) }
  }
  return <ActivityContent state={state} runtime={runtime} reread={reread} reading={reading} />
}

/** Render the same read contract in Activity and in isolated fixture checks. */
export function ActivityContent({ state: { feed, entries: held, error }, runtime, reread, reading = false }: {
  state: FeedState; runtime?: string | null; reread: () => void; reading?: boolean
}) {
  const recorded = feed?.recorded ? (feed.recorded as Recorded) : null
  /* Residency chooses the summary, never durable availability (review N-A3). */
  const entries = feed?.held_here ? held : recorded ? recordedEntries(recorded) : held
  const end: RunEnd = { ended: !!feed?.ended_at || !!recorded, cancelled: !!feed?.stop || feed?.outcome?.stop_reason === 'cancelled' || recorded?.stop_reason === 'cancelled' }
  const tree = feedTree(entries).filter((n) => (n.entry.kind === 'tool' && n.entry.worker) || entryWords(n.entry, end))
  const workers = tree.filter((n) => n.entry.kind === 'tool' && n.entry.worker)
  /* every native worker stays listed; of the run's own entries, the latest */
  const own = tree.filter((n) => !(n.entry.kind === 'tool' && n.entry.worker)).slice(-LAST)
  const shown = tree.filter((n) => workers.includes(n) || own.includes(n))
  const waiting = waitingPermissions(feed)
  const ended = endedWords(feed)
  const used = usageLines(entries)
  /* what this runtime does not expose of its native workers, said once */
  const limit = nativeWorkerLimit(runtime)
  return (
    <div className="q2-runctl-pane">
      {!feed && !error && <p className="q2-runctl-note" role="status">Reading what it is doing…</p>}
      {error && <p className="q2-runctl-note" role="alert">Could not read its activity: {error}</p>}
      {feed && !feed.held_here && !recorded && <p className="q2-runctl-note">{feed.note ?? 'This server does not hold that run, so its live activity is not here.'}</p>}
      {recorded && !feed?.held_here && <p className="q2-runctl-note">From the run's recorded end: this server no longer holds its live activity.</p>}
      {feed?.held_here && shown.length > 0 && <p className="q2-runctl-note">Live activity summary · latest items, text clipped.</p>}
      {feed && !error && !recorded && !!feed.ended_at && <p className="q2-runctl-note" role="status">Retained output is not available yet. The recorded end may still be publishing; reread to check.</p>}
      {feed && (!feed.held_here || !!feed.ended_at || !!recorded || !!error) && <button type="button" disabled={reading} onClick={reread}>{reading ? 'Reading retained output…' : 'Reread recorded end'}</button>}
      {feed?.activity && !end.ended && <p className="q2-runctl-now">Now: {repairText(feed.activity)}{feed.activity_at ? ` · ${ago(feed.activity_at)}` : ''}</p>}
      {waiting.map((p) => <p key={p.form} className="q2-runctl-note">Waiting for you: {repairText(p.summary ?? p.title ?? 'a permission')}</p>)}
      {shown.length > 0 && (
        <ol className="q2-runctl-feed">
          {shown.map((n) => <FeedItem key={n.entry.id} node={n} end={end} />)}
        </ol>
      )}
      {feed && (feed.held_here || recorded) && limit && (shown.length > 0 || end.ended) && <p className="q2-runctl-note q2-runctl-limit">{limit}</p>}
      {used.map((line) => <p key={line} className="q2-runctl-note q2-runctl-usage">{line}</p>)}
      {feed && feed.held_here && !end.ended && !shown.length && !feed.activity && <p className="q2-runctl-note">Nothing reported yet.</p>}
      {ended && <p className="q2-runctl-note">{ended}</p>}
      {recorded && <RetainedOutput recorded={recorded} />}
    </div>
  )
}

/** Collector characters are displayed verbatim, outside the clipped summary. */
export function RetainedOutput({ recorded: r }: { recorded: Recorded }) {
  const host = useContext(RefWordsContext)
  const artifacts = [...new Set(r.returned_artifacts ?? [])]
  const reference = (id: string, words: string) => host?.open?.(id, words)
    ?? <span>{words}: {id} · Opening is unavailable here.</span>
  const verbatim = { whiteSpace: 'pre-wrap' as const, overflowWrap: 'anywhere' as const, maxWidth: '100%', userSelect: 'text' as const }
  return <section aria-label="Recorded end" style={{ minWidth: 0, overflowWrap: 'anywhere' }}>
    <p>Recorded session end: {(r.terminal ?? r.stop_reason ?? r.act ?? 'status unavailable').replace(/_/g, ' ')}</p>
    {r.reply_turn && <p>{reference(r.reply_turn, 'Open the answer')}</p>}
    {artifacts.map((id, i) => <p key={id}>{reference(id, artifacts.length > 1 ? `Open returned artifact ${i + 1}` : 'Open returned artifact')}</p>)}
    {r.error && <p style={verbatim}>Failure: {r.error}</p>}
    <details>
      <summary>Retained collector output and full details</summary>
      <p>Collector output, as collected; upstream message boundaries and native tool transcripts are not available here.</p>
      {typeof r.collected_text === 'string'
        ? r.collected_text === '' ? <p>The collector recorded empty text.</p> : <pre style={verbatim}>{r.collected_text}</pre>
        : <p>Collector text was not recorded for this run.</p>}
      {r.because && <p style={verbatim}>End reason: {r.because}</p>}
      {(r.error_kind ?? r.runtime_evidence?.error_kind) && <p style={verbatim}>Failure kind: {r.error_kind ?? r.runtime_evidence?.error_kind}</p>}
      {r.runtime_evidence?.stop_reason && <p style={verbatim}>Runtime stop reason: {r.runtime_evidence.stop_reason}</p>}
      {r.outcome_unclaimed?.why && <p style={verbatim}>Answer claim diagnostic: {r.outcome_unclaimed.why}</p>}
      {(r.notes ?? []).map((note, i) => <p key={i} style={verbatim}>{note}</p>)}
    </details>
  </section>
}

function Stop({ run, who, onCancel }: { run: string; who: string; onDone: () => void; onCancel: () => void }) {
  const [state, setState] = useState<'confirm' | 'asking' | 'asked' | 'refused'>('confirm')
  const [why, setWhy] = useState<string | null>(null)
  const go = async () => {
    setState('asking')
    try {
      const got = await stopRun(run, 'stopped from Quiet Chat')
      setState(got.asked ? 'asked' : 'refused')
      setWhy(got.asked ? got.note : got.state.replace(/-/g, ' '))
    } catch (e) {
      setState('refused')
      setWhy(e instanceof Error ? e.message : String(e))
    }
  }
  return (
    <div className="q2-runctl-pane" role="alertdialog" aria-label={`Stop ${who}'s run`}>
      {state === 'confirm' && (
        <>
          <p>Stop this run of {who}? Its session is ended; what it was doing is not marked done, and this cannot be undone.</p>
          <button type="button" className="q2-runctl-stop" onClick={() => void go()}>Stop {who}'s run</button>
          <button type="button" onClick={onCancel}>Keep it running</button>
        </>
      )}
      {state === 'asking' && <p className="q2-runctl-note">Asking MARS to stop it…</p>}
      {state === 'asked' && <p className="q2-runctl-note">Stop asked{why ? `: ${why}` : ''}. Its end is recorded when the session closes.</p>}
      {state === 'refused' && <p className="q2-runctl-note">Not stopped: {why}</p>}
    </div>
  )
}
