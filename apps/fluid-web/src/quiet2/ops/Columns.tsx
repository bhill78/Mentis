import type { OpsProjection, OpsWorkItem } from './contract'
import Card, { type CardProps } from './Card'
import { columnFoot, columnItems, type LeftOut, type OpsColumn } from './columns'

export interface ColumnsProps extends Omit<CardProps, 'item'> {
  columns: OpsColumn[]; items: OpsWorkItem[]; board: OpsProjection; leftOut?: LeftOut
  /** Paged history in N-of-M words; shown at the foot of the completed column. */
  history?: string | null
}
export default function Columns({ columns, items, board, leftOut, history, ...actions }: ColumnsProps) {
  return <>{columns.map((col) => {
    const rows = columnItems(col, items, board), foot = [columnFoot(col, leftOut), ['completed', 'completed_ended', 'resolved', 'ready_deployed', 'ended'].includes(col.id) ? history : ''].filter(Boolean).join(' · ')
    return <section className="q-col" key={col.id} aria-label={col.title}>
      <div className="q-col-head"><span className="q-col-title"><span className="q-col-dot" style={{ background: col.color }} />{col.title}</span><span className="q-count">{rows.length}</span></div>
      <div className="q-col-body" data-col-id={col.id}>{rows.length ? rows.map((item) => <Card key={item.expectation} item={item} {...actions} />) : <div className="q-empty">None</div>}</div>
      {foot && <div className="q-col-foot">{foot}</div>}
    </section>
  })}</>
}
