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
 * next such move, or when a reader next arrives. A read the server answered
 * BUSY (503) is not a failure to wait on a move for: for the first moments
 * after a start the server's current work is still being built, and a
 * conversation nobody writes in would never be asked again. It is asked again
 * after what the server said (`Retry-After`, BUSY_SPACING at least), BUSY_TRIES
 * times in a row at most, while somebody reads. Read-only. */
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

/** A busy answer is asked again no sooner than this (ms), and this many times
 *  in a row: a few minutes, past which a move or a new reader asks. */
export const BUSY_SPACING = 3000
export const BUSY_TRIES = 20

export class WorkBusy extends Error {
  readonly after: number
  constructor(message: string, retryAfterSeconds: number) {
    super(message)
    this.after = Math.min(60000, Math.max(BUSY_SPACING, (retryAfterSeconds || 0) * 1000))
  }
}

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
  /** busy answers in a row */
  busy: number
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
    if (!h) held.set(c, (h = { body: null, began: 0, out: null, again: false, busy: 0, timer: 0, waiting: null, readers: 0, ver: 0, heard: new Set() }))
    return h
  }
  const tell = (h: Held) => { h.ver++; for (const fn of [...h.heard]) fn() }

  function readNow(c: Id) {
    const h = of(c)
    if (h.out) { h.again = true; return }
    h.again = false
    h.began = world.now()
    let after = 0
    h.out = world.read(c).then((body) => { h.busy = 0; h.body = body; tell(h) }, (e: unknown) => {
      /* what was read last stands */
      if (e instanceof WorkBusy && h.busy < BUSY_TRIES) { h.busy++; after = e.after } else h.busy = 0
    })
      .finally(() => {
        h.out = null
        if (h.readers <= 0) return
        if (after) retry(c, after)
        else if (h.again) soon(c)
      })
  }

  function retry(c: Id, ms: number) {
    const h = of(c)
    if (h.timer || h.waiting || h.out) return
    h.timer = world.setTimer(() => { h.timer = 0; if (h.readers > 0) readNow(c) }, ms)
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
    } else if (h.began && !h.out && h.busy) retry(c, BUSY_SPACING)
    else if (h.began && !h.out && world.now() - h.began >= WORK_SPACING) soon(c)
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
  const why = body?.error || res.statusText || 'the work overview did not answer'
  if (res.status === 503) throw new WorkBusy(why, Number(res.headers.get('Retry-After')))
  if (!res.ok || !body || body.error) throw new Error(why)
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
