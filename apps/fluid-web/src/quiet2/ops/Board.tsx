/** Board content owns the original pane head. The shell must omit its placeholder
 * head when mounting this component. Edit/Clone and persisted per-slot list mode
 * are supplied by the integrator/P7; no local projection store is created here.
 * `items` accepts P4's globally filtered items; projection membership stays here. */
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { OpsProjection, OpsSurfaceHostProps, OpsWorkItem } from './contract'
import { columnsForBoard, itemMatchesBoard, schemeLabel, type LeftOut } from './columns'
import { matchesGlobalFilters } from './filter'
import { atLeast, boardDisclosure, emptyBoardWords, hiddenWords, historyWords, openOmittedWords, openPartial, partialTitle } from './notes'
import Columns from './Columns.tsx'
import CompactList from './CompactList'
import Swimlanes from './Swimlanes'
import './board.css'

export interface BoardProps extends OpsSurfaceHostProps {
  items?: OpsWorkItem[]; selectedWorkId?: string
  onEdit?: (id: string) => void; onClone?: (id: string) => void
  onListView?: (list: boolean) => void
  /** Host knows which edge the pane recedes toward. */
  side?: 'left' | 'right'
}
export const defaultBoard: OpsProjection = {
  id: 'board-sdlc-default', name: 'Software Delivery', scheme: 'sdlc', customCols: [], swimlane: 'none',
  workflow: '', conversations: [], participants: [], hideLoadHarness: true,
  hideTestMarked: false, onlyMetCompleted: false, listView: false,
}
// Antigravity remembers horizontal kanban, each column and the list/lane scroll
// independently by surface, including when a surface is closed and restored.
const scrollMemory = new Map<string, Map<string, [number, number]>>()
function scrollNodes(root: HTMLDivElement) {
  return [...root.querySelectorAll<HTMLElement>('.q-kanban-wrap, .q-col-body, .q-surface-scroll, .q-swim-scroll')]
}
const scrollKey = (node: HTMLElement) => node.dataset.colId ? `col:${node.dataset.colId}` : node.className
/** Fallback for the host-only contract before P4 is wired. Passing `items` uses
 * P4's global filter directly, without running the haystack a second time. */
export function selectBoardItems(items: OpsWorkItem[], filters: OpsSurfaceHostProps['filters'], board: OpsProjection): OpsWorkItem[] {
  return items.filter((item) => matchesGlobalFilters(item, filters) && itemMatchesBoard(board, item))
}
export default function Board(props: BoardProps) {
  const { projection: board = defaultBoard, slot, totalPanes, snapshot, onEdit, onClone, onListView } = props
  const [localList, setLocalList] = useState(props.listView)
  const root = useRef<HTMLDivElement>(null)
  useEffect(() => { setLocalList(props.listView) }, [props.listView, board.id])
  const useList = onListView ? props.listView : localList
  const remember = () => {
    if (!root.current) return
    const saved = scrollMemory.get(board.id) ?? new Map<string, [number, number]>()
    for (const node of scrollNodes(root.current)) saved.set(scrollKey(node), [node.scrollLeft, node.scrollTop])
    scrollMemory.set(board.id, saved)
  }
  useLayoutEffect(() => {
    const element = root.current
    if (!element) return
    const saved = scrollMemory.get(board.id)
    for (const node of scrollNodes(element)) {
      const position = saved?.get(scrollKey(node))
      if (position) [node.scrollLeft, node.scrollTop] = position
    }
  }, [board.id, useList, board.swimlane, board.scheme])
  const items = (props.items ?? snapshot?.mentis.items ?? []).filter((item) => (props.items || matchesGlobalFilters(item, props.filters, snapshot?.mentis.conversations)) && itemMatchesBoard(board, item))
  const cols = columnsForBoard(board)
  const scope = snapshot?.mentis.scope as { left_out_by?: LeftOut } | undefined
  const actions = { onInspect: props.onInspect, onOpenConversation: props.onOpenConversation, selectedWorkId: props.selectedWorkId }
  // Nothing leaves this board silently: hidden items are counted by reason, paged history is
  // stated as N of M, and an empty board says why.
  const disclosure = boardDisclosure(snapshot?.mentis.items ?? [], props.filters, board, snapshot?.mentis.conversations)
  const hidden = hiddenWords(disclosure), history = historyWords(snapshot), omitted = openOmittedWords(snapshot)
  return <div className="q-ops-board" data-board-id={board.id} ref={root} onScrollCapture={remember}>
    <div className="q-pane-head">
      <div className="q-pane-head-left"><span className="q-pane-kind" title="Saved Work Projection — no Project entity, no duplicated Work">Projection</span><span className="q-pane-title">{board.name}</span><span className="q-count" title={partialTitle(openPartial(snapshot)) ?? (history ?? undefined)}>{atLeast(items.length, !!(openPartial(snapshot) || history))}</span>
        {totalPanes < 3 && <div className="q-chip-row"><span className="q-chip">{schemeLabel(board.scheme)}</span>{board.swimlane !== 'none' && <span className="q-chip">Lanes: {board.swimlane}</span>}{board.workflow && <span className="q-chip">Workflow: {board.workflow === '__none__' ? 'General' : board.workflow}</span>}{board.conversations.length > 0 && <span className="q-chip">{board.conversations.length} Conv(s)</span>}{board.hideTestMarked && <span className="q-chip">Test-marked excluded</span>}</div>}
      </div>
      <div className="q-pane-head-actions"><button type="button" className="q-btn q-btn-sm" data-toggle-view={slot} onClick={() => { remember(); if (onListView) onListView(!useList); else setLocalList(!useList) }}>{useList ? 'Kanban' : 'Compact List'}</button><button type="button" className="q-btn q-btn-sm" disabled={!onEdit} data-edit-board={board.id} onClick={() => onEdit?.(board.id)}>Edit</button>{totalPanes === 1 && <button type="button" className="q-btn q-btn-sm" disabled={!onClone} data-clone-board={board.id} onClick={() => onClone?.(board.id)}>Clone</button>}{totalPanes > 1 && slot === 's1' && <button type="button" className="q-btn q-btn-sm" title="Recede Operations to edge tab so Conversation expands to full width (preserves board state)" onClick={props.onRecede}>{props.side === 'right' ? '⇤ Recede' : 'Recede ⇥'}</button>}{totalPanes > 1 && <button type="button" className="q-icon-btn" title="Close pane" onClick={props.onClose}>✕</button>}</div>
    </div>
    {snapshot && (hidden || history || omitted || !items.length) && <div className="q-board-notes" role="note" data-board-notes={board.id}>
      {!items.length && <span className="q-board-empty">{emptyBoardWords(disclosure, snapshot)}</span>}
      {items.length > 0 && hidden && <span>Not shown here: {hidden}</span>}
      {history && <span data-history-page>{history}</span>}
      {omitted && <span className="q-ops-fail">{omitted}</span>}
    </div>}
    {!snapshot ? <div className="q-empty" data-no-snapshot>Reading the Operations snapshot…</div> : useList ? <CompactList columns={cols} items={items} board={board} {...actions} /> : board.swimlane !== 'none' ? <Swimlanes columns={cols} items={items} board={board} {...actions} /> : <div className="q-kanban-wrap"><Columns columns={cols} items={items} board={board} leftOut={scope?.left_out_by} history={history} openPartial={!!openPartial(snapshot)} {...actions} /></div>}
  </div>
}
