import type { OpsProjection, OpsWorkItem } from './contract'
import Card, { type CardProps } from './Card'
import { columnFoot, columnItems, type LeftOut, type OpsColumn } from './columns'

export interface ColumnsProps extends Omit<CardProps, 'item'> {
  columns: OpsColumn[]; items: OpsWorkItem[]; board: OpsProjection; leftOut?: LeftOut
  /** Paged history in N-of-M words; shown at the foot of the completed column. */
  history?: string | null
  /** Open Work beyond the snapshot bound: open columns' counts are lower bounds. */
  openPartial?: boolean
}
export default function Columns({ columns, items, board, leftOut, history, openPartial = false, ...actions }: ColumnsProps) {
  return <>{columns.map((col) => {
    const done = ['completed', 'completed_ended', 'resolved', 'ready_deployed', 'ended'].includes(col.id)
    const rows = columnItems(col, items, board), foot = [columnFoot(col, leftOut), done ? history : ''].filter(Boolean).join(' · ')
    const partial = done ? !!history || openPartial : openPartial
    return <section className="q-col" key={col.id} aria-label={col.title}>
      <div className="q-col-head"><span className="q-col-title"><span className="q-col-dot" style={{ background: col.color }} />{col.title}</span><span className="q-count">{partial ? `≥${rows.length}` : rows.length}</span></div>
      <div className="q-col-body" data-col-id={col.id}>{rows.length ? rows.map((item) => <Card key={item.expectation} item={item} {...actions} />) : <div className="q-empty">None</div>}</div>
      {foot && <div className="q-col-foot">{foot}</div>}
    </section>
  })}</>
}
