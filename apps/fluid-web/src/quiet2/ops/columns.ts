/** Port of Antigravity prototype/app.js column schemes and projection helpers.
 * The original custom selection deliberately excludes known, unselected states;
 * unknown values go to Other instead of disappearing. */
import type { OpsProjection, OpsWorkItem } from './contract'
import { itemWorkflows, matchesProjection } from './filter'
export { itemWorkflows } from './filter'

export interface OpsColumn { id: string; title: string; color: string; match: (item: OpsWorkItem) => boolean }
const column = (id: string, title: string, color: string, field: 'column' | 'wait_category' | 'stage', ...values: string[]): OpsColumn =>
  ({ id, title, color: `var(--${color})`, match: (item) => (values.length ? values : [id]).includes(item[field]) })

export const COLUMN_SCHEMES = {
  wait_ops: { label: 'Wait-State', columns: [
    column('queued_parked', 'Queued / Parked', 'text-faint', 'wait_category'),
    column('active_execution', 'Active Execution', 'live', 'wait_category'),
    column('dependency_waiting', 'Dependency Waiting', 'live', 'wait_category'),
    column('review_waiting', 'Review / Verification', 'accent', 'wait_category'),
    column('owner_intervention', 'Owner Intervention', 'attention', 'wait_category'),
    column('infra_blocker', 'Blockers', 'fail', 'wait_category'),
    column('completed_ended', 'Completed / Ended', 'ok', 'wait_category'),
  ] },
  sdlc: { label: 'SDLC', columns: [
    column('pending', 'Pending', 'text-faint', 'column'),
    column('in_development', 'In Development', 'live', 'column'),
    column('awaiting_review', 'Awaiting Review', 'attention', 'column'),
    column('in_review', 'In Review', 'accent', 'column'),
    column('verification', 'Verification', 'live', 'column'),
    column('blocked', 'Blocked', 'fail', 'column'),
    column('completed', 'Completed', 'ok', 'column'),
  ] },
  general_ops: { label: 'Non-SDLC', columns: [
    column('inbox', 'Pending / Parked', 'text-faint', 'wait_category', 'queued_parked'),
    column('active', 'Active', 'live', 'wait_category', 'active_execution'),
    column('waiting', 'Waiting / Review', 'accent', 'wait_category', 'dependency_waiting', 'review_waiting'),
    column('attention', 'Needs Owner / Blocked', 'fail', 'wait_category', 'owner_intervention', 'infra_blocker'),
    column('resolved', 'Resolved / Ended', 'ok', 'wait_category', 'completed_ended'),
  ] },
  mentis_stage: { label: 'Raw Stages', columns: [
    column('not_started', 'not_started', 'text-faint', 'stage'),
    column('building', 'building', 'live', 'stage'),
    column('awaiting_review', 'awaiting_review', 'accent', 'stage'),
    column('awaiting_owner', 'awaiting_owner', 'attention', 'stage'),
    column('blocked', 'blocked / unknown', 'fail', 'stage', 'blocked', 'unknown'),
    column('parked', 'parked', 'text-faint', 'stage'),
    column('ready_deployed', 'ready / deployed', 'ok', 'stage', 'ready_to_deploy', 'deployed'),
    column('ended', 'ended', 'text-dim', 'stage'),
  ] },
}
export const CUSTOM_COLUMN_CATALOG = COLUMN_SCHEMES.wait_ops.columns
export function schemeLabel(scheme: OpsProjection['scheme']): string {
  return scheme === 'custom' ? 'Custom' : (COLUMN_SCHEMES[scheme] ?? COLUMN_SCHEMES.sdlc).label
}
export function columnsForBoard(board: OpsProjection): OpsColumn[] {
  const catalogue = board.scheme === 'custom' ? CUSTOM_COLUMN_CATALOG : (COLUMN_SCHEMES[board.scheme] ?? COLUMN_SCHEMES.sdlc).columns
  const picked = catalogue.filter((c) => board.customCols?.includes(c.id))
  const cols = board.scheme === 'custom' && picked.length ? picked : catalogue
  return [...cols, { id: 'other', title: 'Other', color: 'var(--text-dim)', match: (item) => !catalogue.some((c) => c.match(item)) }]
}
export function itemMatchesBoard(board: OpsProjection, item: OpsWorkItem): boolean {
  // The original falls back to the entire catalogue if no custom id is valid.
  if (!matchesProjection(item, board.scheme === 'custom' ? { ...board, scheme: 'sdlc' } : board)) return false
  return board.scheme !== 'custom' || columnsForBoard(board).some((c) => c.match(item))
}
export function columnItems(col: OpsColumn, items: OpsWorkItem[], board: OpsProjection): OpsWorkItem[] {
  return items.filter((item) => col.match(item) && !(board.onlyMetCompleted && ['completed', 'completed_ended', 'resolved', 'ended'].includes(col.id) && item.objective_met !== true && item.stage !== 'deployed'))
}
export function groupSwimlanes(items: OpsWorkItem[], mode: OpsProjection['swimlane']): [string, OpsWorkItem[]][] {
  const groups = new Map<string, OpsWorkItem[]>()
  for (const item of items) {
    let key: string
    switch (mode) {
      case 'owner': key = item.owner ? `@${item.owner}` : 'Unassigned'; break
      case 'conversation': key = String(item.origin?.conversation_name || item.origin?.name || '(Unknown)'); break
      case 'wait_category': key = item.wait_label || item.wait_category || '(Unknown)'; break
      case 'workflow': key = itemWorkflows(item).join(', ') || 'No Named Workflow'; break
      case 'hygiene': key = item.is_test_marked ? 'Explicitly Test-Marked' : 'Operational / Unmarked'; break
      default: key = 'All Work'
    }
    if (!groups.has(key)) groups.set(key, [])
    groups.get(key)!.push(item)
  }
  return [...groups.entries()].sort((a, b) => b[1].length - a[1].length)
}

export interface LeftOut { not_started?: number; discovered_unassigned?: number; completed_earlier?: number }
export function columnFoot(col: OpsColumn, leftOut?: LeftOut): string {
  if (!leftOut) return ''
  if (['pending', 'queued_parked', 'inbox'].includes(col.id) && (leftOut.not_started || leftOut.discovered_unassigned))
    return `Outside window: ${leftOut.not_started || 0} not_started · ${leftOut.discovered_unassigned || 0} unassigned`
  if (['completed', 'completed_ended', 'resolved'].includes(col.id) && leftOut.completed_earlier)
    return `Earlier completed: ${leftOut.completed_earlier}`
  return ''
}
