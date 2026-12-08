/* WHICH WORK A POST BELONGS TO, AS THE RECORD SAYS (owner feedback 2026-12-07).
 *
 * A post carries a small Operations mark only where the record relates it to
 * Work. Nothing here reads words, authors or reply chains; every relation is
 * one the server already sends Quiet for this conversation:
 *
 *   request     the post is a Work's originating Turn
 *               (`/api/work?conversation=` item `origin.turn`)
 *   update      the post is one of a Work's recorded carrier updates or
 *               execution result replies (that item's `update_turns`), the
 *               same exact mapping the post's results chooser uses
 *               (results/fromWork.ts)
 *   delegation  the post carries a request that heads no Work of its own: a
 *               request delegated under another Work (the post's own Turn
 *               view `expectations`, a request kind that is not a decision or
 *               an input, and no item of the conversation's overview)
 *
 * An ordinary post has none, gets no mark, and no Work or card is made for it.
 * Read-only and pure: the overview and the facts are the ones Quiet holds. */
import type { WorkOverview } from '../work/contract'
import type { StatusFacts } from './status/status'
import type { Id } from './sample'

export type OpsRelation = 'request' | 'update' | 'delegation'
export interface OpsWorkRef {
  work: Id; title: string | null; relation: OpsRelation
  /** who carries it (the Work's agents, or who the delegated request asks), so two requests on
   *  one post are told apart (review F4) */
  who?: string | null
  /** where it stands, in the server's words */
  status?: string | null
  /** its newest activity (ISO), where the overview says */
  at?: string | null
}

/** Kinds that are asked under a Work and never head one (work_api.rs `ASKED_UNDER_WORK`). */
const ASKED_UNDER_WORK = new Set(['decision', 'input'])

export const RELATION_WORDS: Record<OpsRelation, string> = {
  request: 'Request',
  update: 'Update or result',
  delegation: 'Delegated request',
}

export function workRelationsOf(post: Id, facts: StatusFacts | null | undefined, overview: Pick<WorkOverview, 'items'> | null | undefined): OpsWorkRef[] {
  const out: OpsWorkRef[] = []
  const seen = new Set<string>()
  const add = (r: OpsWorkRef) => { const k = `${r.work}:${r.relation}`; if (!seen.has(k)) { seen.add(k); out.push(r) } }
  const trunks = new Set<string>()
  for (const item of overview?.items ?? []) {
    trunks.add(item.expectation)
    const about = { who: item.agents?.length ? item.agents.join(', ') : null, status: item.status_words ?? null, at: item.last_activity_at ?? null }
    if (item.origin?.turn === post) add({ work: item.expectation, title: item.title, relation: 'request', ...about })
    if (item.update_turns?.some((u) => u.turn === post)) add({ work: item.expectation, title: item.title, relation: 'update', ...about })
  }
  for (const e of facts?.expectations ?? []) {
    if (!e?.id || ASKED_UNDER_WORK.has(e.expects) || e.form) continue
    if (trunks.has(e.id)) continue // already its request, above
    /* without the conversation's overview the trunks are not known, and a
       request is not called delegated on a guess */
    if (!overview) continue
    add({ work: e.id, title: e.because ?? null, relation: 'delegation', who: e.of_alias ?? null, status: e.response_present ? 'Replied' : e.live_execution ? 'Running' : 'Open', at: null })
  }
  return out
}
