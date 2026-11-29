/* ONE CONVERSATION'S WORK OVERVIEW, READ ONCE FOR EVERY READER OF IT.
 *
 * `/api/work?conversation=<id>` (`workOverviewPath`): every request in the
 * conversation that heads its own work, with its state, the server's words
 * and its results (`result_summary`). On a large conversation it is ~1 MB.
 * Quiet has two readers of it -- the posts' status marks (`status/status.ts`,
 * by expectation) and the page's results (`Quiet2.tsx`, `lookupOf`) -- and
 * each read it itself, so it was fetched twice, at the same moment, as the
 * posts drew (TEST waterfall, 2026-11-28). Here it is held once per
 * conversation:
 *
 *   - ONE READ IN FLIGHT per conversation; a reader arriving while it is out
 *     waits for that read, and one arriving after it gets what it answered;
 *   - THE FIRST READ WAITS UNTIL THE CONVERSATION IS DRAWN (`afterDrawn`), so
 *     it never stands between the reader and the posts or the composer;
 *   - READ AGAIN ONLY WHEN THE PULSE SAYS THE RECORD MOVED IN THIS
 *     CONVERSATION (or could not say where: `loose`, none), no sooner than
 *     WORK_SPACING after the last read began, and only while somebody reads.
 *     A move elsewhere in the Brain is not a reason to reread this.
 *
 * WHAT IT MISSES, SAID PLAINLY: work here whose state moved only through
 * acts recorded in another conversation (a delegated run reporting where it
 * ran) is seen at the next move here, or when the conversation is opened
 * again -- as the status marks already were (they read with this rule).
 *
 * A failed read leaves what was read last standing; it is tried again on the
 * next such move, or when a reader next arrives. Read-only. */
import { useCallback, useEffect, useSyncExternalStore } from 'react'
import { CLIENT_HEADERS } from '../api'
import { hearPulse, type Where } from '../fluid/identity/activity'
import { workOverviewPath } from '../work/api'
import type { WorkOverview } from '../work/contract'
import { afterDrawn } from './idle'
import type { Id } from './sample'

/** No two reads of one conversation's work begin closer together (ms): the
 *  read is a projection over the record, as for Fluid's pills (PILL_SPACING). */
export const WORK_SPACING = 15000

/** What the holder needs from its surroundings; tests hand it their own. */
export interface WorkWorld {
  read: (conversation: Id) => Promise<WorkOverview>
  later: (fn: () => void) => () => void
  setTimer: (fn: () => void, ms: number) => number
  clearTimer: (t: number) => void
  now: () => number
  hear: (fn: (where: Where | null) => void) => () => void
}

interface Held {
  body: WorkOverview | null
  /** when the last read began (0: never) */
  began: number
  out: Promise<void> | null
  again: boolean
  timer: number
  waiting: (() => void) | null
  readers: number
  ver: number
  heard: Set<() => void>
}

/** Whether a durable move can have moved this conversation's work. */
export const movesWork = (where: Where | null, conversation: Id) =>
  !where || where.loose || where.conversations.includes(conversation)

export function workHolder(world: WorkWorld) {
  const held = new Map<Id, Held>()
  let unhear: (() => void) | null = null

  const of = (c: Id): Held => {
    let h = held.get(c)
    if (!h) held.set(c, (h = { body: null, began: 0, out: null, again: false, timer: 0, waiting: null, readers: 0, ver: 0, heard: new Set() }))
    return h
  }
  const tell = (h: Held) => { h.ver++; for (const fn of [...h.heard]) fn() }

  function readNow(c: Id) {
    const h = of(c)
    if (h.out) { h.again = true; return }
    h.again = false
    h.began = world.now()
    h.out = world.read(c).then((body) => { h.body = body; tell(h) }, () => { /* what was read last stands */ })
      .finally(() => {
        h.out = null
        if (h.again && h.readers > 0) soon(c)
      })
  }

  function soon(c: Id) {
    const h = of(c)
    if (h.timer || h.waiting) return
    if (h.out) { h.again = true; return }
    const wait = Math.max(0, h.began + WORK_SPACING - world.now())
    h.timer = world.setTimer(() => { h.timer = 0; if (h.readers > 0) readNow(c) }, wait)
  }

  function follow() {
    if (unhear) return
    unhear = world.hear((where) => {
      for (const [c, h] of held) if (h.readers > 0 && h.began && movesWork(where, c)) soon(c)
    })
  }

  /** A reader of `c` arrived; returns its leaving. */
  function want(c: Id): () => void {
    const h = of(c)
    h.readers++
    follow()
    if (!h.began && !h.out && !h.waiting) {
      /* first asked: once the conversation is drawn */
      h.waiting = world.later(() => { h.waiting = null; if (h.readers > 0) readNow(c) })
    } else if (h.began && !h.out && world.now() - h.began >= WORK_SPACING) soon(c)
    let left = false
    return () => {
      if (left) return
      left = true
      h.readers--
      if (h.readers > 0) return
      if (h.waiting) { h.waiting(); h.waiting = null }
      if (h.timer) { world.clearTimer(h.timer); h.timer = 0 }
      if (![...held.values()].some((x) => x.readers > 0) && unhear) { unhear(); unhear = null }
    }
  }

  return {
    want,
    body: (c: Id) => held.get(c)?.body ?? null,
    version: (c: Id) => held.get(c)?.ver ?? 0,
    listen: (c: Id, fn: () => void) => { const h = of(c); h.heard.add(fn); return () => { h.heard.delete(fn) } },
  }
}

async function readOverview(conversation: Id): Promise<WorkOverview> {
  const res = await fetch(workOverviewPath({ viewer: null, conversation }), { headers: CLIENT_HEADERS })
  const body = await res.json().catch(() => null) as (WorkOverview & { error?: string }) | null
  if (!res.ok || !body || body.error) throw new Error(body?.error || res.statusText || 'the work overview did not answer')
  return body
}

let page: ReturnType<typeof workHolder> | null = null
const holder = () => (page ??= workHolder({
  read: readOverview,
  later: (fn) => afterDrawn(fn),
  setTimer: (fn, ms) => window.setTimeout(fn, ms),
  clearTimer: (t) => window.clearTimeout(t),
  now: () => Date.now(),
  hear: (fn) => hearPulse((m, where) => { if (m === 'durable') fn(where) }),
}))

/** The conversation's work overview while `on`; null until first read. One
 *  read, shared by every reader of the same conversation. */
export function useConversationOverview(conversation: Id | null, on = true): WorkOverview | null {
  const sub = useCallback((fn: () => void) => (conversation ? holder().listen(conversation, fn) : () => {}), [conversation])
  useSyncExternalStore(sub, () => (conversation ? holder().version(conversation) : 0))
  useEffect(() => {
    if (!conversation || !on) return
    return holder().want(conversation)
  }, [conversation, on])
  return conversation ? holder().body(conversation) : null
}
