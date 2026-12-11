/* A RUN'S EXECUTION MODE AND ITS PERMISSION-QUESTION HISTORY (read-only).
 *
 * `GET /api/runs/<run>/execution` answers `{run, execution, history}`: the
 * Execution Mode the run has, and the permission questions that were answered
 * on it. Mentis does not approve individual runtime operations (run consent
 * and Permission Mode were retired on 2026-12-10); the history is what earlier
 * runs recorded, shown as history. */

/** One permission question answered on a run, as the history lists it: the
 *  recorded `operation-answered` act's id, time and detail. */
export interface Answered {
  id?: string
  at: number
  form?: string
  operation: { summary?: string; category?: string; tool?: string; within?: boolean; command?: string }
  answer: 'allowed' | 'refused'
  by: string
}

/** Who answered a historical permission question, in words. The words name
 *  what answered it then; none of these answers anything now. */
export const BY_WORDS: Record<string, string> = {
  grant: 'the run\'s grant',
  task: 'the task\'s consent (retired)',
  tool: 'a tool allowed for that run (retired)',
  owner: 'you',
  deny: 'refused: never waited',
  all: 'approve all (retired)',
  research: 'web research the request asked for (retired)',
  unanswered: 'nobody answered',
}

/** THE EXECUTION MODE A RUN HAS, as `GET /api/runs/<run>/execution` says it:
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

/** `GET /api/runs/<run>/execution`. */
export interface ExecutionRead {
  run: string
  execution?: RunExecution | null
  history: Answered[]
}

/** Where a run's Execution Mode and history are read. */
export const executionPath = (run: string): string => `/api/runs/${encodeURIComponent(run)}/execution`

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
