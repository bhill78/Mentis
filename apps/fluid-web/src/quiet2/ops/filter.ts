/** Antigravity app.js filtering and detail-summary accessors, translated to TS.
 * Presentation only: wait states, stages and timing remain server-derived. */
import type { OpsConversation, OpsFilters, OpsProjection, OpsWorkItem } from './contract'

export type Detail = Record<string, unknown>
export const object = (v: unknown): Detail => v && typeof v === 'object' && !Array.isArray(v) ? v as Detail : {}
export const rows = (v: unknown): Detail[] => Array.isArray(v) ? v.map(object) : []
export const strings = (v: unknown): string[] => Array.isArray(v) ? v.filter((s): s is string => typeof s === 'string') : []
export const words = (v: unknown, fallback = '—'): string => typeof v === 'string' || typeof v === 'number' ? String(v) : fallback

/** Accept the native work read or the source-shaped summary in a board snapshot.
 * Do not guess machine identity or measure time from browser timestamps. */
export function detailSummary(value: unknown): Detail {
  const raw = object(value)
  if (raw.summary && typeof raw.summary === 'object') return object(raw.summary)
  const lineage = object(raw.lineage)
  const executions: Detail[] = rows(raw.agents_detail).flatMap((ag) => rows(ag.executions).map((ex) => ({ ...ex, agent: ag.alias || ag.participant })))
  const derived: Detail = {}
  if (Array.isArray(raw.agents_detail)) {
    derived.executions_list = executions
    derived.runtimes = [...new Set(executions.map((ex) => ex.runtime).filter((v): v is string => typeof v === 'string'))]
  }
  if (Array.isArray(lineage.tokens_by_model)) derived.models = rows(lineage.tokens_by_model)
  if (lineage.time) derived.timing = object(lineage.time)
  if (Array.isArray(lineage.members)) derived.members = rows(lineage.members)
  if (raw.workflow) derived.workflow_names = rows(object(raw.workflow).current).map((w) => w.name).filter((v): v is string => typeof v === 'string' && !!v)
  if (Array.isArray(raw.detached)) derived.detached = rows(raw.detached).map((dt) => ({ ...dt, report_because: dt.report_because ?? object(dt.report).because }))
  return { ...raw, ...derived }
}

/** Full detail wins. Snapshot refreshes may fill gaps, never erase enrichment. */
export function mergedDetail(item: OpsWorkItem, full?: unknown): Detail {
  return { ...detailSummary(item.detail), ...detailSummary(full) }
}

/** Whether this item's workflows were read at all. `workflows: null` means the read did not
 * happen or failed: unknown, which is neither "no named workflow" nor any named one (D2). */
export function workflowKnown(item: OpsWorkItem): boolean {
  return Array.isArray(detailSummary(item.detail).workflow_names) || Array.isArray(item.workflows)
}

export function itemWorkflows(item: OpsWorkItem): string[] {
  const names = strings(detailSummary(item.detail).workflow_names)
  return names.length ? names : item.workflows ?? []
}

export function searchHaystack(item: OpsWorkItem, conversations: OpsConversation[] = []): string {
  const d = detailSummary(item.detail)
  return [item.expectation, item.title, item.stage, item.stage_words, item.state, item.wait_label, item.waiting_for,
    (item.agents ?? []).join(' '), item.origin?.conversation_name ?? conversations.find((c) => c.id === item.origin?.conversation)?.name ?? '',
    itemWorkflows(item).join(' '), (item.matched_jobs ?? []).map((j) => `${words(j.node, '')} ${words(j.node_label, '')}`).join(' '),
    strings(d.runtimes).join(' '), rows(d.models).map((m) => words(m.model, '')).join(' '),
  ].join(' ').toLowerCase()
}

export function matchesGlobalFilters(item: OpsWorkItem, filters: OpsFilters, conversations: OpsConversation[] = []): boolean {
  if (filters.hideLoadHarness && item.is_load_harness) return false
  if (filters.participant && !(item.agents ?? []).includes(filters.participant)) return false
  if (filters.waitFilter && item.wait_category !== filters.waitFilter) return false
  return !filters.search.trim() || searchHaystack(item, conversations).includes(filters.search.trim().toLowerCase())
}

const waitCategories = ['active_execution', 'dependency_waiting', 'review_waiting', 'owner_intervention', 'infra_blocker', 'queued_parked', 'completed_ended']
export function matchesProjection(item: OpsWorkItem, board: OpsProjection): boolean {
  if (board.hideLoadHarness && item.is_load_harness) return false
  if (board.hideTestMarked && item.is_test_marked) return false
  if (board.conversations.length && !board.conversations.includes(item.origin?.conversation ?? '')) return false
  if (board.participants.length && !(item.agents ?? []).some((a) => board.participants.includes(a))) return false
  const workflows = itemWorkflows(item)
  // An unread workflow is not "no named workflow": a workflow-scoped board leaves it out and
  // its disclosure counts it as unreported (notes.ts), instead of misfiling it (D2).
  if (board.workflow && !workflowKnown(item)) return false
  if (board.workflow && (board.workflow === '__none__' ? workflows.length > 0 : !workflows.includes(board.workflow))) return false
  // Known values excluded by a custom projection stay excluded; an unknown value
  // remains visible in P3's Other column instead of disappearing silently.
  const picked = board.customCols.filter((id) => waitCategories.includes(id))
  if (board.scheme === 'custom' && picked.length && waitCategories.includes(item.wait_category) && !picked.includes(item.wait_category)) return false
  // onlyMetCompleted is column-specific; P3 applies it in the completed column.
  return true
}

export function filterWorkItems(items: OpsWorkItem[], filters: OpsFilters, projection?: OpsProjection, conversations: OpsConversation[] = []): OpsWorkItem[] {
  return items.filter((item) => matchesGlobalFilters(item, filters, conversations) && (!projection || matchesProjection(item, projection)))
}
