import { useEffect, useRef, useState } from 'react'
import { score } from '../../composer/trigger'
import './slashPalette.css'

export interface SlashCommand {
  id: string
  name: string
  title: string
  note: string
  icon: string
  keywords?: string[]
}

export const SLASH_COMMANDS: SlashCommand[] = [
  {
    id: 'timer',
    name: '/timer',
    title: 'Timer',
    note: 'Pomodoro, Stopwatch, or Timebox helper',
    icon: '⏱',
    keywords: ['pomodoro', 'stopwatch', 'timebox', 'clock'],
  },
  {
    id: 'form',
    name: '/form',
    title: 'Forms',
    note: 'Interactive forms · feedback, poll, survey, custom',
    icon: '📋',
    keywords: ['poll', 'survey', 'feedback', 'input', 'questionnaire'],
  },
]

/** `/workflows` (with `/workflow` as its prefix alias): opens the dedicated
 *  selector for what the work is done under. Offered only where a composer has that
 *  selector (`selector`), so a palette without it never lists a command that
 *  could do nothing. */
export const WORKFLOW_SELECTOR: SlashCommand = {
  id: 'workflows',
  name: '/workflows',
  title: 'Workflows',
  note: 'Choose the Workflow this request is done under',
  icon: '↻',
  keywords: ['workflow', 'use', 'procedure', 'process'],
}

/** One row of the main palette. Workflows are a category, exactly like Forms;
 * individual Workflow records belong only in the dedicated surface. */
export type SlashItem = { kind: 'command'; cmd: SlashCommand }

/** The category rows matching what follows the `/`. */
export function slashItems(query: string, selector = false): SlashItem[] {
  return [
    ...SLASH_COMMANDS.filter((cmd) => matches(cmd, query)).map((cmd) => ({ kind: 'command' as const, cmd })),
    ...(selector && matches(WORKFLOW_SELECTOR, query) ? [{ kind: 'command' as const, cmd: WORKFLOW_SELECTOR }] : []),
  ]
}

export interface SlashPaletteProps {
  query: string
  onSelect: (commandId: string) => void
  /** the composer has the dedicated Workflow selector */
  selector?: boolean
  onDismiss: () => void
  bind: (handler: (e: React.KeyboardEvent) => boolean) => void
}

function matches(cmd: SlashCommand, q: string): boolean {
  if (!q) return true
  const clean = q.startsWith('/') ? q.slice(1).trim().toLowerCase() : q.trim().toLowerCase()
  if (!clean) return true
  if (cmd.id.toLowerCase().startsWith(clean)) return true
  if (cmd.name.toLowerCase().startsWith('/' + clean)) return true
  if (cmd.title.toLowerCase().startsWith(clean)) return true
  if (cmd.keywords?.some((k) => k.toLowerCase().startsWith(clean))) return true
  if (score(cmd.name, clean) !== null) return true
  if (score(cmd.title, clean) !== null) return true
  return false
}

export default function SlashPalette({ query, onSelect, selector, onDismiss, bind }: SlashPaletteProps) {
  const [at, setAt] = useState(0)
  const listRef = useRef<HTMLDivElement>(null)

  const filtered = slashItems(query, !!selector)
  const pick = (it: SlashItem) => onSelect(it.cmd.id)

  /* Back to the first row when the query changes. */
  useEffect(() => {
    setAt(0)
  }, [query, filtered.length])

  useEffect(() => {
    bind((e: React.KeyboardEvent) => {
      if (e.key === 'ArrowDown') {
        setAt((i) => (filtered.length ? (i + 1) % filtered.length : 0))
        return true
      }
      if (e.key === 'ArrowUp') {
        setAt((i) => (filtered.length ? (i - 1 + filtered.length) % filtered.length : 0))
        return true
      }
      if ((e.key === 'Enter' || e.key === 'Tab') && !e.shiftKey) {
        if (filtered[at]) {
          pick(filtered[at])
          return true
        }
      }
      if (e.key === 'Escape') {
        onDismiss()
        return true
      }
      return false
    })
  }, [bind, filtered, at, onSelect, onDismiss])

  useEffect(() => {
    listRef.current?.querySelector('.fc-slash-item.on')?.scrollIntoView({ block: 'nearest' })
  }, [at])

  return (
    <div className="fc-slash-menu" ref={listRef} role="listbox" aria-label="slash commands">
      <p className="fc-slash-head">Slash commands: Enter picks · Esc dismisses</p>
      {filtered.length === 0 ? (
        <div className="fc-slash-empty">No command matching /{query}</div>
      ) : (
        <div className="fc-slash-list">
          {filtered.map((it, i) => (
            <button
              key={it.cmd.id}
              type="button"
              className={'fc-slash-item' + (i === at ? ' on' : '')}
              data-cmd={it.cmd.id}
              role="option"
              aria-selected={i === at}
              onMouseEnter={() => setAt(i)}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => pick(it)}
            >
              <span className="fc-slash-icon" aria-hidden="true">{it.cmd.icon}</span>
              <div className="fc-slash-content">
                <div className="fc-slash-title-row">
                  <span className="fc-slash-cmd">{it.cmd.name}</span>
                  <span className="fc-slash-label">{it.cmd.title}</span>
                </div>
                <span className="fc-slash-desc">{it.cmd.note}</span>
              </div>
            </button>
          ))}
        </div>
      )}
    </div>
  )
}
