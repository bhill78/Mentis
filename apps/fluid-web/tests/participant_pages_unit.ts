/* EVERY PARTICIPANT, NOT THE FIRST PAGE: the id-to-name readers follow
 * `/fluid/api/participants`' `next_offset` until the server says there is no
 * more, stop on a failed page, and never loop on a server that keeps saying
 * "more" at the same place. */
import assert from 'node:assert/strict'
import { allParticipants, MOST_PAGES } from '../src/quiet2/participantPages'

let checks = 0
const eq = (a: unknown, b: unknown, what: string) => { assert.deepEqual(a, b, what); checks++ }

const names = Array.from({ length: 23 }, (_, i) => ({ id: `ent-${i}`, alias: `@p${i}` }))
function server(rows: typeof names, opts: { stuck?: boolean; failAt?: number } = {}) {
  const asked: string[] = []
  const get = async (url: string) => {
    asked.push(url)
    const q = new URL(url, 'http://x').searchParams
    const limit = Number(q.get('limit')), offset = Number(q.get('offset') ?? 0)
    if (opts.failAt !== undefined && offset >= opts.failAt) return { ok: false, json: async () => ({}) }
    const page = rows.slice(offset, offset + limit)
    const more = offset + page.length < rows.length
    return { ok: true, json: async () => ({ participants: page, matched: rows.length, ...(more ? { next_offset: opts.stuck ? offset : offset + page.length } : {}) }) }
  }
  return { get, asked }
}

{
  const s = server(names)
  const got = await allParticipants(s.get, {}, 5)
  eq(got.map((p) => p.id), names.map((p) => p.id), 'every page, in order, each once')
  eq(s.asked.length, 5, 'five pages of five for twenty-three')
  eq(s.asked[0], '/fluid/api/participants?limit=5', 'the first page names no offset')
  eq(s.asked[1], '/fluid/api/participants?limit=5&offset=5', 'the next page starts where the answer said')
}
{
  const s = server(names.slice(0, 3))
  eq((await allParticipants(s.get, {})).length, 3, 'one page when nothing lies past it')
  eq(s.asked.length, 1, 'and one read')
}
{
  const s = server(names, { failAt: 10 })
  eq((await allParticipants(s.get, {}, 5)).length, 10, 'a failed page keeps what was read and stops')
}
{
  const s = server(names, { stuck: true })
  await allParticipants(s.get, {}, 5)
  eq(s.asked.length <= MOST_PAGES, true, 'a server that never moves on is not followed forever')
}
console.log(`participant pages: ${checks} checks`)
