import Columns, { type ColumnsProps } from './Columns.tsx'
import { groupSwimlanes } from './columns'

export default function Swimlanes({ items, board, ...rest }: ColumnsProps) {
  const lanes = groupSwimlanes(items, board.swimlane)
  return <div className="q-swim-scroll">{lanes.length ? lanes.map(([title, rows]) => <details className="q-swim-band" key={title} open>
    <summary className="q-swim-head"><span>{title}</span><span className="q-count">{rows.length}</span></summary>
    <div className="q-swim-cols"><Columns {...rest} board={board} items={rows} leftOut={undefined} /></div>
  </details>) : <div className="q-empty">No Work items match this board projection's filters.</div>}</div>
}
