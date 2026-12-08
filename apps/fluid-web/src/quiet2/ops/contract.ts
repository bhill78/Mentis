/** Antigravity port seams, P0. Source: preserved reference/antigravity
 * 3155da1ef4e7434a751a086ff42bcbf5609da450, prototype/{app.js,index.html,styles.css}.
 * This is a provisional read contract: P1 must reconcile it here with the shell
 * owner before consumers land. Missing telemetry is null/absent, never zero.
 *
 * Ownership: P0 owns this file, OpsPlace and the host wiring. P1 owns the read;
 * P2 derivation; P3 board; P4 filters/inspector; P5 surfaces; P6 monitor;
 * P7 projections; P8 tokens; P9 comparison. Request shared-file changes from P0.
 * External Coordinator: the snapshot's `external` (ops_board.rs external_view), per machine.
 *
 * CSS: original .q-* vocabulary, .q-ops-* additions; no .q2-* copied from the
 * prototype (collisions). Scope shared rules to .q-shell; P8 owns ops-tokens.css.
 * Shell geometry: 48px top, 36px minimum strip, 44px rails, 34px edge, 9px divider,
 * uniform 260px panes. The native conversation retains its composer and actions.
 *
 * Storage: browser-local, per Brain, sibling to q2:workspace (do not widen PANES).
 * P7 projections: q2:ops:<brain>; layout: :layout:v1; connections: :connections:v1.
 * Export/import must include all three, and report corrupt values before writing.
 * Connections retain name/base_url/note and independent Brain identity. They must
 * navigate/authenticate to each instance; never turn a URL into server-side fetch.
 * No credentials, grants, drafts or combined cross-Brain snapshots in these keys.
 *
 * Host seams: renderSurface for P3/P5; filterStrip + inspector for P4; monitor
 * for P6; settings/projection actions for P7; instanceControls/instanceSettings
 * for connection integration. Empty P0 hosts explicitly say unconnected.
 * P4 drawers use the existing Layer/Sheet portal, with focus return; P6 receives
 * mode via ?operations=1&mode=monitor. Conversation openers remain query-native.
 * All new ops_*_unit.ts suites are included by tsconfig.test.json's ops glob.
 *
 * Stage adaptation from the plan: CentreAt.operations is an application place,
 * not a Viewable or Post.tsx SurfaceView. It owns a complete pane row instead of
 * a document viewer or DockPanel, so viewer/types.ts, viewer/viewers.ts,
 * space/placement.ts and DOCK_NAMES need no new, unreachable document cases.
 * Use OpsSurfaceHostProps below for independent pane contents; P0 alone wires
 * the components into OpsPlace/Quiet2. Native Layer/Sheet remains above the host.
 * Connection configuration remains an integrator follow-on, not approved for
 * removal. The native live composer replaces the prototype's inert composer.
 */
import type { ReactNode } from 'react'

export type OpsSlot = 'primary' | 's1' | 's2'
export type OpsSurfaceKey = `board:${string}` | 'conv' | 'surface:needs_you' | 'surface:machines' | 'surface:external'
export type OpsMode = 'workspace' | 'monitor'
export type OpsPreset = 'full_kanban' | 'kanban_conv' | 'conv_list' | 'three_col'
export type OpsWindow = '24h' | '48h' | '7d' | '14d' | '30d' | 'all'
export interface OpsIntent {
  mode: OpsMode
  /** Work to locate and inspect on arrival (a Quiet post's Operations mark). */
  work?: string
  /** when that was asked: the same Work asked again opens it again */
  asked?: number
}
export interface OpsFilters { search: string; participant: string; waitFilter: string; window: OpsWindow; hideLoadHarness: boolean }
export interface OpsDuration { seconds: number | null; since?: string | number; label?: string; basis: string | null }
export interface OpsWorkItem {
  expectation: string; title: string; source_kind?: string; instance_name?: string
  column: string; column_reason: string; wait_category: string; wait_label: string
  waiting_for?: string; state_duration: OpsDuration | null; is_stale_work: boolean
  group?: string; stage: string; stage_words?: string; stage_source?: string
  stage_evidence?: unknown; state?: string; state_source?: string; status_words?: string
  objective_met?: boolean; met_at?: string | number | null; last_activity_at?: string | number | null
  decisions_open?: number; executions?: Record<string, number>; agents?: string[]
  owner?: string | null; participants?: string[]; workflows?: string[] | null
  origin?: { conversation?: string; turn?: string; name?: string; [key: string]: unknown }
  replies?: unknown; claim?: unknown; why_unknown?: string; detached?: Record<string, unknown>[]
  matched_jobs?: Record<string, unknown>[] | null; blockers?: unknown; detail?: Record<string, unknown> | null
  links?: Record<string, string>; is_load_harness?: boolean; test_markers?: string[]; is_test_marked?: boolean
  /** What the viewer owes under this Work (the trunk status `you_owe`); read only for Work that
   *  waits on the viewer or carries an open decision; null where it could not be read. */
  owed?: Record<string, unknown>[] | null
  /** "unreported" when what the viewer owes could not be read (never shown as nothing owed). */
  owed_status?: string
}
export interface OpsConversation { id: string; name: string; work_count?: number; active_work_count?: number; blocked_work_count?: number; post_count?: number; last_activity_ts?: number | null; is_load_harness?: boolean; is_test_marked?: boolean }
export interface OpsSnapshot {
  meta: {
    fetched_at: string; instance_id: string; instance_name: string; brain_id: string; brain_name: string
    instance_reachable: boolean; window: OpsWindow; warnings: string[]; limitations: string[]
    server?: { release?: string; commit?: string; draining?: boolean }
    load_test_guard?: { paused: boolean; reason?: string }; [key: string]: unknown
  }
  mentis: {
    items: OpsWorkItem[]; conversations: OpsConversation[]; participants?: { id: string; alias: string }[]
    workflows?: string[]; counts?: Record<string, number>
    needs_you_hygiene?: { total: number; bucket_counts: Record<string, number>; buckets: Record<string, unknown[]>; policy?: string } | null
    machines_inventory?: { machines: Record<string, unknown>[]; missing_telemetry?: string[] }
    guard?: { paused: boolean; reason?: string }; [key: string]: unknown
  }
  /** Each machine's external activity (External.tsx); absent from a server that has none. */
  external?: import('./External').ExternalSnapshot
}
export interface OpsProjection {
  id: string; name: string; scheme: 'sdlc' | 'wait_ops' | 'general_ops' | 'mentis_stage' | 'custom'
  customCols: string[]; swimlane: 'none' | 'owner' | 'conversation' | 'wait_category' | 'workflow' | 'hygiene'
  workflow: string; conversations: string[]; participants: string[]
  hideLoadHarness: boolean; hideTestMarked: boolean; onlyMetCompleted: boolean; listView: boolean
}
export interface OpsLayout {
  arr: 'one' | 'two' | 'three'; side: 'left' | 'right'; recededSlot: OpsSlot | null
  primary: OpsSurfaceKey; surfaces: { s1: OpsSurfaceKey; s2: OpsSurfaceKey }
  /** Original arr:side:receded keys; values are percentages, not fractions. */
  paneSizes: Record<string, number[]>; paneListViewOverride: Partial<Record<OpsSlot, boolean>>
}
export interface OpsConnection { id: string; name: string; base_url: string; note: string }
export interface OpsSurfaceHostProps {
  slot: OpsSlot; surface: OpsSurfaceKey; snapshot: OpsSnapshot | null; filters: OpsFilters
  projection?: OpsProjection; listView: boolean; totalPanes: number; side?: OpsLayout['side']
  onListView?: (list: boolean) => void
  onOpenSurface?: (surface: OpsSurfaceKey, beside?: boolean) => void
  onInspect: (expectation: string) => void
  onOpenConversation: (conversation: string, post?: string, beside?: boolean) => void
  onRecede: () => void; onClose: () => void
}
export interface OpsPlaceProps {
  brainKey: string; brand: ReactNode; snapshot?: OpsSnapshot | null
  layout?: OpsLayout; onLayout?: (layout: OpsLayout) => void
  surfaceOwnsHeader?: (surface: OpsSurfaceKey) => boolean
  mode: OpsMode; onMode: (mode: OpsMode) => void; onExit: () => void
  conversation: (slot: OpsSlot) => ReactNode
  onOpenConversation: OpsSurfaceHostProps['onOpenConversation']
  onInspect?: OpsSurfaceHostProps['onInspect']; renderSurface?: (host: OpsSurfaceHostProps) => ReactNode
  filters?: OpsFilters; onFilters?: (filters: OpsFilters) => void; filterStrip?: ReactNode
  projections?: OpsProjection[]; onNewProjection?: () => void
  monitor?: ReactNode; inspector?: ReactNode
  /** Board configuration tools (export, import, reset) for Settings' Boards tab. */
  settings?: ReactNode
  /** This workspace's data refresh controls, for Settings' Workspace tab. */
  refreshSettings?: ReactNode
  /** Items each saved board shows now, by projection id: the right rail's markers. */
  projectionCounts?: Record<string, number>
  /** Open one saved board's own configuration (its editor). */
  onEditProjection?: (id: string) => void
  instanceControls?: ReactNode; instanceSettings?: ReactNode
  notice?: ReactNode
  /** Top-bar freshness (Live · Ns / Stale / Paused / Offline), from notes.ts opsFreshness. */
  freshness?: { label: string; tone: string }
  /** Work count per projection id, for the right rail's markers. */
  boardCounts?: Record<string, number>
  onRefresh?: () => void; paused?: boolean; onPause?: () => void
  /** Guard a layout change that removes a conversation and its composer. */
  onLeaveConversation?: (commit: () => void, stay?: () => void) => void
}
export const opsStorageKey = (brainKey: string) => `q2:ops:${brainKey}`
export const OPS_PANE_MIN = 260
export const OPS_START_LAYOUT: OpsLayout = {
  arr: 'one', side: 'left', recededSlot: null,
  primary: 'board:board-sdlc-default', surfaces: { s1: 'board:board-sdlc-default', s2: 'surface:machines' },
  paneSizes: { 'one:left:0': [100], 'two:left:0': [52, 48], 'two:right:0': [66, 34],
    'three:left:0': [38, 32, 30], 'three:right:0': [32, 30, 38],
    'two:left:1': [100], 'two:right:1': [100], 'three:left:1': [56, 44], 'three:right:1': [56, 44] },
  paneListViewOverride: {},
}
/** Original preset values and content order; P7 persists projections separately. */
export function opsPreset(preset: OpsPreset, board: `board:${string}` = 'board:board-sdlc-default'): OpsLayout {
  const v = structuredClone(OPS_START_LAYOUT)
  v.primary = board
  if (preset === 'full_kanban') return v
  v.primary = 'conv'
  v.surfaces.s1 = board
  v.side = preset === 'kanban_conv' ? 'right' : 'left'
  v.arr = preset === 'three_col' ? 'three' : 'two'
  v.paneSizes['two:left:0'] = preset === 'kanban_conv' ? [66, 34] : [56, 44]
  if (preset !== 'kanban_conv') v.paneListViewOverride.s1 = true
  return v
}
export function opsSlots(v: OpsLayout): OpsSlot[] {
  const all: OpsSlot[] = v.arr === 'one' ? ['primary'] : v.arr === 'two' ? ['primary', 's1'] : ['primary', 's1', 's2']
  if (v.arr === 'one') return all
  if (v.recededSlot === 's1') return ['primary']
  if (v.side === 'right') all.push(all.shift()!)
  return all.filter((s) => s !== v.recededSlot)
}

export function opsOpenSurface(layout: OpsLayout, surface: OpsSurfaceKey, beside = false): OpsLayout {
  const next = structuredClone(layout)
  if (beside) { next.arr = next.arr === 'one' ? 'two' : next.arr; next.surfaces.s1 = surface }
  else next.primary = surface
  next.recededSlot = null
  return next
}

/** Preserve the board's slot override and saved widths when Conversation opens beside. */
export function opsConversationLayout(layout: OpsLayout, beside: boolean): OpsLayout {
  const next = structuredClone(layout)
  if (beside && next.arr === 'one') {
    next.arr = 'two'; next.side = 'right'
    next.surfaces.s1 = next.primary === 'conv' ? 'board:board-sdlc-default' : next.primary
    if (next.paneListViewOverride.primary !== undefined) next.paneListViewOverride.s1 = next.paneListViewOverride.primary
    else delete next.paneListViewOverride.s1
  }
  next.primary = 'conv'
  next.recededSlot = null
  return next
}

export function opsCloseSlot(layout: OpsLayout, slot: OpsSlot): OpsLayout {
  const next = structuredClone(layout)
  if (next.arr === 'three') {
    if (slot === 'primary') { next.primary = next.surfaces.s1; next.surfaces.s1 = next.surfaces.s2; next.paneListViewOverride.primary = next.paneListViewOverride.s1; next.paneListViewOverride.s1 = next.paneListViewOverride.s2 }
    else if (slot === 's1') { next.surfaces.s1 = next.surfaces.s2; next.paneListViewOverride.s1 = next.paneListViewOverride.s2 }
    next.arr = 'two'
  } else if (next.arr === 'two') {
    if (slot === 'primary') { next.primary = next.surfaces.s1; next.paneListViewOverride.primary = next.paneListViewOverride.s1 }
    next.arr = 'one'
  }
  next.recededSlot = null
  next.paneListViewOverride = Object.fromEntries(Object.entries(next.paneListViewOverride).filter(([, v]) => v !== undefined))
  return next
}
