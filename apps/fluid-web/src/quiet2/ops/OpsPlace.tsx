/** Full viewport host ported from Antigravity's shell. Content parts plug into
 * contract.ts; no prototype server, remote fetch, or fabricated snapshot here. */
import { Fragment, useEffect, useRef, useState, type PointerEvent } from 'react'
import { OperationsGlyph } from '../../surfaces/PlaceIcons'
import { readOpsLayout, saveOpsLayout } from '../prefs'
import { attentionConversations, markerWidth, railConversations, withAttentionConversations } from './rail'
import OpsSettings from './OpsSettings'
import { useOpsLook } from './opsLook'
import './workspace.css'
import { OPS_PANE_MIN, opsCloseSlot, opsOpenSurface, opsPreset, opsSlots, type OpsFilters, type OpsLayout, type OpsPlaceProps, type OpsPreset, type OpsSlot, type OpsSurfaceKey } from './contract'

const presets: [OpsPreset, string][] = [['full_kanban', 'Full Kanban'], ['kanban_conv', 'Kanban + Conv'], ['conv_list', 'Conv + Ops List'], ['three_col', '3-Column']]
const names: Record<string, string> = { conv: 'Conversation', 'board:board-sdlc-default': 'Software Delivery', 'surface:needs_you': 'Needs You Hygiene', 'surface:machines': 'Machines & Runtimes', 'surface:external': 'External Coordinator' }
const emptyFilters: OpsFilters = { search: '', participant: '', waitFilter: '', window: '48h', hideLoadHarness: true }

export default function OpsPlace(props: OpsPlaceProps) {
  const { brainKey, brand, snapshot = null, mode, onMode, onExit } = props
  const [held] = useState(() => readOpsLayout(brainKey))
  const [localLayout, setLayout] = useState(held.layout)
  const layout = props.layout ?? localLayout
  const [error, setError] = useState(held.error)
  const [settings, setSettings] = useState(false)
  const [popover, setPopover] = useState<'left' | 'right' | null>(null)
  /* THE PILL'S LAUNCHER (Quiet's convention, GlobalDock): the contextual
     controls always, Settings revealed by ⋯ */
  const [expanded, setExpanded] = useState(false)
  const look = useOpsLook()
  const [about, setAbout] = useState(false)
  const settingsOpener = useRef<HTMLElement | null>(null)
  const settingsPanel = useRef<HTMLDivElement>(null)
  /* ABOUT THIS DATA takes focus when opened and gives it back to ⓘ when closed (review F3) */
  const aboutPanel = useRef<HTMLElement>(null)
  const aboutBtn = useRef<HTMLButtonElement>(null)
  const closeAbout = () => { setAbout(false); aboutBtn.current?.focus() }
  const leave = useRef<ReturnType<typeof setTimeout> | null>(null)
  const row = useRef<HTMLDivElement>(null)
  const root = useRef<HTMLElement>(null)
  const dragCleanup = useRef<(() => void) | null>(null)
  const filters = props.filters ?? emptyFilters
  const slots = opsSlots(layout)
  const key = `${layout.arr}:${layout.side}:${layout.recededSlot === 'primary' ? 1 : layout.recededSlot === 's1' ? 2 : layout.recededSlot === 's2' ? 3 : 0}`
  const widths = layout.paneSizes[key]?.length === slots.length ? layout.paneSizes[key] : slots.length === 1 ? [100] : slots.length === 2 ? [55, 45] : [38, 32, 30]
  const content = (s: OpsSlot) => s === 'primary' ? layout.primary : layout.surfaces[s]
  const title = (s: OpsSurfaceKey) => props.projections?.find((b) => s === `board:${b.id}`)?.name ?? names[s] ?? 'Operations Board'
  const update = (v: OpsLayout) => {
    const commit = () => {
      if (props.layout) props.onLayout?.(v)
      else { setLayout(v); const e = saveOpsLayout(brainKey, v); if (e) setError(e) }
    }
    const hasConv = (l: OpsLayout) => opsSlots(l).some((s) => (s === 'primary' ? l.primary : l.surfaces[s]) === 'conv')
    if (hasConv(layout) && !hasConv(v) && props.onLeaveConversation) props.onLeaveConversation(commit)
    else commit()
  }
  const open = (surface: OpsSurfaceKey, beside = false) => {
    setPopover(null)
    // Already shown: bring that pane forward instead of opening a duplicate of it (D-8).
    if (opsSlots(layout).some((s) => (s === 'primary' ? layout.primary : layout.surfaces[s]) === surface)) {
      const pane = root.current?.querySelector<HTMLElement>(`.q-pane[data-surface-key="${CSS.escape(surface)}"]`)
      if (pane) { pane.scrollIntoView?.({ block: 'nearest', inline: 'nearest' }); pane.classList.remove('q-pane-focus'); void pane.offsetWidth; pane.classList.add('q-pane-focus'); pane.querySelector<HTMLElement>('button, [tabindex="0"]')?.focus() }
      return
    }
    update(opsOpenSurface(layout, surface, beside))
  }
  const close = (slot: OpsSlot) => {
    update(opsCloseSlot(layout, slot))
  }
  const resize = (i: number, dx: number, base = widths) => {
    const total = row.current?.clientWidth ?? 0
    if (!total) return
    const next = [...base], pair = next[i] + next[i + 1]
    const min = Math.min(OPS_PANE_MIN, total / slots.length) / total * 100
    next[i] = Math.max(min, Math.min(pair - min, next[i] + dx / total * 100))
    next[i + 1] = pair - next[i]
    update({ ...layout, paneSizes: { ...layout.paneSizes, [key]: next } })
  }
  const drag = (i: number, e: PointerEvent<HTMLDivElement>) => {
    e.preventDefault(); dragCleanup.current?.()
    const start = e.clientX, base = [...widths], el = e.currentTarget
    el.setPointerCapture(e.pointerId); el.classList.add('dragging')
    const move = (ev: globalThis.PointerEvent) => resize(i, ev.clientX - start, base)
    const end = () => { el.classList.remove('dragging'); el.removeEventListener('pointermove', move); el.removeEventListener('pointerup', end); el.removeEventListener('pointercancel', end); dragCleanup.current = null }
    el.addEventListener('pointermove', move); el.addEventListener('pointerup', end); el.addEventListener('pointercancel', end)
    dragCleanup.current = end
  }
  const hover = (side: 'left' | 'right') => { if (leave.current) clearTimeout(leave.current); setPopover(side) }
  const away = () => { leave.current = setTimeout(() => setPopover(null), 160) }
  useEffect(() => { root.current?.focus() }, [])
  useEffect(() => () => { if (leave.current) clearTimeout(leave.current); dragCleanup.current?.() }, [])
  useEffect(() => {
    const handle = (e: KeyboardEvent) => {
      if (e.defaultPrevented || (e.target as HTMLElement)?.closest('input,textarea,select,[contenteditable="true"],[role="dialog"],[role="menu"]')) return
      if (e.key === 'Escape' && settings) { setSettings(false); return }
      if (e.key === 'Escape' && popover) { setPopover(null); return }
      if (e.key.toLowerCase() === 'm' && props.monitor) { e.preventDefault(); onMode(mode === 'monitor' ? 'workspace' : 'monitor') }
      if (e.key === 'Escape' && mode === 'monitor') onMode('workspace')
    }
    root.current?.addEventListener('keydown', handle)
    const el = root.current
    return () => el?.removeEventListener('keydown', handle)
  }, [settings, popover, mode, props.monitor, onMode])
  const openSettings = (from: HTMLElement | null) => { settingsOpener.current = from; setSettings((s) => !s) }
  const closeSettings = () => { setSettings(false); if (settingsOpener.current?.isConnected) settingsOpener.current.focus() }
  useEffect(() => { if (settings) settingsPanel.current?.focus() }, [settings])
  useEffect(() => { if (about) aboutPanel.current?.focus() }, [about])
  const receded = layout.arr !== 'one' ? layout.recededSlot : null
  const edge = receded && ((receded === 'primary') === (layout.side === 'left') ? 'left' : 'right')
  const boards = props.projections?.length ? props.projections : [{ id: 'board-sdlc-default', name: 'Software Delivery' }]
  const conversations = railConversations(withAttentionConversations(snapshot?.mentis.conversations ?? [], snapshot), filters.hideLoadHarness, undefined, attentionConversations(snapshot))
  const openKeys = slots.map(content)
  // The right rail's Boards place reopens the board last shown, not always the default (D12).
  const lastBoard = useRef<`board:${string}`>('board:board-sdlc-default')
  const shownBoard = openKeys.find((k): k is `board:${string}` => k.startsWith('board:'))
  if (shownBoard) lastBoard.current = shownBoard
  const needsYou = snapshot?.mentis.needs_you_hygiene?.bucket_counts.actionable ?? 0
  const rightmost = slots[slots.length - 1]
  const dockLeft = mode === 'workspace' && slots.length > 1 && content(rightmost) === 'conv'
  const active = layout.arr === 'one' ? 'full_kanban' : layout.arr === 'three' ? 'three_col' : layout.paneListViewOverride.s1 ? 'conv_list' : 'kanban_conv'
  return <section className="q-shell" aria-label="Operations" tabIndex={-1} ref={root} data-ops-mode={mode} style={{ ['--q-ops-dim' as string]: `${look.dim}%` }}>
    <header className="q-top">
      <div className="q-top-left">{brand}<span className="q-top-active">/ Operations</span><span className="q-pill">{snapshot?.meta.instance_name ?? 'Loading…'}</span><span className="q-pill q-ops-fresh" data-tone={props.freshness?.tone} role="status">{props.freshness?.label ?? (snapshot ? 'Snapshot' : 'Not connected')}</span>{snapshot?.meta.server?.release && <span className="q-ops-release" title="Release this Mentis server runs">{snapshot.meta.server.release}</span>}<button type="button" ref={aboutBtn} className="q-btn q-ops-about-btn" aria-label="About this data" title="About this data: what the snapshot reports and does not" aria-expanded={about} onClick={() => setAbout(!about)} onKeyDown={(e) => { if (e.key === 'Escape' && about) { e.preventDefault(); e.stopPropagation(); closeAbout() } }}>ⓘ</button></div>
      <div className="q-top-center"><div className="q-seg" role="radiogroup" aria-label="Quiet workspace arrangement">{presets.map(([id, label]) => <button type="button" role="radio" aria-checked={mode === 'workspace' && active === id} data-coex={id} key={id} onClick={() => { update(opsPreset(id, (layout.primary.startsWith('board:') ? layout.primary : layout.surfaces.s1.startsWith('board:') ? layout.surfaces.s1 : 'board:board-sdlc-default') as `board:${string}`)); onMode('workspace') }}>{label}</button>)}</div><button className="q-btn" disabled={!props.monitor} onClick={() => onMode('monitor')}>Monitor</button></div>
      <div className="q-top-right">{props.instanceControls ?? <select className="q-select" aria-label="Switch Mentis instance" disabled><option>This Brain</option></select>}<select className="q-select" aria-label="Work window" value={filters.window} disabled={!props.onFilters} onChange={(e) => props.onFilters?.({ ...filters, window: e.target.value as OpsFilters['window'] })}>{['24h', '48h', '7d', '14d', '30d', 'all'].map((w) => <option key={w}>{w}</option>)}</select><button className="q-btn" disabled={!props.onPause} onClick={props.onPause}>{props.paused ? 'Resume' : 'Pause (R11)'}</button><button className="q-btn" disabled={!props.onRefresh} onClick={props.onRefresh}>Refresh</button><button className="q-btn" aria-expanded={settings} onClick={(e) => openSettings(e.currentTarget)}>Settings ▾</button></div>
    </header>
    {error && <p className="q-ops-warning" role="alert">{error}</p>}
    {props.notice}
    <div className="q-ops-bar">{props.filterStrip ?? <><span>Active —</span><span>Dep Wait —</span><span>Review —</span><span>Blocked —</span><span>Needs You —</span><span>Machines —</span><span>External —</span><input aria-label="Search Operations" placeholder="Search work…" disabled /><select className="q-select" aria-label="Owner filter" disabled><option>All owners</option></select><span>Not connected</span></>}</div>
    {about && <aside className="q-ops-about" role="dialog" aria-label="About this data" tabIndex={-1} ref={aboutPanel} onKeyDown={(e) => { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); closeAbout() } }}>
      <div className="q-mc-head">About this data<button type="button" className="q-btn" aria-label="Close About this data" onClick={closeAbout}>×</button></div>
      <dl className="q-ops-about-kv">
        <dt>Instance</dt><dd>{snapshot?.meta.instance_name ?? 'Loading…'}</dd>
        <dt>Brain</dt><dd className="q-ops-mono">{snapshot?.meta.brain_name ?? snapshot?.meta.brain_id ?? '—'}</dd>
        <dt>Read at</dt><dd>{snapshot?.meta.fetched_at ?? 'Not read yet'}</dd>
        <dt>Window</dt><dd>{snapshot?.meta.window ?? filters.window}</dd>
      </dl>
      <h3 className="q-kicker">Known data boundaries</h3>
      {snapshot ? <ul className="q-ops-about-list">{snapshot.meta.limitations.map((l) => <li key={l}>{l}</li>)}</ul> : <p>No Operations snapshot has been read yet.</p>}
      <p className="q-ops-about-note">External Coordinator shows each machine's exported lanes, job logs and scripts, CLI sessions and releases, outside Mentis Work; a machine without a report says so.</p>
    </aside>}
    {mode === 'monitor' && (props.monitor ?? <div className="q-ops-empty">Monitor host awaiting P6.<button className="q-btn" onClick={() => onMode('workspace')}>Back to workspace</button></div>)}
    <div className="q-work" style={{ display: mode === 'monitor' ? 'none' : undefined }} inert={mode === 'monitor'}><div className="q-stage">
      <nav className="q-markers q-markers-left" aria-label="Conversations"><div className="q-rail-places"><button className="q-place-btn" aria-label="Back to conversation" title="Back to conversation" onClick={onExit}>‹</button><button className="q-place-btn on" aria-label="Operations" title="Operations"><OperationsGlyph /></button></div><span className="q-rail-kicker">Conv</span><button className="q-rail-more" aria-label="Conversations list" onMouseEnter={() => hover('left')} onMouseLeave={away} onFocus={() => hover('left')} onClick={() => hover('left')}>≡</button>{conversations.map((c) => <button key={c.id} className="q-marker" aria-label={c.name} title={`${c.name} · ${c.work_count ?? 0} work (Shift-click: open beside)`} onMouseEnter={() => hover('left')} onMouseLeave={away} onFocus={() => hover('left')} onClick={(e) => props.onOpenConversation(c.id, undefined, e.shiftKey || undefined)}><span className="q-bar" style={{ width: markerWidth(c.work_count), height: c.blocked_work_count ? 3 : 2 }} /></button>)}</nav>
      {edge === 'left' && <button className="q-edge q-edge-left" onClick={() => update({ ...layout, recededSlot: null })}><span>{title(content(receded!))}</span><span>Restore</span></button>}
      <div className="q-panes" ref={row}>{slots.map((slot, i) => <Fragment key={slot}>{i > 0 && <div className="q-divider" role="separator" aria-orientation="vertical" tabIndex={0} aria-label={`Resize ${slots[i - 1]}`} aria-valuenow={Math.round(widths[i - 1])} aria-valuemin={0} aria-valuemax={100} onPointerDown={(e) => drag(i - 1, e)} onKeyDown={(e) => { if (['ArrowLeft', 'ArrowRight'].includes(e.key)) { e.preventDefault(); resize(i - 1, (e.key === 'ArrowLeft' ? -1 : 1) * (row.current?.clientWidth ?? 0) * .02) } }} />}
        <section className={'q-pane' + (content(slot) === 'conv' ? ' is-conv-pane' : '')} data-slot={slot} data-surface-key={content(slot)} style={{ flex: `${widths[i]} 1 0px`, minWidth: `min(${OPS_PANE_MIN}px, ${100 / slots.length}%)` }} aria-label={title(content(slot))}>
          {!props.surfaceOwnsHeader?.(content(slot)) && <header className="q-pane-head"><div className="q-pane-head-left"><span className="q-pane-kind">{content(slot) === 'conv' ? 'Conversation' : 'Operations'}</span><strong className="q-pane-title">{title(content(slot))}</strong></div><div className="q-pane-head-actions">{slots.length > 1 && <button className="q-btn" aria-label={`Recede ${slot}`} onClick={() => update({ ...layout, recededSlot: slot })}>Recede</button>}{layout.arr !== 'one' && <button className="q-btn" aria-label={`Close ${slot}`} onClick={() => close(slot)}>×</button>}</div></header>}
          <div className="q-pane-body">{content(slot) === 'conv' ? props.conversation(slot) : props.renderSurface?.({ slot, surface: content(slot), snapshot, filters, projection: props.projections?.find((b) => `board:${b.id}` === content(slot)), listView: layout.paneListViewOverride[slot] ?? props.projections?.find((b) => `board:${b.id}` === content(slot))?.listView ?? false, side: layout.side, onListView: (list) => update({ ...layout, paneListViewOverride: { ...layout.paneListViewOverride, [slot]: list } }), onOpenSurface: open, totalPanes: slots.length, onInspect: props.onInspect ?? (() => {}), onOpenConversation: props.onOpenConversation, onRecede: () => update({ ...layout, recededSlot: slot }), onClose: () => close(slot) }) ?? <div className="q-ops-empty">{title(content(slot))}<p>Surface host ready. Native content is not connected.</p></div>}</div>
        </section></Fragment>)}</div>
      {edge === 'right' && <button className="q-edge q-edge-right" onClick={() => update({ ...layout, recededSlot: null })}><span>{title(content(receded!))}</span><span>Restore</span></button>}
      <nav className="q-markers q-markers-right" aria-label="Saved Work Projections"><div className="q-rail-places"><button className="q-place-btn" title="Boards (Shift-click: open beside)" aria-label="Boards" onClick={(e) => open(lastBoard.current, e.shiftKey)}>▥</button><button className="q-place-btn" title="Needs You (Shift-click: open beside)" aria-label="Needs You" onClick={(e) => open('surface:needs_you', e.shiftKey)}>!{needsYou ? <span className="q-place-badge" aria-label={`${needsYou} actionable`}>{needsYou}</span> : null}</button><button className="q-place-btn" title="Machines (Shift-click: open beside)" aria-label="Machines" onClick={(e) => open('surface:machines', e.shiftKey)}>▣</button><button className="q-place-btn" title="External Coordinator (Shift-click: open beside)" aria-label="External Coordinator" onClick={(e) => open('surface:external', e.shiftKey)}>↗</button>{props.monitor && <button className="q-place-btn" title="Monitor (M)" aria-label="Monitor" onClick={() => onMode('monitor')}>◉</button>}</div><span className="q-rail-kicker">Ops</span><button className="q-rail-new" aria-label="New Projection" disabled={!props.onNewProjection} onClick={props.onNewProjection}>+</button>{boards.map((b) => <button key={b.id} className={'q-marker' + (openKeys.includes(`board:${b.id}`) ? ' current' : '') + (props.boardCounts && !props.boardCounts[b.id] ? ' idle' : '')} aria-label={`${b.name}${props.boardCounts ? `, ${props.boardCounts[b.id] ?? 0} work` : ''}${openKeys.includes(`board:${b.id}`) ? ', open' : ''}`} aria-current={openKeys.includes(`board:${b.id}`) || undefined} data-board-marker={b.id} title={`${b.name}${props.boardCounts ? ` · ${props.boardCounts[b.id] ?? 0} work` : ''} (Shift-click: open beside)`} onMouseEnter={() => hover('right')} onMouseLeave={away} onFocus={() => hover('right')} onClick={(e) => open(`board:${b.id}`, e.shiftKey)}><span className="q-bar" style={{ width: props.boardCounts ? markerWidth(props.boardCounts[b.id]) : 22, height: 3 }} /></button>)}</nav>
      {popover && <aside className="q-marker-card" style={{ [popover]: 48, top: 160 }} aria-label={popover === 'left' ? 'Conversations list' : 'Saved Work Projections list'} onMouseEnter={() => hover(popover)} onMouseLeave={away} onFocus={() => hover(popover)} onBlur={away}><div className="q-mc-head">{popover === 'left' ? 'Conversations' : 'Saved Work Projections'}<button className="q-btn" onClick={() => setPopover(null)}>×</button></div><div className="q-mc-body">{popover === 'left' ? conversations.length ? conversations.map((c) => <div className="q-mc-row" key={c.id}><button className="q-link-btn" onClick={(e) => props.onOpenConversation(c.id, undefined, e.shiftKey || undefined)}>{c.name}</button>{c.work_count ? <span className="q-mc-meta">{c.work_count} work</span> : null}<button className="q-btn" aria-label={`Open ${c.name} beside`} onClick={() => props.onOpenConversation(c.id, undefined, true)}>⇥</button></div>) : <p>No snapshot connected.</p> : boards.map((b) => <div className="q-mc-row" key={b.id}><button className="q-link-btn" onClick={(e) => open(`board:${b.id}`, e.shiftKey)}>{b.name}</button>{props.boardCounts && <span className="q-mc-meta">{props.boardCounts[b.id] ?? 0} work</span>}<button className="q-btn" aria-label={`Open ${b.name} beside`} onClick={() => open(`board:${b.id}`, true)}>⇥</button></div>)}</div></aside>}
      {/* THE PILL, bottom right as Quiet's is (owner: preserved). Its controls are
          Operations' own; it moves to the left when the conversation's composer
          is the rightmost pane, so it never covers what is typed (D8). */}
      <div className={'q-gdock' + (dockLeft ? ' q-gdock-left' : '') + (expanded ? ' expanded' : '')} role="toolbar" aria-label="Operations" data-dock-side={dockLeft ? 'left' : 'right'}>
        <button className="q-gdock-btn" onClick={() => open('surface:needs_you', layout.arr !== 'one' && layout.primary === 'conv')}>Needs You</button><button className="q-gdock-btn" onClick={() => open('surface:machines', layout.arr !== 'one' && layout.primary === 'conv')}>Machines</button><button className="q-gdock-btn" onClick={() => open('surface:external', layout.arr !== 'one' && layout.primary === 'conv')}>External</button><button className="q-gdock-btn" disabled={!props.onNewProjection} onClick={props.onNewProjection}>+ Board</button>
        {expanded && <button type="button" className={'q-gdock-btn q-gdock-icon' + (settings ? ' on' : '')} aria-label="Settings" title="Settings" aria-expanded={settings} onClick={(e) => openSettings(e.currentTarget)}><svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round"><circle cx="8" cy="8" r="2.2" /><path d="M8 1.6v2M8 12.4v2M1.6 8h2M12.4 8h2M3.5 3.5l1.4 1.4M11.1 11.1l1.4 1.4M3.5 12.5l1.4-1.4M11.1 4.9l1.4-1.4" /></svg></button>}
        <button type="button" className={'q-gdock-btn q-gdock-icon q-gdock-launch' + (expanded ? ' on' : '')} aria-expanded={expanded} aria-label={expanded ? 'Fewer controls' : 'More: Settings'} title={expanded ? 'Fewer controls' : 'More: Settings'} onClick={() => { if (expanded && settings) setSettings(false); setExpanded(!expanded) }}><svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" fill="currentColor"><circle cx="3.2" cy="8" r="1.1" /><circle cx="8" cy="8" r="1.1" /><circle cx="12.8" cy="8" r="1.1" /></svg></button>
      </div>
      {settings && <div className={'q-ops-set-dock' + (dockLeft ? ' q-gdock-left' : '')} role="dialog" aria-label="Operations settings" tabIndex={-1} ref={settingsPanel}
        onKeyDown={(e) => { if (e.key === 'Escape' && !e.defaultPrevented) { e.preventDefault(); e.stopPropagation(); closeSettings() } }}>
        <header className="q2-gdock-head"><h2>Settings</h2><button type="button" className="q2-gdock-close" onClick={closeSettings} aria-label="Close settings" title="Close">×</button></header>
        <div className="q2-settings-body q-ops-set-body">
          <OpsSettings layout={layout} onLayout={update} refresh={props.refreshSettings} instances={props.instanceSettings ?? <p className="q2-set-note">Connection configuration is awaiting native integration.</p>}
            projectionTools={props.settings} projections={boards.map((b) => ({ id: b.id, name: b.name, scheme: 'scheme' in b ? b.scheme : 'sdlc' }))}
            onEditProjection={props.onEditProjection ? (id) => { setSettings(false); props.onEditProjection?.(id) } : undefined}
            onNewProjection={props.onNewProjection ? () => { setSettings(false); props.onNewProjection?.() } : undefined} />
        </div>
      </div>}
    </div></div>
    {props.inspector}
  </section>
}
