import { useEffect, useMemo, useRef, useState } from 'react'
import type { Id } from '../../api'
import type { Use } from '../../composer/draft'
import { getJson } from '../conversation/facts'
import { chosenWorkflow, withWorkflow } from './selection'
import type { WorkflowRow } from './workflows'

/* THE DEDICATED WORKFLOW SURFACE. The toolbar's Workflow control and the
 * `/workflows` (`/workflow`) category both open this one component. It reads
 * the Brain rather than carrying a catalogue: standing Workflow Kinds are
 * identified by their declared `activities` input, and each entry supplies
 * its own name, description and steps.
 *
 * This is intentionally not the old generic Use picker. Instructions,
 * Decisions, Disciplines and other governed material never appear here. */

interface GovernedRow {
  entry: Id
  kind: string
  summary: string
  secondary?: string
  governs?: boolean
}

interface KindRow {
  kind: string
  form?: Record<string, { input?: string }> | null
}

interface EntryDetail {
  missing?: boolean
  kind?: string | null
  body?: Record<string, unknown>
}

interface ContextComponent { entry?: Id | null; source_id?: Id | null; kind?: string | null }

const text = (v: unknown) => typeof v === 'string' ? v.trim() : ''

function activityFields(kinds: KindRow[]): Map<string, string[]> {
  const out = new Map<string, string[]>()
  for (const k of kinds) {
    const fields = Object.entries(k.form ?? {})
      .filter(([, spec]) => spec?.input === 'activities')
      .map(([field]) => field)
    if (fields.length) out.set(k.kind, fields)
  }
  return out
}

/** At most this many characters stand for one step that has no short key. */
const STEP_LEAD = 24

/** A step's short name: its recorded `key` ("plan", "review"), else the
 *  first words of what it says, cut at a word. Never the whole instruction:
 *  the row summarises the steps, the Workflow itself holds them. */
export function stepName(r: Record<string, unknown>): string {
  const key = text(r.key)
  if (key) return key
  const what = text(r.what).replace(/\s+/g, ' ')
  if (what.length <= STEP_LEAD) return what
  const cut = what.slice(0, STEP_LEAD + 1)
  const at = cut.lastIndexOf(' ')
  return (at > 8 ? cut.slice(0, at) : what.slice(0, STEP_LEAD)).replace(/[\s,.;:]+$/, '') + '…'
}

function stepsOf(detail: EntryDetail | null, fields: string[]): string[] {
  const out: string[] = []
  for (const field of fields) {
    const rows = detail?.body?.[field]
    if (!Array.isArray(rows)) continue
    for (const row of rows) {
      if (!row || typeof row !== 'object') continue
      const said = stepName(row as Record<string, unknown>)
      if (said) out.push(said)
    }
  }
  return out
}

/** The one line a row shows for its steps. */
export function stepSummary(steps: string[] | undefined): string {
  return steps?.length ? steps.join(' · ') : 'No steps recorded.'
}

export function workflowRows(
  rows: GovernedRow[],
  kinds: KindRow[],
  details: Record<Id, EntryDetail | null>,
): WorkflowRow[] {
  const fields = activityFields(kinds)
  return rows
    .filter((r) => fields.has(r.kind) && r.governs !== false && !!r.summary.trim())
    .map((r) => ({
      entry: r.entry,
      name: r.summary.trim(),
      description: text(r.secondary),
      steps: stepsOf(details[r.entry] ?? null, fields.get(r.kind) ?? []),
      kind: r.kind,
    }))
}

/** The standing rows of one Workflow Kind. */
export function workflowsPath(kind: string): string {
  return '/fluid/api/governed?state=standing&limit=200&kind=' + encodeURIComponent(kind)
}

function defaultContextPath(conversation: Id | null, participant: Id | null, persona: Id | null): string {
  const q = new URLSearchParams()
  if (conversation) q.set('conversation', conversation)
  if (participant) q.set('participant', participant)
  if (persona) q.set('persona', persona)
  // `/api/context` is the server's composition read. `work` makes Brain-scope
  // requests answer too; it does not write or run anything.
  q.set('work', 'Workflow selection')
  return '/api/context?' + q.toString()
}

export default function WorkflowSelector({ use, conversation, participant, persona, onChange, onDone }: {
  use: Use | undefined
  conversation: Id | null
  participant?: Id | null
  persona?: Id | null
  onChange: (use: Use | undefined) => void
  onDone: () => void
}) {
  const [query, setQuery] = useState('')
  const [rows, setRows] = useState<WorkflowRow[] | null>(null)
  const [defaults, setDefaults] = useState<Set<Id>>(new Set())
  const [why, setWhy] = useState<string | null>(null)
  const root = useRef<HTMLDivElement>(null)

  useEffect(() => {
    let live = true
    void getJson<{ kinds: KindRow[] }>('/fluid/api/governance/authoring').then(async (authoring) => {
      const declared = activityFields(authoring.kinds)
      /* One read per declared Workflow Kind, so other standing material can
         never crowd Workflows out of the page. */
      const pages = await Promise.all([...declared.keys()].map((kind) =>
        getJson<{ groups: Record<string, GovernedRow[]> }>(workflowsPath(kind))))
      const candidates = pages.flatMap((p) => p.groups?.standing ?? [])
        .filter((r) => declared.has(r.kind) && r.governs !== false)
      const detailRows = await Promise.all(candidates.map(async (r) => {
        try { return [r.entry, await getJson<EntryDetail>('/api/entries/' + encodeURIComponent(r.entry))] as const }
        catch { return [r.entry, null] as const }
      }))
      if (!live) return
      setRows(workflowRows(candidates, authoring.kinds, Object.fromEntries(detailRows)))
    }).catch((e: Error) => live && setWhy(e.message))

    void getJson<{ components?: ContextComponent[] }>(defaultContextPath(
      conversation,
      participant ?? null,
      persona ?? null,
    )).then((answer) => {
      if (!live) return
      setDefaults(new Set((answer.components ?? [])
        .map((c) => c.entry ?? c.source_id)
        .filter((id): id is Id => !!id)))
    }).catch(() => { /* The catalogue remains usable; no default is invented. */ })
    return () => { live = false }
  }, [conversation, participant, persona])

  const shown = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return rows ?? []
    return (rows ?? []).filter((r) => [r.name, r.description ?? '', ...(r.steps ?? [])].join(' ').toLowerCase().includes(q))
  }, [rows, query])
  const selected = chosenWorkflow(use)
  const mode = use?.workflowChoice ?? (selected ? 'explicit' : 'automatic')

  const choose = (choice: WorkflowRow | 'automatic') => {
    onChange(withWorkflow(use, choice))
    onDone()
  }

  const keys = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.nativeEvent.isComposing) return
    if (e.key === 'Escape') { e.preventDefault(); onDone(); return }
    const field = root.current?.querySelector('input') ?? null
    const choices = [...(root.current?.querySelectorAll<HTMLButtonElement>('[data-workflow-choice]') ?? [])]
    const at = choices.indexOf(document.activeElement as HTMLButtonElement)
    if (e.key === 'Enter' && document.activeElement === field) {
      /* Nothing typed: Enter keeps what is chosen (opening the chip to
         inspect it and pressing Enter must not reset it). Typed: the first
         match. */
      const current = !field?.value.trim() ? choices.find((c) => c.getAttribute('aria-pressed') === 'true') : undefined
      const pick = current ?? choices[0]
      if (pick) { e.preventDefault(); pick.click() }
      return
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return
    if (!choices.length) return
    e.preventDefault()
    const next = e.key === 'ArrowDown' ? (at < 0 ? 0 : (at + 1) % choices.length) : at <= 0 ? -1 : at - 1
    if (next < 0) field?.focus()
    else choices[next].focus()
  }

  const defaultNames = (rows ?? []).filter((r) => defaults.has(r.entry)).map((r) => r.name)
  return (
    <div ref={root} className="fc-workflow-select" role="dialog" aria-label="Choose a Workflow" onKeyDown={keys}>
      <div className="fc-workflow-head">
        <span className="fc-workflow-heading">Workflows</span>
        <span className="fw-meta">Choose how this request is carried out</span>
      </div>
      <input autoFocus value={query} onChange={(e) => setQuery(e.target.value)}
        placeholder="Find a Workflow…" aria-label="Find a Workflow" />
      {why && <p className="fw-error" role="alert">{why}</p>}
      {!rows && !why && <p className="fw-meta fc-workflow-loading">Reading Workflows from this Brain…</p>}
      <ul aria-label="Workflow choices">
        {!query && <>
          <li>
            <button data-workflow-choice="automatic" className={mode === 'automatic' ? 'on' : ''}
              aria-pressed={mode === 'automatic'} onClick={() => choose('automatic')}>
              <span className="fc-workflow-name">{mode === 'automatic' ? '✓ ' : ''}Automatic / default</span>
              <span className="fw-meta">Use today’s server choice{defaultNames.length ? `: ${defaultNames.join(', ')}` : '; no applicable default is recorded here'}</span>
            </button>
          </li>
        </>}
        {shown.map((r) => {
          const on = mode === 'explicit' && selected === r.entry
          const stepWords = stepSummary(r.steps)
          return <li key={r.entry}>
            <button data-workflow-choice={r.entry} data-workflow={r.entry} className={on ? 'on' : ''}
              aria-pressed={on} onClick={() => choose(r)}>
              <span className="fc-workflow-name">{on ? '✓ ' : ''}{r.name}{defaults.has(r.entry) ? <em>Default here</em> : null}</span>
              <span className="fc-workflow-description">{r.description || 'No description recorded.'}</span>
              <span className="fw-meta fc-workflow-steps">{stepWords}</span>
            </button>
          </li>
        })}
      </ul>
      {rows && shown.length === 0 && <p className="fw-meta fc-workflow-loading">No Workflow matches “{query}”.</p>}
      <p className="fw-meta fc-workflow-keys">↑↓ move · Enter choose · Esc close</p>
    </div>
  )
}
