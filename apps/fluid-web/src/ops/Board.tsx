/* ------------------------------------------------------------------------ *
 * ONE OPS BOARD (Part A). Horizontal columns, dense expandless cards, each
 * column scrolling by itself so boards never stretch the page. READ-ONLY:
 * a card can be selected and asked to be inspected (Part B); nothing here
 * drags, moves or writes Work, because a hand-moved card would say
 * something the record does not.
 *
 * Every word on a card is the server's (`stage_words`, `status_words`,
 * `why_unknown`); unknowns are drawn as unknowns. Staleness is said in the
 * header: the shown answer's own settle time, and STALE when a newer read
 * failed.
 * ------------------------------------------------------------------------ */
import type { Id } from '../api'
import type { WorkItem } from '../work/contract'
import { stageParts } from '../work/stage'
import { agoWords, columnsOf, SCHEMES, type FilledColumn } from './columns'
import { lanesOf, scopeWords, type BoardDef } from './boards'
import type { ScopeResult } from './scope'
import { useMinute, type InspectHandler, type OpsRead } from './api'
import './ops.css'

function Card({ item, now, selected, onPress }: {
  item: WorkItem
  now: number
  selected: boolean
  onPress: (item: WorkItem) => void
}) {
  const stage = stageParts(item)
  const running = item.executions?.running ?? 0
  const ago = agoWords(item.last_activity_at, now)
  const agents = item.agents ?? []
  return (
    <button
      type="button"
      className={`ops-card${selected ? ' selected' : ''}`}
      onClick={() => onPress(item)}
      aria-pressed={selected}
    >
      <span className="ops-card-title">{item.title ?? item.expectation}</span>
      <span className="ops-card-stage">
        {stage ? (
          <>
            <strong>{stage.word}</strong>
            {stage.detail ? <span className="ops-card-detail"> · {stage.detail}</span> : null}
          </>
        ) : (
          item.status_words
        )}
      </span>
      <span className="ops-card-meta">
        {running > 0 ? <span className="ops-live">● {running} running</span> : null}
        {item.decisions_open > 0 ? (
          <span className="ops-owes">{item.decisions_open} for you</span>
        ) : null}
        {agents.length > 0 ? (
          <span className="ops-agents">
            {agents.slice(0, 2).join(', ')}
            {agents.length > 2 ? ` +${agents.length - 2}` : ''}
          </span>
        ) : null}
        {ago ? <span className="ops-ago" title="since the newest recorded act">{ago}</span> : null}
      </span>
      {item.why_unknown ? <span className="ops-card-unknown">unknown: {item.why_unknown}</span> : null}
    </button>
  )
}

function Column({ column, now, selected, onPress }: {
  column: FilledColumn
  now: number
  selected: Id | null
  onPress: (item: WorkItem) => void
}) {
  return (
    <section className={`ops-col${column.tone ? ` tone-${column.tone}` : ''}`} aria-label={column.label}>
      <header className="ops-col-head" title={column.hint}>
        <span className="ops-col-label">{column.label}</span>
        <span className="ops-col-count">{column.items.length}</span>
      </header>
      <div className="ops-col-cards">
        {column.items.map((item) => (
          <Card
            key={item.expectation}
            item={item}
            now={now}
            selected={item.expectation === selected}
            onPress={onPress}
          />
        ))}
      </div>
    </section>
  )
}

export default function Board({ def, read, scope, selected, onSelect, onInspect }: {
  def: BoardDef
  read: OpsRead
  /** Part F applied (scope.ts): the read restricted to the board's
   *  conversations, with what matched and what this read cannot claim.
   *  Absent or unscoped, the whole read is drawn as before. */
  scope?: ScopeResult
  /** Selection is the surface's, so it survives board switches. */
  selected: Id | null
  onSelect: (expectation: Id | null) => void
  /** Part B's inspector (or any host). Without one, pressing only selects. */
  onInspect?: InspectHandler
}) {
  const now = useMinute()
  const scheme = SCHEMES[def.scheme]
  const overview = read.overview
  const items = scope?.scoped ? scope.items : read.items
  const scopeLine = scope ? scopeWords(scope) : null
  const lanes = lanesOf(items, def.lane)
  const asOf = read.asOf ? new Date(read.asOf).toLocaleTimeString() : null
  const omitted = overview
    ? Object.values(overview.omitted ?? {}).reduce((a, b) => a + (b ?? 0), 0)
    : 0

  const press = (item: WorkItem) => {
    onSelect(item.expectation === selected ? null : item.expectation)
    onInspect?.(item.expectation, item.origin ?? null)
  }

  return (
    <div className="ops-board">
      <header className="ops-board-head">
        <h2 className="ops-board-name">{def.name}</h2>
        <span className="ops-board-scheme">{scheme.label}</span>
        <span className="ops-board-counts">
          {items.length} shown{scope?.scoped ? ` of ${read.items.length} read` : ''}{omitted > 0 ? ` · ${omitted} beyond the read limit` : ''}
        </span>
        <span className={`ops-board-freshness${read.stale ? ' stale' : ''}`}>
          {read.loading && !overview ? 'reading…'
            : read.stale ? `STALE · last read ${asOf ?? 'unknown'} · ${read.error}`
            : read.error ? `could not read · ${read.error}`
            : asOf ? `as of ${asOf}` : ''}
        </span>
      </header>
      {scopeLine ? <p className="ops-board-note">{scopeLine}</p> : null}
      {overview?.needs_you_unknown ? (
        <p className="ops-board-note">
          Needs-you is unknown here{overview.needs_you_why ? `: ${overview.needs_you_why}` : ''}.
        </p>
      ) : null}
      {!overview && !read.loading && read.error ? (
        <p className="ops-board-note fail">Nothing to draw: {read.error}</p>
      ) : null}
      <div className="ops-lanes">
        {lanes.map((lane) => (
          <div className="ops-lane" key={lane.name || '(all)'}>
            {lane.name ? (
              <header className="ops-lane-head">
                <span className="ops-lane-name">{lane.name}</span>
                <span className="ops-lane-count">{lane.items.length}</span>
              </header>
            ) : null}
            <div className="ops-cols">
              {columnsOf(scheme, lane.items).map((column) => (
                <Column
                  key={column.id}
                  column={column}
                  now={now}
                  selected={selected}
                  onPress={press}
                />
              ))}
            </div>
          </div>
        ))}
      </div>
    </div>
  )
}
