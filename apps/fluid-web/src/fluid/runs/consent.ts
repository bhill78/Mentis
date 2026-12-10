/* HISTORICAL RUN CONSENT AND EXECUTION MODE FORMATTING.
 *
 * Mentis no longer approves individual runtime commands or offers active
 * Permission Mode controls. This module keeps the read-only formatters for
 * Execution Mode (`executionLine`) and historical recorded consent/operations
 * (`consentLine`, `BY_WORDS`, `ConsentRead`), plus directory helpers. */

import type { RunConsent } from '../../composer/execution'

const MODE_LABELS: Record<string, string> = {
  ask: 'Recorded preference: ask',
  task: 'Recorded preference: task',
  deny: 'Recorded preference: deny',
  all: 'Recorded preference: all',
}

/** Historical consent line for reading past runs. */
export function consentLine(c: RunConsent): string {
  const label = c.label || MODE_LABELS[c.mode] || MODE_LABELS.ask
  const n = c.workspaces?.length ?? 0
  return [label, c.mode !== 'ask' && n ? `${n} workspace${n === 1 ? '' : 's'}` : null].filter(Boolean).join(' · ')
}

/** Who answered a historical operation, in words. */
export const BY_WORDS: Record<string, string> = {
  grant: 'the run\'s grant',
  task: 'the task\'s consent',
  tool: 'a tool allowed for this run',
  owner: 'you',
  deny: 'refused: never waits',
  all: 'approve all (your choice for this task)',
  research: 'web research your request asked for',
  unanswered: 'nobody answered',
}

/** One historical operation answered, as `GET /api/runs/<run>/consent` lists it. */
export interface Answered {
  at: number
  operation: { summary?: string; category?: string; tool?: string; within?: boolean; command?: string }
  answer: 'allowed' | 'refused'
  by: string
}

/** THE EXECUTION MODE A RUN HAS, as `GET /api/runs/<run>/consent` says it:
 *  what applies, whether the owner selected it or it is the runtime's default,
 *  the runtime's mechanism, and the isolation MARS reports. */
export interface RunExecution {
  mode: string
  source: 'selected' | 'runtime-default'
  mechanism: string | null
  isolation: 'sandbox' | 'host' | 'none-reported'
  permission_enforcement: string | null
  acknowledged: { act: string; at: number } | null
  applied_by_mars: boolean
}

export interface ConsentRead {
  run: string
  consent: RunConsent | null
  operations: Answered[]
  applied?: RunConsent['applied']
  execution?: RunExecution | null
}

const MODE_WORDS: Record<string, string> = { sandboxed: 'Sandboxed', 'unrestricted-host': 'Unrestricted Host', container: 'Container' }
const ISOLATION_WORDS: Record<string, string> = { sandbox: 'in a sandbox', host: 'directly on this machine', 'none-reported': 'no isolation reported' }

/** The run panel's Execution line: "Execution: Unrestricted Host (selected)
 *  · directly on this machine · agent-full-access", and "not confirmed by
 *  MARS" where MARS did not report applying it. */
export function executionLine(x: RunExecution): string {
  return [
    `Execution: ${MODE_WORDS[x.mode] ?? x.mode} (${x.source === 'selected' ? 'selected' : "runtime's default"})`,
    ISOLATION_WORDS[x.isolation] ?? x.isolation,
    x.mechanism,
    x.applied_by_mars ? null : 'not confirmed by MARS',
  ].filter(Boolean).join(' · ')
}

/** Workspaces as typed: one per line, or comma-separated; blanks dropped. */
export const workspacesOf = (text: string): string[] =>
  text.split(/[\n,]/).map((s) => s.trim()).filter(Boolean)

/** Not an absolute directory, as either side of a Windows machine writes one. */
export const notAbsolute = (dirs: string[]): string[] =>
  dirs.filter((d) => !/^(?:[A-Za-z]:[\\/]|[\\/])/.test(d))
