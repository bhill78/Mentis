/** Rail content from the snapshot, as the original's rails read it (app.js renderLeftRail /
 * renderRightRail): conversations that have Work in this window first, load-harness ones only
 * when they are not hidden; marker bars encode how much Work is there. */
import type { OpsConversation } from './contract'

export const RAIL_MOST = 16
export function railConversations(conversations: OpsConversation[], hideLoadHarness: boolean, most = RAIL_MOST): OpsConversation[] {
  const visible = conversations.filter((c) => !(hideLoadHarness && c.is_load_harness))
  const ts = (c: OpsConversation) => c.last_activity_ts ?? 0
  const withWork = visible.filter((c) => (c.work_count ?? 0) > 0).sort((a, b) => ts(b) - ts(a))
  // The original adds up to 10 recent conversations with no Work in the window.
  const quiet = visible.filter((c) => !(c.work_count ?? 0)).sort((a, b) => ts(b) - ts(a)).slice(0, 10)
  return [...withWork, ...quiet].slice(0, most)
}
/** Bar width for a marker: 6 px with nothing, growing with the count up to 30 px. */
export function markerWidth(count: number | undefined): number {
  const n = Math.max(0, count ?? 0)
  return n === 0 ? 6 : Math.min(30, 10 + Math.round(Math.sqrt(n) * 4))
}
