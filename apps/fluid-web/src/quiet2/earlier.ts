/* EARLIER POSTS, AS THE READER SCROLLS UP (M5).
 *
 * A conversation opens on its latest window. Scrolling upward to the top of
 * what is read reads the window before it, by itself, and the reader stays
 * exactly where they were: the post they were looking at keeps its place on
 * the screen while the earlier posts arrive above it.
 *
 * Only the reader's own upward move asks: opening a conversation at its top,
 * or a scroll the page makes, reads nothing earlier. The "Read earlier posts"
 * control stays for a keyboard and for whoever cannot scroll further. */

/** How close to the top (px above the sentinel's bottom edge) an upward
 *  scroll starts reading the earlier page, so it is usually there before
 *  the reader reaches it. */
export const EARLIER_AHEAD = 480

/** WHETHER AN UPWARD MOVE ASKS FOR THE EARLIER PAGE: the reader moved up
 *  (`up`), and the top of what is read (the sentinel's bottom edge) is within
 *  `ahead` px below the pane's top edge -- or already showing. */
export const wantsEarlier = (up: boolean, sentinelBottom: number, paneTop: number, ahead = EARLIER_AHEAD): boolean =>
  up && sentinelBottom > paneTop - ahead

/** Where the reader is: the first post showing in the pane and how far below
 *  the pane's top edge it sits; else (nothing drawn as a post is showing) the
 *  pane's height, to keep the distance from the bottom instead. */
export type ScrollAnchor = { id: string; offset: number } | { height: number }

export function anchorIn(pane: HTMLElement): ScrollAnchor {
  const top = pane.getBoundingClientRect().top
  for (const el of pane.querySelectorAll<HTMLElement>('.q2-stream [data-post]')) {
    const r = el.getBoundingClientRect()
    if (r.bottom > top + 1) return { id: el.dataset.post!, offset: r.top - top }
  }
  return { height: pane.scrollHeight }
}

/** HOW FAR TO MOVE so the anchor is where it was: the post's offset now less
 *  its offset then, or how much taller the pane grew. */
export const correction = (a: ScrollAnchor, now: { offset?: number | null; height: number }): number =>
  'id' in a ? (now.offset == null ? 0 : now.offset - a.offset) : now.height - a.height

/** Puts the reader back at `a`. */
export function restoreAnchor(pane: HTMLElement, a: ScrollAnchor) {
  const el = 'id' in a ? pane.querySelector<HTMLElement>(`.q2-stream [data-post="${CSS.escape(a.id)}"]`) : null
  const offset = el ? el.getBoundingClientRect().top - pane.getBoundingClientRect().top : null
  const by = correction(a, { offset, height: pane.scrollHeight })
  if (by) pane.scrollTop += by
}

/** KEEP RESTORING WHILE THE INSERTED PAGE SETTLES. The first render is not
 *  the last layout: light posts receive their secondary fields afterwards,
 *  and those can change everything above the reader. Each observed change
 *  restores the same post and extends one bounded quiet period. */
export const ANCHOR_SETTLE_MS = 750
type Timer = ReturnType<typeof setTimeout>
export function settlingAnchor(
  put: () => void,
  settled: () => void,
  wait = ANCHOR_SETTLE_MS,
  later: (fn: () => void, ms: number) => Timer = setTimeout,
  cancel: (timer: Timer) => void = clearTimeout,
) {
  let timer: Timer | null = null
  let stopped = false
  const changed = () => {
    if (stopped) return
    put()
    if (timer !== null) cancel(timer)
    const mine = later(() => {
      if (stopped || timer !== mine) return
      stopped = true
      timer = null
      settled()
    }, wait)
    timer = mine
  }
  const stop = () => {
    if (stopped) return
    stopped = true
    if (timer !== null) cancel(timer)
    timer = null
  }
  return { changed, stop }
}
