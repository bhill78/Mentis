/* AFTER THE CONVERSATION IS DRAWN: when a decoration of a conversation (its
 * work, its Ladder records) may first be asked.
 *
 * Measured on TEST (2026-11-28, large conversations): the Ladder reads
 * (`/api/ladder/items|adopted?conversation=`, seconds each) and the work
 * overview (`/api/work?conversation=`, ~1 MB, asked twice) started in the
 * same frame the posts drew, and the page was not interactive until they
 * answered (8.5-16.6 s). Under agents they also held the browser's
 * connections the next conversation's read needed.
 *
 * So the first read of a decoration waits for: the frame that draws the posts
 * (`requestAnimationFrame`), the browser being idle after it
 * (`requestIdleCallback`), and this page's own conversation reads having
 * been quiet a moment (`whenQuiet`) -- each bounded, so a hidden tab or a
 * browser without idle callbacks still reads, only later. Nothing here reads
 * anything; it only says when. */

/** The longest the idle wait holds a read (ms). */
export const IDLE_MOST = 1500
/** The longest the quiet wait holds it after that (ms). */
export const QUIET_MOST = 4000

export interface DrawnWorld {
  frame: (fn: () => void) => void
  idle: (fn: () => void, most: number) => void
  quiet: () => Promise<void>
}

type IdleWindow = { requestIdleCallback?: (fn: () => void, o: { timeout: number }) => number }

const browser = (): DrawnWorld => ({
  frame: (fn) => {
    /* a hidden tab draws no frames: never wait on one longer than the idle bound */
    let done = false
    const once = () => { if (!done) { done = true; fn() } }
    if (typeof requestAnimationFrame === 'function') requestAnimationFrame(once)
    window.setTimeout(once, IDLE_MOST)
  },
  idle: (fn, most) => {
    const ric = (window as unknown as IdleWindow).requestIdleCallback
    if (typeof ric === 'function') ric.call(window, fn, { timeout: most })
    else window.setTimeout(fn, 0)
  },
  /* asked lazily: the store is the page's, and a module reading this (the
     status store) need not load it to be tested */
  quiet: () => import('../fluid/store').then((m) => m.whenQuiet(150, QUIET_MOST), () => undefined),
})

/** Calls `fn` once the conversation on screen is drawn and the page idle.
 *  Returns a cancel: `fn` is then never called. */
export function afterDrawn(fn: () => void, world: DrawnWorld | null = null): () => void {
  if (!world && typeof window === 'undefined') { fn(); return () => {} }
  const w = world ?? browser()
  let cancelled = false
  w.frame(() => {
    if (cancelled) return
    w.idle(() => {
      if (cancelled) return
      void w.quiet().then(() => { if (!cancelled) fn() })
    }, IDLE_MOST)
  })
  return () => { cancelled = true }
}
