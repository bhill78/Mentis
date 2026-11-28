/* WHAT A REFERENCE SAYS, DRAWN BESIDE IT (C3, D-intervention 2026-11-28).
 *
 * An ask that points to a post or a held text file used to show only its name
 * and an open button, so the owner had to leave the decision to learn what it
 * was about. The server now gives the opening of what it names
 * (`mentis/fluid/inspect.py` `excerpt`), and it is drawn under the reference,
 * folded after a few lines. This is the folding, apart from React, so it is
 * checkable (`tests/intervention_requests_unit.ts`). Presentation only. */

/** Lines shown before an excerpt folds. */
export const EXCERPT_LINES = 4
/** Characters shown before an excerpt folds. */
export const EXCERPT_CHARS = 280

/** Whether this excerpt is long enough to fold. */
export function folds(text: string | null | undefined): boolean {
  const t = (text ?? '').trim()
  return t.split('\n').length > EXCERPT_LINES || t.length > EXCERPT_CHARS
}

/** The folded opening: its first lines, cut at a word, marked where cut. */
export function folded(text: string | null | undefined): string {
  const t = (text ?? '').trim()
  if (!folds(t)) return t
  let head = t.split('\n').slice(0, EXCERPT_LINES).join('\n')
  if (head.length > EXCERPT_CHARS) {
    head = head.slice(0, EXCERPT_CHARS)
    const at = head.lastIndexOf(' ')
    if (at > EXCERPT_CHARS / 2) head = head.slice(0, at)
  }
  return head.trimEnd() + '…'
}
