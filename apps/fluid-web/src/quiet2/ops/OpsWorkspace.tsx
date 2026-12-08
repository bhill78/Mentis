/** Integrates the completed ports; component owners keep their own surfaces. */
import { useEffect, useMemo, useState } from 'react'
import OpsPlace from './OpsPlace'
import Board from './Board'
import Filters from './Filters'
import Inspector from './Inspector'
import BoardEditor, { ProjectionSettings } from './BoardEditor'
import NeedsYou from './NeedsYou'
import Machines from './Machines'
import Monitor from './Monitor'
import External, { ExternalSummary, externalLaneCount } from './External'
import { OPS_START_LAYOUT, opsConversationLayout, opsOpenSurface, opsSlots, type OpsFilters, type OpsLayout, type OpsPlaceProps, type OpsProjection, type OpsSlot, type OpsSurfaceKey } from './contract'
import { cloneProjection, defaultProjections, readConfiguration, saveConfiguration, withoutProjection, type OpsConfiguration } from './projections'
import { filterWorkItems, type Detail } from './filter'
import { enrichOpsItems, useOpsSource } from './source'
import { useOpsConnections } from './OpsConnections'
import { itemMatchesBoard } from './columns'
import { opsFreshness, readFailureWords } from './notes'
import './notices.css'
import { bringIntoView, cardOf, filtersShowing, locateStep } from './locate'

/* WHAT THE OWNER WAS LOOKING AT IN OPERATIONS, kept for the page's life per
   Brain (owner feedback 2026-12-07): going to a conversation in Quiet and
   coming back finds the same window, filters, selected Work and conversation.
   The layout and boards are kept by the browser already (projections.ts);
   each board's scroll by Board.tsx. Nothing here is written anywhere. */
interface OpsSession { filters: OpsFilters; selected: string | null; conversation?: string }
const sessions = new Map<string, OpsSession>()
const START_FILTERS: OpsFilters = { search: '', participant: '', waitFilter: '', window: '48h', hideLoadHarness: true }

type WorkspaceProps = Pick<OpsPlaceProps, 'brainKey' | 'brand' | 'mode' | 'onMode' | 'onExit' | 'onOpenConversation' | 'onLeaveConversation'> & { onOpenInbox: () => void
  /** Work to locate and inspect, asked for from a Quiet post's Operations mark */
  focusWork?: string; focusAsked?: number; onSelectConversation?: (id: string) => void; conversation: (slot: OpsSlot, conversation?: string) => import('react').ReactNode }
export default function OpsWorkspace(props: WorkspaceProps) {
  const [held] = useState(() => readConfiguration(props.brainKey))
  const [configuration, setConfiguration] = useState<OpsConfiguration>(() => held.value ?? { format: 'mentis-operations', version: 1, boards: defaultProjections(), layout: structuredClone(OPS_START_LAYOUT), connections: [] })
  const [error, setError] = useState(held.error)
  const kept = sessions.get(props.brainKey)
  const [filters, setFilters] = useState<OpsFilters>(() => kept?.filters ?? START_FILTERS)
  const [selected, setSelected] = useState<string | null>(() => props.focusWork ?? kept?.selected ?? null)
  const [conversation, setConversation] = useState<string | undefined>(kept?.conversation)
  useEffect(() => { sessions.set(props.brainKey, { filters, selected, conversation }) }, [props.brainKey, filters, selected, conversation])
  /* A POST'S OPERATIONS MARK, pressed while Operations is already open (its
     conversation pane), locates the Work it names: inspected at once */
  const [locating, setLocating] = useState<{ work: string; boardTried: boolean } | null>(() => props.focusWork ? { work: props.focusWork, boardTried: false } : null)
  useEffect(() => { if (props.focusWork) { setSelected(props.focusWork); setLocating({ work: props.focusWork, boardTried: false }) } }, [props.focusWork, props.focusAsked])
  const [editor, setEditor] = useState<{ projection?: OpsProjection } | null>(null)
  const [details, setDetails] = useState(() => new Map<string, Detail>())
  const source = useOpsSource(filters.window)
  const snapshot = useMemo(() => source.snapshot ? { ...source.snapshot, mentis: { ...source.snapshot.mentis, items: enrichOpsItems(source.snapshot.mentis.items, details) } } : null, [source.snapshot, details])
  const items = filterWorkItems(snapshot?.mentis.items ?? [], filters, undefined, snapshot?.mentis.conversations)
  const boardCounts = snapshot ? Object.fromEntries(configuration.boards.map((b) => [b.id, items.filter((i) => itemMatchesBoard(b, i)).length])) : undefined
  const freshness = opsFreshness(snapshot, source.now, source.paused, source.error)
  const age = source.readAt === null ? null : Math.max(0, Math.round((source.now - source.readAt) / 1000))
  const warnings = snapshot?.meta.warnings ?? []
  const layout = configuration.layout
  const persist = (next: OpsConfiguration) => {
    const error = saveConfiguration(props.brainKey, next)
    if (error) setError(error)
    else { setConfiguration(next); setError(null) }
    return error
  }
  const setLayout = (next: OpsLayout) => { persist({ ...configuration, layout: next }) }
  const connections = useOpsConnections({ connections: configuration.connections, currentName: snapshot?.meta.instance_name ?? 'Current Brain', onSave: (connections) => persist({ ...configuration, connections }), onNavigate: (url) => {
    const go = () => window.location.assign(url)
    if (props.onLeaveConversation) props.onLeaveConversation(go)
    else go()
  } })
  const open = (surface: OpsSurfaceKey, beside = false) => {
    const next = opsOpenSurface(layout, surface, beside)
    const removesConversation = opsSlots(layout).some((s) => (s === 'primary' ? layout.primary : layout.surfaces[s]) === 'conv') && !opsSlots(next).some((s) => (s === 'primary' ? next.primary : next.surfaces[s]) === 'conv')
    if (removesConversation && props.onLeaveConversation) props.onLeaveConversation(() => setLayout(next))
    else setLayout(next)
    props.onMode('workspace')
  }
  const saveBoard = (board: OpsProjection) => {
    const boards = configuration.boards.some((b) => b.id === board.id) ? configuration.boards.map((b) => b.id === board.id ? board : b) : [...configuration.boards, board]
    return persist({ ...configuration, boards, layout: opsOpenSurface(layout, `board:${board.id}`, layout.arr !== 'one' && layout.primary === 'conv') })
  }
  const applied = (value: OpsConfiguration) => { setConfiguration(value); setError(null) }
  /* LOCATE THE WORK A QUIET POST ASKED FOR (locate.ts): widen, unfilter, show a board, scroll */
  useEffect(() => {
    if (!locating || props.mode !== 'workspace') return
    let frame = requestAnimationFrame(() => {
      frame = 0
      const el = cardOf(locating.work)
      const step = locateStep(locating.work, source.snapshot, filters, items, !!el, locating.boardTried)
      if (step === 'wait') return
      if (step === 'window') { setFilters((f) => ({ ...f, window: 'all' })); return }
      if (step === 'filters') { setFilters((f) => filtersShowing(f, source.snapshot?.mentis.items.find((i) => i.expectation === locating.work))); return }
      if (step === 'board') {
        setLocating({ ...locating, boardTried: true })
        open(`board:${configuration.boards.find((b) => b.id === 'board-sdlc-default')?.id ?? configuration.boards[0]?.id ?? 'board-sdlc-default'}`, layout.arr !== 'one' && layout.primary === 'conv')
        return
      }
      if (step === 'scroll' && el) bringIntoView(el, Math.min(440, window.innerWidth * 0.92))
      setLocating(null)
    })
    return () => { if (frame) cancelAnimationFrame(frame) }
  })
  const activeSurfaces = opsSlots(layout).map((s) => s === 'primary' ? layout.primary : layout.surfaces[s])
  const applyConfiguration = (value: OpsConfiguration): Promise<string | null> => new Promise((resolve) => {
    const nextSurfaces = opsSlots(value.layout).map((s) => s === 'primary' ? value.layout.primary : value.layout.surfaces[s])
    const commit = () => resolve(persist(value))
    if (activeSurfaces.includes('conv') && !nextSurfaces.includes('conv') && props.onLeaveConversation) props.onLeaveConversation(commit, () => resolve('Configuration was not applied. Existing layout and drafts were kept.'))
    else commit()
  })
  const openConversation: OpsPlaceProps['onOpenConversation'] = (id, post, beside) => {
    if (post) { props.onOpenConversation(id, post, beside); return }
    const commit = () => {
      setConversation(id)
      setLayout(opsConversationLayout(layout, !!beside))
      if (props.onSelectConversation) props.onSelectConversation(id)
      else props.onMode('workspace')
    }
    if (activeSurfaces.includes('conv') && props.onLeaveConversation) props.onLeaveConversation(commit)
    else commit()
  }
  return <>
    <OpsPlace {...props} layout={layout} onLayout={setLayout} snapshot={snapshot} filters={filters} onFilters={setFilters}
      onOpenConversation={openConversation} conversation={(slot) => props.conversation(slot, props.onSelectConversation ? undefined : conversation)}
      freshness={freshness} boardCounts={boardCounts}
      notice={<>
        {error && <p className="q-ops-warning" role="alert">{error}</p>}
        {/* A failed read keeps the last snapshot and says how old it is, never shown as current. */}
        {source.error && <p className="q-ops-warning" role="alert" data-ops-read-failed>{readFailureWords(source.error, !!snapshot, age)}</p>}
        {source.guardReason && <p className="q-ops-warning q-ops-paused" role="status" data-ops-auto-paused>Auto-refresh paused: {source.guardReason} <button type="button" className="q-btn q-btn-sm" onClick={source.onPause}>Resume</button></p>}
        {warnings.length > 0 && <p className="q-ops-notes" role="note" data-ops-warnings>Read API notes: {warnings.join(' | ')}</p>}
      </>}
      projections={configuration.boards} onNewProjection={() => setEditor({})}
      instanceControls={connections.controls} instanceSettings={connections.settings}
      surfaceOwnsHeader={(s) => s.startsWith('board:') || s === 'surface:machines' || s === 'surface:needs_you' || s === 'surface:external'}
      onInspect={setSelected} onRefresh={source.refresh} paused={source.paused} onPause={source.onPause}
      filterStrip={<Filters snapshot={snapshot} filters={filters} onFilters={setFilters} countdown={source.countdown} paused={source.paused} activeSurfaces={activeSurfaces} onOpenSurface={open} externalLanes={externalLaneCount(snapshot?.external)} />}
      refreshSettings={<><label>Auto-refresh <select className="q-select" aria-label="Auto-refresh interval" value={source.refreshSec} onChange={(e) => source.onRefreshSec(Number(e.target.value))}>{[0, 15, 30, 60, 120].map((s) => <option key={s} value={s}>{s === 0 ? 'Off' : `${s}s`}</option>)}</select></label><p className="q2-set-note">{source.paused ? 'Paused.' : source.countdown}</p></>}
      settings={<ProjectionSettings brainKey={props.brainKey} onApplied={applied} onApply={applyConfiguration} />}
      onEditProjection={(id) => setEditor({ projection: configuration.boards.find((b) => b.id === id) })}
      monitor={<Monitor snapshot={snapshot} onInspect={setSelected} onBack={() => props.onMode('workspace')} onOpenConversation={openConversation} paused={source.paused} onPause={source.onPause} onRefresh={source.refresh} nextRefreshAt={source.nextRefreshAt} shortcutsBlocked={!!selected || !!editor || connections.editing} externalActivity={<ExternalSummary external={snapshot?.external} />} />}
      inspector={<><Inspector expectation={selected} snapshot={snapshot} projections={configuration.boards} onClose={() => setSelected(null)} onOpenConversation={openConversation} onOpenProjection={(id) => open(`board:${id}`)} monitor={props.mode === 'monitor'} onDetail={(id, detail) => setDetails((previous) => new Map(previous).set(id, detail))} onGo={(c, post) => props.onOpenConversation(c, post)} onOpenInbox={props.onOpenInbox} />{editor && <BoardEditor snapshot={snapshot} projection={editor.projection} canDelete={configuration.boards.length > 1} onClose={() => setEditor(null)} onSave={saveBoard} onDelete={(id) => persist(withoutProjection(configuration, id))} />}</>}
      renderSurface={(host) => host.surface.startsWith('board:') ? <Board {...host} items={items} selectedWorkId={selected ?? undefined} onEdit={(id) => setEditor({ projection: configuration.boards.find((b) => b.id === id) })} onClone={(id) => {
        const original = configuration.boards.find((b) => b.id === id)
        if (!original) return
        const board = cloneProjection(original)
        persist({ ...configuration, boards: [...configuration.boards, board], layout: opsOpenSurface(layout, `board:${board.id}`, true) })
      }} /> : host.surface === 'surface:needs_you' ? <NeedsYou {...host} onOpenInbox={props.onOpenInbox} /> : host.surface === 'surface:machines' ? <Machines {...host} /> : host.surface === 'surface:external' ? <External {...host} external={snapshot?.external} /> : <div className="q-ops-empty">Unknown Operations surface.</div>} />
  </>
}
