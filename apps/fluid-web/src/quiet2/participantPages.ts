/* -- EVERY PARTICIPANT, PAGE BY PAGE -----------------------------------------
   `/fluid/api/participants` answers at most its `limit` (500) and, where names
   lie past that page, says where the next one starts (`next_offset`). A reader
   that maps ids to names needs them all, so it follows the pages rather than
   silently knowing only the first. Bounded, so a server that kept saying
   "more" could not hold the page open forever. */

export type ParticipantRow = { id: string; alias: string }

/** At most this many pages are followed (500 names each). */
export const MOST_PAGES = 40

type Fetch = (url: string, init?: RequestInit) => Promise<{ ok: boolean; json(): Promise<unknown> }>

export async function allParticipants(get: Fetch, headers: Record<string, string>, limit = 500): Promise<ParticipantRow[]> {
  const out: ParticipantRow[] = []
  let offset: number | null = 0
  for (let page = 0; offset !== null && page < MOST_PAGES; page++) {
    const r = await get(`/fluid/api/participants?limit=${limit}${offset ? `&offset=${offset}` : ''}`, { headers })
    if (!r.ok) break
    const j = (await r.json()) as { participants?: ParticipantRow[]; next_offset?: unknown }
    out.push(...(j.participants ?? []))
    offset = typeof j.next_offset === 'number' && j.next_offset > offset ? j.next_offset : null
  }
  return out
}
