/* ------------------------------------------------------------------------ *
 * THE OPS SURFACE (Part A). A self-contained, read-only operations board
 * host: board switcher, swimlane choice, custom boards — all VIEW state,
 * persisted locally, never Work state. The integrator mounts it (entry /
 * quiet2 registration are not touched here); Part B passes `onInspect` to
 * open its card inspector; Part F filters by board scope; Parts G/H reuse
 * the same reads.
 *
 * Board selection, the selected card and each column's scroll live here or
 * in the DOM, so switching boards and coming back loses nothing.
 * ------------------------------------------------------------------------ */
import { useMemo, useState } from 'react'
import type { Id } from '../api'
import {
  loadBoards, newBoard, parseScopeInput, relevanceOf, saveBoards, windowSince,
  type BoardDef, type BoardStorage, type LaneBy,
} from './boards'
import { SCHEMES, SCHEME_IDS, type SchemeId } from './columns'
import { filterByScope } from './scope'
import { useOpsWork, type InspectHandler } from './api'
import Board from './Board'
import './ops.css'

/** Which board is open: view state, kept per browser like the boards. */
export const ACTIVE_KEY = 'mentis.ops.board.v1'

const storage: BoardStorage | null =
  typeof window !== 'undefined' && window.localStorage ? window.localStorage : null

const LANES: { id: LaneBy; label: string }[] = [
  { id: 'none', label: 'No lanes' },
  { id: 'owner', label: 'By carrier' },
  { id: 'conversation', label: 'By conversation' },
]

export default function OpsSurface({ conversation = null, onInspect }: {
  /** Scope the board to one conversation; null reads the whole Brain. */
  conversation?: Id | null
  /** Part B's inspector seam. */
  onInspect?: InspectHandler
}) {
  const [boards, setBoards] = useState<BoardDef[]>(() => loadBoards(storage))
  const [active, setActive] = useState<string>(() => {
    try {
      return storage?.getItem(ACTIVE_KEY) ?? 'sdlc'
    } catch {
      return 'sdlc'
    }
  })
  const [selected, setSelected] = useState<Id | null>(null)
  const [adding, setAdding] = useState(false)

  const board = useMemo(
    () => boards.find((b) => b.id === active) ?? boards[0],
    [boards, active],
  )
  /* SERVER-WINDOWED READ (the prototype's own default): the open board's
     persisted window is also the read's `active_since`, so the server sends
     the windowed answer (with its `scope` disclosure, which Board draws)
     instead of the whole Brain's. Keyed to the window CHOICE, not the clock,
     so the path is stable between renders; the moment captured here is a
     lower bound — older than the live window ever needs — and the board's
     own filter still applies the exact window client-side. 'all' reads
     unscoped, as the prototype then sent no `active_since` at all. */
  const windowKey = relevanceOf(board).window
  const since = useMemo(() => windowSince(windowKey), [windowKey])
  const read = useOpsWork({ conversation, activeSince: since })
  /* Part F applied: one unscoped read, each board narrowing it (scope.ts).
     The filter's gaps (unmatched ids, the read's own truncation) ride along
     for the board to say, never to hide. */
  const scope = useMemo(
    () => filterByScope(read.items, board.scope, read.overview?.omitted),
    [read.items, read.overview, board.scope],
  )

  const open = (id: string) => {
    setActive(id)
    try {
      storage?.setItem(ACTIVE_KEY, id)
    } catch { /* view preference only */ }
  }

  const change = (next: BoardDef[]) => {
    setBoards(next)
    saveBoards(next, storage)
  }

  const setLane = (lane: LaneBy) => {
    change(boards.map((b) => (b.id === board.id ? { ...b, lane } : b)))
  }

  const setScope = (text: string) => {
    const scoped = parseScopeInput(text)
    if (scoped === null && (board.scope ?? null) === null) return
    change(boards.map((b) => (b.id === board.id ? { ...b, scope: scoped } : b)))
  }

  const add = (scheme: SchemeId) => {
    const created = newBoard(boards, scheme)
    change([...boards, created])
    open(created.id)
    setAdding(false)
  }

  const remove = () => {
    if (board.builtIn) return
    change(boards.filter((b) => b.id !== board.id))
    open('sdlc')
  }

  const rename = (name: string) => {
    if (name === '' || name === board.name) return
    change(boards.map((b) => (b.id === board.id ? { ...b, name } : b)))
  }

  return (
    <div className="ops-surface">
      <nav className="ops-switch" aria-label="Boards">
        {boards.map((b) => (
          <button
            key={b.id}
            type="button"
            className={`ops-tab${b.id === board.id ? ' active' : ''}`}
            onClick={() => open(b.id)}
          >
            {b.name}
          </button>
        ))}
        <button type="button" className="ops-tab add" onClick={() => setAdding((v) => !v)}>
          + board
        </button>
        {adding ? (
          <span className="ops-add">
            {SCHEME_IDS.map((s) => (
              <button key={s} type="button" className="ops-tab" onClick={() => add(s)}>
                {SCHEMES[s].label}
              </button>
            ))}
          </span>
        ) : null}
        <span className="ops-tools">
          <label className="ops-lane-pick">
            lanes
            <select value={board.lane} onChange={(e) => setLane(e.target.value as LaneBy)}>
              {LANES.map((l) => (
                <option key={l.id} value={l.id}>{l.label}</option>
              ))}
            </select>
          </label>
          {!board.builtIn ? (
            <>
              <input
                className="ops-rename"
                defaultValue={board.name}
                key={board.id}
                aria-label="Board name"
                onBlur={(e) => rename(e.target.value.trim())}
              />
              <input
                className="ops-scope-edit"
                defaultValue={(board.scope?.conversations ?? []).join(' ')}
                key={`scope-${board.id}`}
                aria-label="Conversation scope: conversation ids, space separated; empty is the whole Brain"
                placeholder="scope: ent-… ent-… (empty = all)"
                onBlur={(e) => setScope(e.target.value)}
              />
              <button type="button" className="ops-tab" onClick={remove}>remove</button>
            </>
          ) : null}
        </span>
      </nav>
      <Board
        def={board}
        read={read}
        scope={scope}
        selected={selected}
        onSelect={setSelected}
        onInspect={onInspect}
        onDefChange={(next) => change(boards.map((b) => (b.id === next.id ? next : b)))}
      />
    </div>
  )
}
