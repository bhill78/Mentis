/* ------------------------------------------------------------------------ *
 * CARD INSPECTOR LOGIC (Part B). Pure projections of WorkDetail for
 * Inspector.tsx: active/wait timing (only when the record supports it),
 * runtime words per execution, open decisions, forward lineage and what the
 * record left unsaid. No React here — the same pure-logic/rendering split
 * as columns.ts and boards.ts (Part A): this is the part directly unit
 * tested; Inspector.tsx's rendering is typechecked only.
 * ------------------------------------------------------------------------ */
import type { Agent, Decision, WorkDetail } from '../work/contract'
import { agoWords, SCHEMES, waitColumnOf } from './columns'

export interface TimingLine {
  label: string
  tone?: 'attention' | 'live' | 'fail' | 'dim'
  hint: string
  /** "Ns/m/h/d" since the newest recorded act, or null when the record gave
   *  no timestamp to say it from — timing is then said unsupported, never
   *  guessed from anything else. */
  ago: string | null
}

/** Active-vs-wait timing, built on the SAME classification the wait-state
 *  triage board uses (`waitColumnOf`) — one rule for what "active" means,
 *  not a second guess at it. */
export function timingOf(item: WorkDetail, now: number = Date.now()): TimingLine {
  const id = waitColumnOf(item)
  const column = SCHEMES.wait.columns.find((c) => c.id === id)
  return {
    label: column?.label ?? 'Unknown',
    tone: column?.tone,
    hint: column?.hint ?? 'Not enough record to say what it waits for',
    ago: agoWords(item.last_activity_at, now),
  }
}

export interface RuntimeLine {
  key: string
  task: string | null
  summary: string | null
  /** The record's own runtime/model word (e.g. "claude/claude-fable-5"), or
   *  null where the execution reported none — said as unreported, never
   *  inferred from the agent or anything else. */
  runtime: string | null
  state: string
  exitCode: number | null
}

export interface RuntimeGroup {
  agent: string
  stateWords: string
  executions: RuntimeLine[]
}

/** One line per execution, carrier first (the contract's own agent order),
 *  for every agent — runtime/model is the one field the Work drawer leaves
 *  unshown; this is the only place that draws it. */
export function runtimeLines(agents: Agent[]): RuntimeGroup[] {
  return agents.map((agent) => ({
    agent: agent.alias ? `@${agent.alias.replace(/^@/, '')}` : 'Agent unknown',
    stateWords: agent.state_words,
    executions: agent.executions.map((e, i) => ({
      key: e.execution ?? `${e.expectation}-${i}`,
      task: e.task,
      summary: e.summary,
      runtime: e.runtime,
      state: e.state,
      exitCode: e.exit_code,
    })),
  }))
}

/** Unanswered decisions only — the same "owed" distinction the Work drawer
 *  makes, never flattening answered and open together. */
export function openDecisions(decisions: Decision[]): Decision[] {
  return decisions.filter((d) => !d.answered)
}

/* ---------------------------- how it is shown ---------------------------- *
 * The prototype opens a card into a SLIDE-OVER beside the board, not over it
 * (preserved behaviour: "Cards open a slide-over inspector with status,
 * timing, execution and decision evidence", app.js:2822 — ent-1c3f27a7f887).
 * The owner's correction says the same in their own words: a full-screen
 * inspector "must not be the default desktop behaviour", and is for "a narrow
 * mobile display or when explicitly requested" (ent-93530d9fbc43 §2).
 *
 * So one rule, here, pure and tested: the desktop default is bounded; the
 * reader's own Expand control is the only thing that asks for full screen;
 * and the narrow-display case is NOT decided here — `DrawerShell`'s existing
 * `(max-width: 600px)` rule already makes every drawer in the app a sheet
 * there, and this must not second-guess it.
 * ------------------------------------------------------------------------ */
export interface Presentation {
  /** What `DrawerShell` is asked for: true is the modal full-screen sheet,
   *  false the bounded slide-over (which it still makes a sheet below 600px). */
  sheet: boolean
  /** True while the board must give up exactly the strip the slide-over lies
   *  over, so no column is hidden behind it and the surrounding cards stay
   *  in sight. False when nothing is open, and false for the sheet, which
   *  covers the board anyway. */
  insetBoard: boolean
  /** The control's words and what it says it is now. */
  expandLabel: string
  expandPressed: boolean
}

export function presentationOf(showing: boolean, expanded: boolean): Presentation {
  const sheet = showing && expanded
  return {
    sheet,
    insetBoard: showing && !expanded,
    expandLabel: expanded ? 'Narrow' : 'Expand',
    expandPressed: expanded,
  }
}

export interface LineageNote { id: string; kind: string | null; at: string | null }

/** Later records that regard this work (`later_findings`) — read-only
 *  lineage forward from this card, never a status change. */
export function laterFindings(item: WorkDetail): LineageNote[] {
  return (item.later_findings ?? []).map((f) => ({ id: f.id, kind: f.kind, at: f.at }))
}

/** Everything the record left unsaid, named rather than silently omitted:
 *  what "completes when" meant, why a stage/workflow/replies count is
 *  unknown, and which executions carry no runtime word. Empty when the
 *  record answered everything this card draws. */
export function missingNotes(item: WorkDetail): string[] {
  const notes: string[] = []
  if (item.completes_when === null && item.completes_when_why) {
    notes.push(`Completes when: ${item.completes_when_why}`)
  }
  if (item.why_unknown) notes.push(item.why_unknown)
  if (item.workflow?.why_unknown) notes.push(`Workflow: ${item.workflow.why_unknown}`)
  if (item.replies === null) notes.push('Reply count not reported')
  const unreported = item.agents_detail.flatMap((a) => a.executions)
    .filter((e) => e.runtime === null).length
  if (unreported > 0) {
    notes.push(`${unreported} execution${unreported === 1 ? '' : 's'} with no runtime reported`)
  }
  return notes
}
