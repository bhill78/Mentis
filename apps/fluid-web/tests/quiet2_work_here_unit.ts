/* A CONVERSATION'S DECORATIONS, ASKED AFTER IT IS DRAWN, ONCE.
 *
 * Measured on TEST (2026-11-28): opening a large conversation fetched its
 * work overview (`/api/work?conversation=`, ~1 MB) twice -- once for the
 * posts' status marks, once for the page's results -- and the Ladder reads
 * and the work began in the frame the posts drew. These are the decisions
 * that change that, without React or a browser:
 *
 *   - `afterDrawn` waits for a frame, then idle, then quiet, and can be
 *     cancelled at any step;
 *   - the work holder reads ONCE for any number of readers, waits for the
 *     conversation to be drawn before its first read, and a reader leaving
 *     before then asks nothing;
 *   - it reads again only for a pulse that names this conversation (or
 *     cannot say where), spaced, and only while somebody reads. */
import assert from 'node:assert/strict'
import { afterDrawn, IDLE_MOST, type DrawnWorld } from '../src/quiet2/idle'
import { BUSY_SPACING, BUSY_TRIES, movesWork, workHolder, WorkBusy, WORK_SPACING, type WorkWorld } from '../src/quiet2/workHere'
import type { Where } from '../src/fluid/identity/activity'
import type { WorkOverview } from '../src/work/contract'

let checks = 0
const ok = async (what: string, fn: () => void | Promise<void>) => {
  try { await fn() } catch (e) { console.error('FAILED: ' + what); throw e }
  checks++
}
const tick = () => new Promise<void>((r) => setTimeout(r, 0))
const where = (conversations: string[], loose = false): Where => ({ conversations, executions: [], governed: false, people: false, loose })

/* -- afterDrawn ------------------------------------------------------------ */
function drawnWorld() {
  const steps: string[] = []
  const pending: { frame: (() => void)[]; idle: (() => void)[]; quiet: (() => void)[] } = { frame: [], idle: [], quiet: [] }
  const w: DrawnWorld = {
    frame: (fn) => { steps.push('frame'); pending.frame.push(fn) },
    idle: (fn, most) => { steps.push('idle:' + most); pending.idle.push(fn) },
    quiet: () => { steps.push('quiet'); return new Promise<void>((r) => pending.quiet.push(r)) },
  }
  const run = async (k: keyof typeof pending) => { for (const fn of pending[k].splice(0)) fn(); await tick() }
  return { w, steps, run }
}

await ok('afterDrawn: frame, then idle (bounded), then quiet, then the read', async () => {
  const { w, steps, run } = drawnWorld()
  let called = 0
  afterDrawn(() => { called++ }, w)
  assert.deepEqual(steps, ['frame'])
  await run('frame'); assert.deepEqual(steps, ['frame', 'idle:' + IDLE_MOST]); assert.equal(called, 0)
  await run('idle'); assert.equal(called, 0)
  await run('quiet'); assert.equal(called, 1)
})

await ok('afterDrawn: a cancel at any step means it is never called', async () => {
  for (const at of ['frame', 'idle', 'quiet'] as const) {
    const { w, run } = drawnWorld()
    let called = 0
    const cancel = afterDrawn(() => { called++ }, w)
    if (at !== 'frame') await run('frame')
    if (at === 'quiet') await run('idle')
    cancel()
    await run('frame'); await run('idle'); await run('quiet')
    assert.equal(called, 0, at)
  }
})

/* -- the work holder ------------------------------------------------------- */
function workWorld() {
  let now = 1_000_000
  const reads: string[] = []
  const answers: ((b: WorkOverview) => void)[] = []
  const refusals: ((e: unknown) => void)[] = []
  const later: (() => void)[] = []
  const timers = new Map<number, { fn: () => void; at: number }>()
  let nextTimer = 1
  const heard: ((w: Where | null) => void)[] = []
  const world: WorkWorld = {
    read: (c) => { reads.push(c); return new Promise<WorkOverview>((r, no) => { answers.push(r); refusals.push(no) }) },
    later: (fn) => { let on = true; later.push(() => { if (on) fn() }); return () => { on = false } },
    setTimer: (fn, ms) => { const t = nextTimer++; timers.set(t, { fn, at: now + ms }); return t },
    clearTimer: (t) => { timers.delete(t) },
    now: () => now,
    hear: (fn) => { heard.push(fn); return () => { heard.splice(heard.indexOf(fn), 1) } },
  }
  return {
    world, reads, timers, heard,
    drawn: async () => { for (const fn of later.splice(0)) fn(); await tick() },
    answer: async (items: unknown[] = []) => { refusals.shift(); answers.shift()!({ items } as unknown as WorkOverview); await tick() },
    refuse: async (e: unknown) => { answers.shift(); refusals.shift()!(e); await tick() },
    pulse: async (w: Where | null) => { for (const fn of [...heard]) fn(w); await tick() },
    advance: async (ms: number) => {
      now += ms
      for (const [t, x] of [...timers]) if (x.at <= now) { timers.delete(t); x.fn() }
      await tick()
    },
  }
}

await ok('two readers of one conversation: nothing before it is drawn, then ONE read', async () => {
  const t = workWorld()
  const h = workHolder(t.world)
  h.want('c1'); h.want('c1')
  assert.deepEqual(t.reads, [], 'not in the frame the posts draw in')
  await t.drawn()
  assert.deepEqual(t.reads, ['c1'])
  await t.answer([{ expectation: 'e1' }])
  assert.equal(h.body('c1')?.items.length, 1)
  h.want('c1')
  assert.deepEqual(t.reads, ['c1'], 'a third reader arriving later is answered from what was read')
})

await ok('a reader that leaves before the conversation is drawn asks nothing', async () => {
  const t = workWorld()
  const h = workHolder(t.world)
  const leave = h.want('c1')
  leave()
  await t.drawn()
  assert.deepEqual(t.reads, [])
})

await ok('a move elsewhere is not a reread; a move here is, spaced', async () => {
  const t = workWorld()
  const h = workHolder(t.world)
  h.want('c1')
  await t.drawn(); await t.answer()
  await t.pulse(where(['other']))
  await t.advance(WORK_SPACING * 2)
  assert.deepEqual(t.reads, ['c1'], 'the Brain moving elsewhere does not reread this conversation')
  await t.pulse(where(['c1']))
  await t.advance(0)
  assert.deepEqual(t.reads, ['c1', 'c1'], 'past the spacing: read again at once')
  await t.answer()
  await t.pulse(where(['c1'])); await t.pulse(where(['c1']))
  await t.advance(WORK_SPACING - 1)
  assert.equal(t.reads.length, 2, 'not sooner than WORK_SPACING after the last read began')
  await t.advance(1)
  assert.equal(t.reads.length, 3, 'two moves inside the spacing are one reread')
})

await ok('a move the pulse cannot place rereads; nobody reading, nothing is read', async () => {
  assert.equal(movesWork(null, 'c1'), true)
  assert.equal(movesWork(where([], true), 'c1'), true)
  assert.equal(movesWork(where(['c2']), 'c1'), false)
  const t = workWorld()
  const h = workHolder(t.world)
  const leave = h.want('c1')
  await t.drawn(); await t.answer()
  leave()
  assert.equal(t.heard.length, 0, 'the pulse is not followed while nobody reads')
  await t.advance(WORK_SPACING * 2)
  assert.deepEqual(t.reads, ['c1'])
})

await ok('a move while the read is out is one more read after it, spaced', async () => {
  const t = workWorld()
  const h = workHolder(t.world)
  h.want('c1')
  await t.drawn()
  await t.pulse(where(['c1']))
  assert.equal(t.reads.length, 1, 'never a second read in flight')
  await t.answer()
  await t.advance(WORK_SPACING)
  assert.equal(t.reads.length, 2)
})

await ok('a busy answer is asked again with no move in the record, after what the server said', async () => {
  const t = workWorld()
  const h = workHolder(t.world)
  h.want('c1')
  await t.drawn()
  await t.refuse(new WorkBusy('busy', 5))
  assert.equal(h.body('c1'), null)
  await t.advance(4999)
  assert.equal(t.reads.length, 1)
  await t.advance(1)
  assert.equal(t.reads.length, 2)
  await t.answer([{ expectation: 'e1' }])
  assert.equal(h.body('c1')?.items.length, 1)
  await t.advance(60000)
  assert.equal(t.reads.length, 2, 'answered: nothing more is asked without a move')
})

await ok('busy retries are bounded, and any other failure waits for a move as before', async () => {
  const t = workWorld()
  const h = workHolder(t.world)
  h.want('c1')
  await t.drawn()
  for (let n = 0; n <= BUSY_TRIES; n++) { await t.refuse(new WorkBusy('busy', 0)); await t.advance(BUSY_SPACING) }
  assert.equal(t.reads.length, BUSY_TRIES + 1)
  const u = workWorld()
  workHolder(u.world).want('c1')
  await u.drawn()
  await u.refuse(new Error('no'))
  await u.advance(60000)
  assert.equal(u.reads.length, 1)
})

await ok('a busy conversation nobody reads is not asked; a reader returning asks', async () => {
  const t = workWorld()
  const h = workHolder(t.world)
  const leave = h.want('c1')
  await t.drawn()
  await t.refuse(new WorkBusy('busy', 0))
  leave()
  await t.advance(60000)
  assert.equal(t.reads.length, 1)
  h.want('c1')
  await t.advance(BUSY_SPACING)
  assert.equal(t.reads.length, 2)
})

console.log(`quiet2 work-here: ${checks} checks passed`)
