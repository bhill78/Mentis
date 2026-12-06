/* THE NEEDS YOU INBOX'S OWN LOGIC (owner direction 2026-12-04): what the
 * compact inbox draws, decided here without React so it can be tested alone.
 *
 * ONE ROW PER DECISION, not per form. A form of six questions is six
 * decisions, each answered on its own (the record already closes each
 * question by its own reply, `chose.expectation`). Each is said by its
 * author's one-line `presentation.summary` (else the question's first
 * sentence), listed under its `presentation.group` (else the Conversation it
 * was asked in), with the author's `presentation.recommended` answer and why.
 * A group lists related decisions; it never makes them one answer.
 *
 * PROGRESS IS THE OWNER'S, KEPT BESIDE THE BRAIN (`/fluid/api/needs-you/
 * progress`, current owner state, never the record): a draft choice or
 * words, a deferral, a selection, and which Conversation discusses the queue,
 * a group or one decision. Leaving and coming back finds it as it was, on any
 * page or browser of this Brain.
 *
 * COPY IS ONE TEXT: every selected decision (or the whole queue) with its
 * question, explanation, options and their consequences, the recommendation
 * and why, what it applies to, the steps, its references and where it was
 * asked -- enough to discuss it anywhere without opening Mentis. The same
 * text is what "Discuss with an agent" puts into the Conversation it opens. */
import type { Ask, Group as Form } from '../../experimental/decisions'
import type { LadderAdoptionRequest } from '../../fluid/governance/ladderTypes'
import type { NeedsItem } from '../../needsItems'
import { fluidFetch } from '../../fluid/http'
import { CLIENT_HEADERS } from '../../api'

/** One decision the owner is asked, as the inbox draws it. */
export interface Decision {
  /** the question's own expectation id: what an answer closes */
  id: string
  ask: Ask
  /** the form (or lone ask) it belongs to, as answering needs it */
  form: Form
  item: NeedsItem
  summary: string
  group: string
  recommended: { answer: string; because: string | null; option: number | null } | null
  /** what answering it takes: a choice, words, or (an adoption request) Adopt or Decline */
  control: 'choice' | 'text' | 'adopt'
  /** an adoption request's card (`/api/ladder/adoption`), where this decision is one */
  adoption?: AdoptionCard | null
}

/** What the inbox reads of an adoption request's card, and its presentation. */
export type AdoptionCard = LadderAdoptionRequest & {
  presentation?: { summary?: string; group?: string; recommended?: { answer: string; because: string } } | null
}

/** An adoption request's two answers, as the Brain's own decision card offers them. */
export const ADOPT_OPTIONS = (kind: string) => [
  { label: 'Adopt', consequence: `It takes effect as a standing ${kind.replace(/[-_]/g, ' ')}.` },
  { label: 'Decline', consequence: 'It stays recorded as experience, with your reason.' },
]

/** A decision of an adoption request, from its card. */
export function adoptionDecision(ask: Ask, card: AdoptionCard, form: Form, item: NeedsItem): Decision {
  const p = card.presentation ?? {}
  const options = ADOPT_OPTIONS(card.kind)
  const r = p.recommended
  const i = r ? options.findIndex((o) => fold(o.label) === fold(r.answer)) : -1
  return {
    id: ask.id, form, item, adoption: card,
    ask: { ...ask, question: ask.question ?? `Adopt this ${card.kind.replace(/[-_]/g, ' ')}: “${firstSentence(card.wording.proposed, 300)}”`, options },
    summary: (p.summary ?? '').trim() || `Adopt: ${firstSentence(card.wording.proposed, 110)}`,
    group: (p.group ?? '').trim() || 'Governance to adopt',
    recommended: r ? { answer: options[i]?.label ?? r.answer, because: r.because ?? null, option: i >= 0 ? i : null } : null,
    control: 'adopt',
  }
}

export interface Progress {
  option?: number | null
  text?: string
  deferred?: boolean
  selected?: boolean
  at?: number
}

export interface Kept {
  decisions: Record<string, Progress>
  discussions: Record<string, { conversation: string; at: number }>
  unreadable?: string
}

export const EMPTY_KEPT: Kept = { decisions: {}, discussions: {} }

const fold = (s: string) => s.normalize('NFKC').toLocaleLowerCase().trim()

/** The first sentence of a text, at most `max` characters, ending on a word. */
export function firstSentence(text: string, max = 140): string {
  const t = text.replace(/\s+/g, ' ').trim()
  const m = /^(.+?[.?!])(\s|$)/.exec(t)
  const s = m ? m[1] : t
  if (s.length <= max) return s
  const cut = s.slice(0, max)
  const at = cut.lastIndexOf(' ')
  return (at > max / 2 ? cut.slice(0, at) : cut).replace(/[\s,;:]+$/, '') + '…'
}

/** What the decision is, in one line. */
export function summaryOf(ask: Ask): string {
  const p = ask.presentation as (Record<string, unknown> | null | undefined)
  const said = typeof p?.summary === 'string' ? (p.summary as string).trim() : ''
  if (said) return said
  return firstSentence(ask.question || ask.because || 'A decision')
}

/** The group it is listed under. */
export function groupOf(ask: Ask, item: Pick<NeedsItem, 'conversation_name'>): string {
  const p = ask.presentation as (Record<string, unknown> | null | undefined)
  const said = typeof p?.group === 'string' ? (p.group as string).trim() : ''
  return said || (item.conversation_name ? item.conversation_name.trim() : '') || 'Other decisions'
}

/** The author's recommendation, matched to an option by its label. */
export function recommendedOf(ask: Ask): Decision['recommended'] {
  const p = ask.presentation as (Record<string, unknown> | null | undefined)
  const r = p?.recommended as { answer?: unknown; because?: unknown } | undefined
  if (!r || typeof r.answer !== 'string' || !r.answer.trim()) return null
  const answer = r.answer.trim()
  const i = (ask.options ?? []).findIndex((o) => fold(o.label) === fold(answer))
  return { answer, because: typeof r.because === 'string' ? r.because.trim() : null, option: i >= 0 ? i : null }
}

/** Whether a recommendation can be approved as it stands: an option to choose, or words to send. */
export const approvable = (d: Decision): boolean =>
  !!d.recommended && (d.recommended.option !== null || d.control === 'text')
    && !(d.ask.options ?? []).some((o) => !!o.per_finding || !!o.selections)
    /* adopting with a falsifier owed, or declining (a reason is owed), is done one by one */
    && !(d.control === 'adopt' && (d.recommended.option !== 0 || !!d.adoption?.expects_falsifier))

/** Every open decision of these items, from their forms as read. Each item's
 *  questions keep their order; items keep the list's order. */
export function decisionsOf(items: NeedsItem[], formsOf: (it: NeedsItem) => Form[] | null,
  adoptionOf: (ask: string) => AdoptionCard | null = () => null): Decision[] {
  const out: Decision[] = []
  const seen = new Set<string>()
  for (const it of items) {
    if (it.kind !== 'decision') continue
    const forms = formsOf(it)
    if (!forms) continue
    for (const form of forms) {
      for (const ask of form.asks) {
        if (!it.asks.includes(ask.id) || seen.has(ask.id)) continue
        if (ask.response_present || ask.withdrawn || ask.lapsed) continue
        seen.add(ask.id)
        const card = adoptionOf(ask.id)
        if (card) { out.push(adoptionDecision(ask, card, form, it)); continue }
        out.push({
          id: ask.id, ask, form, item: it,
          summary: summaryOf(ask),
          group: groupOf(ask, it),
          recommended: recommendedOf(ask),
          control: (ask.options ?? []).length >= 2 ? 'choice' : 'text',
        })
      }
    }
  }
  return out
}

/** Decisions by group, groups in the order their first decision is listed. */
export function grouped(ds: Decision[]): { name: string; decisions: Decision[] }[] {
  const by = new Map<string, Decision[]>()
  for (const d of ds) {
    const k = d.group
    if (!by.has(k)) by.set(k, [])
    by.get(k)!.push(d)
  }
  return [...by.entries()].map(([name, decisions]) => ({ name, decisions }))
}

/** "3 decisions in 2 groups", "1 decision". */
export function countWords(ds: Decision[], deferred = 0): string {
  const n = ds.length
  const g = new Set(ds.map((d) => d.group)).size
  const head = `${n} decision${n === 1 ? '' : 's'}` + (g > 1 ? ` in ${g} groups` : '')
  return deferred ? `${head} · ${deferred} deferred` : head
}

/* ------------------------------------------------------------------ copy */

const refLine = (r: Record<string, unknown> | null | undefined): string | null => {
  if (!r || typeof r !== 'object') return null
  const label = typeof r.label === 'string' ? r.label : ''
  const id = r.kind === 'record' ? r.id : r.kind === 'commit' ? `${r.repository} ${String(r.sha).slice(0, 12)}` : r.kind === 'url' ? r.url : null
  return [label, id ? `(${id})` : null].filter(Boolean).join(' ') || null
}

/** One decision as text, for copying or for an agent to read. */
export function decisionText(d: Decision, n: number | null, kept?: Progress): string {
  const p = (d.ask.presentation ?? {}) as Record<string, unknown>
  const lines: string[] = []
  lines.push(`### ${n !== null ? `${n}. ` : ''}${d.summary}`)
  lines.push('')
  lines.push(`**Question:** ${(d.ask.question ?? d.summary).trim()}`)
  if (d.ask.because) lines.push('', `**Why it is asked:** ${d.ask.because.trim()}`)
  const opts = d.ask.options ?? []
  if (opts.length) {
    lines.push('', '**Options:**')
    opts.forEach((o, i) => {
      const rec = d.recommended?.option === i ? ' **(recommended)**' : ''
      lines.push(`- ${String.fromCharCode(65 + i)}. ${o.label}${rec}${o.consequence ? ` — ${o.consequence}` : ''}`)
    })
  } else {
    lines.push('', '**Answer:** in your own words.')
  }
  if (d.recommended) {
    lines.push('', `**Recommended:** ${d.recommended.answer}${d.recommended.because ? ` — ${d.recommended.because}` : ''}`)
  }
  if (typeof p.scope === 'string' && p.scope.trim()) lines.push('', `**What it decides:** ${p.scope.trim()}`)
  if (typeof p.applies_when === 'string' && p.applies_when.trim()) lines.push(`**Applies when:** ${p.applies_when.trim()}`)
  if (Array.isArray(p.steps) && p.steps.length) {
    lines.push('', '**Steps:**')
    ;(p.steps as unknown[]).forEach((s, i) => lines.push(`${i + 1}. ${String(s)}`))
  }
  const refs = [refLine(p.primary as Record<string, unknown>), ...((p.supporting as Record<string, unknown>[] | undefined) ?? []).map(refLine)].filter(Boolean)
  if (refs.length) lines.push('', `**Evidence:** ${refs.join('; ')}`)
  const where = [d.item.conversation_name ? `in “${d.item.conversation_name}”` : null,
    d.item.post_number != null ? `post #${d.item.post_number}` : null,
    d.item.asked_by_name ? `asked by ${d.item.asked_by_name.replace(/^@?/, '@')}` : null].filter(Boolean).join(', ')
  lines.push('', `*Decision ${d.id}${where ? `, ${where}` : ''}.*`)
  if (kept?.deferred) lines.push('*You deferred this one.*')
  if (kept && (kept.option != null || kept.text)) {
    const chosen = kept.option != null ? opts[kept.option]?.label : null
    lines.push(`*Your draft: ${[chosen, kept.text].filter(Boolean).join(' — ')}*`)
  }
  return lines.join('\n')
}

/** Every decision given, grouped, as one text. */
export function queueText(ds: Decision[], kept: Kept, title = 'Decisions waiting for the owner'): string {
  const out: string[] = [`# ${title}`, '', `${countWords(ds)}. Each is answered on its own.`]
  let n = 0
  for (const g of grouped(ds)) {
    out.push('', `## ${g.name}`, '')
    for (const d of g.decisions) {
      n += 1
      out.push(decisionText(d, n, kept.decisions[d.id]), '')
    }
  }
  return out.join('\n').replace(/\n{3,}/g, '\n\n').trim() + '\n'
}

/** What the owner asks the agent, under the context, when discussing. */
export function discussAsk(ds: Decision[]): string {
  return ds.length === 1
    ? 'Help me decide this. Explain what it means in practice, answer my questions, and tell me if anything already settles it. When I tell you my answer, repeat it back exactly as I should record it.'
    : `Walk me through these ${ds.length} decisions one at a time, starting with the first. For each, explain what it means in practice and answer my questions. When I give an answer, repeat it back exactly as I should record it, then go on to the next. At the end, list every answer I gave.`
}

/* -------------------------------------------------------------- progress */

export const PROGRESS_PATH = '/fluid/api/needs-you/progress'

export async function readKept(): Promise<Kept> {
  const r = await fluidFetch(PROGRESS_PATH, { headers: CLIENT_HEADERS })
  const got = await r.json().catch(() => null)
  if (!r.ok || !got) throw new Error(got?.error ?? (r.statusText || String(r.status)))
  return { decisions: got.decisions ?? {}, discussions: got.discussions ?? {}, unreadable: got.unreadable }
}

/** What is sent for one decision: its progress without `at`, which the server sets when it keeps it. */
export function sendable(p: Progress | null): Progress | null {
  if (p === null) return null
  const { at: _at, ...rest } = p
  return rest
}

export async function keep(change: { decisions?: Record<string, Progress | null>; discussions?: Record<string, string | null> }): Promise<Kept> {
  const body = change.decisions
    ? { ...change, decisions: Object.fromEntries(Object.entries(change.decisions).map(([id, p]) => [id, sendable(p)])) }
    : change
  const r = await fluidFetch(PROGRESS_PATH, {
    method: 'POST',
    headers: { ...CLIENT_HEADERS, 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  })
  const got = await r.json().catch(() => null)
  if (!r.ok || !got || got.error) throw new Error(got?.error ?? (r.statusText || String(r.status)))
  return { decisions: got.decisions ?? {}, discussions: got.discussions ?? {} }
}

/** Drop what is kept for decisions no longer asked (answered or withdrawn anywhere). */
export function staleOf(kept: Kept, open: Set<string>): string[] {
  return Object.keys(kept.decisions).filter((id) => !open.has(id))
}
