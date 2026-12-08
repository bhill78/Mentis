/** Rail content from the snapshot, as the original's rails read it (app.js renderLeftRail /
 * renderRightRail): conversations that have Work in this window first, load-harness ones only
 * when they are not hidden; marker bars encode how much Work is there. */
import type { OpsConversation, OpsSnapshot } from './contract'

export const RAIL_MOST = 16
export function railConversations(conversations: OpsConversation[], hideLoadHarness: boolean, most = RAIL_MOST, attention: ReadonlySet<string> = new Set()): OpsConversation[] {
  const visible = conversations.filter((c) => !(hideLoadHarness && c.is_load_harness))
  const ts = (c: OpsConversation) => c.last_activity_ts ?? 0
  // Conversations holding owner decisions or moving Work come first (D-7); recency otherwise.
  const withWork = visible.filter((c) => (c.work_count ?? 0) > 0 || attention.has(c.id))
    .sort((a, b) => Number(attention.has(b.id)) - Number(attention.has(a.id)) || ts(b) - ts(a))
  // The original adds up to 10 recent conversations with no Work in the window.
  const quiet = visible.filter((c) => !(c.work_count ?? 0) && !attention.has(c.id)).sort((a, b) => ts(b) - ts(a)).slice(0, 10)
  return [...withWork, ...quiet].slice(0, most)
}
/** Bar width for a marker: 6 px with nothing, growing with the count up to 30 px. */
export function markerWidth(count: number | undefined): number {
  const n = Math.max(0, count ?? 0)
  return n === 0 ? 6 : Math.min(30, 10 + Math.round(Math.sqrt(n) * 4))
}

/** Conversations the owner should not lose from the rail: those holding an actionable owner
 * decision (Needs You), Work waiting on the owner, Active Work or an In Development card. */
export function attentionConversations(snapshot: OpsSnapshot | null): Set<string> {
  const out = new Set<string>()
  for (const i of snapshot?.mentis.items ?? []) {
    const c = i.origin?.conversation
    if (c && !i.is_load_harness && (i.wait_category === 'owner_intervention' || i.wait_category === 'active_execution' || i.column === 'in_development')) out.add(c)
  }
  const actionable = snapshot?.mentis.needs_you_hygiene?.buckets.actionable
  for (const row of Array.isArray(actionable) ? actionable : []) {
    const c = (row as { conversation?: unknown }).conversation
    if (typeof c === 'string' && c) out.add(c)
  }
  return out
}

/** The conversation list with every attention conversation present: one outside the capped
 * conversation list (500 rows) is added from what the snapshot itself says of it -- the Work
 * items' own origin names and the Needs You rows' conversation names (review L1). */
export function withAttentionConversations(conversations: OpsConversation[], snapshot: OpsSnapshot | null): OpsConversation[] {
  const attention = attentionConversations(snapshot)
  const have = new Set(conversations.map((c) => c.id))
  const added = new Map<string, OpsConversation>()
  for (const i of snapshot?.mentis.items ?? []) {
    const c = i.origin?.conversation
    if (!c || have.has(c) || !attention.has(c)) continue
    const row = added.get(c) ?? { id: c, name: String(i.origin?.conversation_name || c), work_count: 0, last_activity_ts: null }
    row.work_count = (row.work_count ?? 0) + 1
    added.set(c, row)
  }
  const actionable = snapshot?.mentis.needs_you_hygiene?.buckets.actionable
  for (const r of Array.isArray(actionable) ? actionable as { conversation?: unknown; conversation_name?: unknown }[] : []) {
    const c = typeof r.conversation === 'string' ? r.conversation : ''
    if (!c || have.has(c) || added.has(c)) continue
    added.set(c, { id: c, name: typeof r.conversation_name === 'string' && r.conversation_name ? r.conversation_name : c, work_count: 0, last_activity_ts: null })
  }
  return added.size ? [...conversations, ...added.values()] : conversations
}
