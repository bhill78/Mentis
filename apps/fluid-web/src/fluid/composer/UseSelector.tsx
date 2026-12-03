import { useEffect, useMemo, useState } from 'react'
import type { Use } from '../../composer/draft'
import { carriesActivities, usable } from '../../composer/Use'
import { getJson } from '../conversation/facts'
import { useDebounced } from './useDebounced'
import { chosenWorkflow, grouped, narrowed, toggled, withWorkflow, type Row } from './selection'

/* THE ONE SELECTOR FOR WHAT THIS WORK IS DONE UNDER, opened by the "Use…"
 * button and by typing `/workflow` -- one component, one code path, one read.
 *
 * WHAT IT OFFERS is what Use… always offered: standing material whose Kind
 * directs work (`usable`), from the governed register. Workflows (Kinds that
 * declare activities, `carriesActivities`) come first and are one choice --
 * "Default" names none, which is today's behaviour; the rest follow, toggled
 * as before. Choosing a Workflow (or Default) is done, so it closes and hands
 * the keyboard back to the words; toggling other material keeps it open.
 *
 * KEYS: typing searches; ↓/↑ move between the search and the rows; Enter on
 * the search chooses the first matching row not already chosen (never
 * Default, never a removal); Enter on a row chooses or toggles it; Esc closes
 * (the Float around it). */

type GovernedRow = Row

export default function UseSelector({ use, onChange, onDone }: {
  use: Use | undefined
  onChange: (use: Use | undefined) => void
  /** a Workflow (or Default) was chosen: the selector's work is done */
  onDone?: () => void
}) {
  const [q, setQ] = useState('')
  const [rows, setRows] = useState<GovernedRow[] | null>(null)
  /** the search the rows held answer ('' for none) */
  const [answered, setAnswered] = useState<string | null>(null)
  const [procedural, setProcedural] = useState<Set<string>>(new Set())
  const [why, setWhy] = useState<string | null>(null)
  /* ONE ASK PER TYPING PAUSE (stage 1c): the search goes out once the words
     hold still, and the Kinds that direct work -- which no search changes --
     are read once per opening, not again with every word. */
  const asked = useDebounced(q.trim())
  const [kinds, setKinds] = useState<Promise<{ kinds: Parameters<typeof usable>[1] }> | null>(null)
  useEffect(() => { setKinds(getJson<{ kinds: Parameters<typeof usable>[1] }>('/fluid/api/governance/authoring')) }, [])
  useEffect(() => {
    if (!kinds) return
    let live = true
    void Promise.all([
      kinds,
      getJson<{ groups: Record<string, GovernedRow[]> }>('/fluid/api/governed?state=standing&limit=200' + (asked ? '&q=' + encodeURIComponent(asked) : '')),
    ])
      .then(([k, g]) => {
        if (!live) return
        setProcedural(carriesActivities(k.kinds))
        setRows(usable(g.groups.standing ?? [], k.kinds) as GovernedRow[])
        setAnswered(asked)
      })
      .catch((e: Error) => live && setWhy(e.message))
    return () => { live = false }
  }, [asked, kinds])

  /* WHAT IS SHOWN MATCHES WHAT IS TYPED, AT ONCE. The register is asked
     only once typing pauses, so until it answers for these words the rows
     held are narrowed here (`narrowed`) -- otherwise Enter straight after
     typing chose from the list before the words (found by the browser check). */
  const shown = useMemo(() => narrowed(rows ?? [], q.trim(), answered), [rows, q, answered])
  const { workflows, other } = useMemo(() => grouped(shown, procedural), [shown, procedural])
  const chosen = use?.governed ?? []
  const workflow = chosenWorkflow(use)
  const pickWorkflow = (r: GovernedRow | null) => {
    onChange(withWorkflow(use, r && r.entry !== workflow ? { entry: r.entry, name: r.summary } : null))
    onDone?.()
  }

  const keys = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.nativeEvent.isComposing) return
    const field = e.currentTarget.querySelector('input')
    const list = [...e.currentTarget.querySelectorAll<HTMLButtonElement>('li button')]
    const at = list.indexOf(document.activeElement as HTMLButtonElement)
    // Enter on the search ADDS the first row not yet chosen; it never removes
    // one (found by the independent review: it toggled an already-chosen row),
    // and never picks Default, which would clear the Workflow.
    if (e.key === 'Enter' && document.activeElement === field) {
      e.preventDefault()
      list.find((b) => b.getAttribute('aria-pressed') !== 'true' && !b.dataset.default)?.click()
      return
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return
    if (!list.length) return
    e.preventDefault()
    const next = e.key === 'ArrowDown' ? (at < 0 ? 0 : (at + 1) % list.length) : at <= 0 ? -1 : at - 1
    if (next < 0) field?.focus()
    else list[next].focus()
  }

  const matched = !rows || shown.length > 0
  return (
    <div className="fc-use" onKeyDown={keys} data-selector="use">
      <input autoFocus placeholder="Use… a Workflow or other material" aria-label="Find a Workflow or record to work under"
        value={q} onChange={(e) => setQ(e.target.value)} />
      {why && <p className="fw-meta">{why}</p>}
      {rows && !matched && <p className="fw-meta">No established record directs work{q ? ' by that name' : ''}.</p>}
      {rows && (workflows.length > 0 || !q) && (
        <>
          <p className="fw-meta fc-use-group" id="fc-use-workflows">Workflow</p>
          <ul aria-labelledby="fc-use-workflows">
            {!q && (
              <li>
                <button aria-pressed={!workflow} className={!workflow ? 'on' : ''} data-default="1" onClick={() => pickWorkflow(null)}>
                  {!workflow ? '✓ ' : ''}Default <span className="fw-meta">no Workflow named; as today</span>
                </button>
              </li>
            )}
            {workflows.map((r) => {
              const on = r.entry === workflow
              return (
                <li key={r.entry}>
                  <button aria-pressed={on} className={on ? 'on' : ''} data-workflow={r.entry} onClick={() => pickWorkflow(r)}>
                    {on ? '✓ ' : ''}{r.summary} <span className="fw-meta">{r.kind}</span>
                  </button>
                </li>
              )
            })}
          </ul>
        </>
      )}
      {other.length > 0 && (
        <>
          <p className="fw-meta fc-use-group" id="fc-use-other">Also directs work</p>
          <ul aria-labelledby="fc-use-other">
            {other.map((r) => {
              const on = chosen.includes(r.entry)
              return (
                <li key={r.entry}>
                  <button aria-pressed={on} className={on ? 'on' : ''} onClick={() => onChange(toggled(use, r))}>
                    {on ? '✓ ' : ''}{r.summary} <span className="fw-meta">{r.kind}</span>
                  </button>
                </li>
              )
            })}
          </ul>
        </>
      )}
    </div>
  )
}
