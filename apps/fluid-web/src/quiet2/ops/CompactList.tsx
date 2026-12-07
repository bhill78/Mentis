import type { ColumnsProps } from './Columns.tsx'
import { columnItems } from './columns'
import { conversationName, fmtDur, inspectKey } from './Card'

export default function CompactList({ columns, items, board, selectedWorkId, onInspect, onOpenConversation }: ColumnsProps) {
  return <div className="q-surface-scroll">{columns.map((col) => {
    const rows = columnItems(col, items, board)
    if (!rows.length) return null
    return <section className="q-list-group" key={col.id} aria-label={col.title}>
      <div className="q-list-group-head"><span className="q-col-title"><span className="q-col-dot" style={{ background: col.color }} />{col.title}</span><span className="q-count">{rows.length}</span></div>
      {rows.map((item) => <div className={`q-list-row${selectedWorkId === item.expectation ? ' selected' : ''}`} key={item.expectation} data-inspect={item.expectation} role="button" tabIndex={0} aria-label={`Inspect ${item.title}`} onClick={() => onInspect(item.expectation)} onKeyDown={(e) => inspectKey(e, () => onInspect(item.expectation))}>
        <div className="q-ops-list-main"><div className="q-ops-list-title">{item.title}</div><div className="q-ops-list-meta"><span>{item.owner ? `@${item.owner}` : 'Unassigned'}</span>{item.origin?.conversation && <> · <button type="button" className="q-link-btn" title="Open Conversation beside" onClick={(e) => { e.stopPropagation(); onOpenConversation(item.origin!.conversation!, undefined, true) }}>{conversationName(item).slice(0, 32) || 'Conversation'}</button></>}{item.waiting_for && item.wait_category !== 'completed_ended' ? ` — ${item.waiting_for.slice(0, 68)}` : ''}</div></div>
        <span className="q-ops-list-duration q-ops-mono" title={item.state_duration ? `Basis: ${item.state_duration.basis ?? 'Not recorded'}` : undefined}>{fmtDur(item.state_duration?.seconds)}</span>
      </div>)}
    </section>
  })}</div>
}
