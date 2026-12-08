/** Answers given while the inspector is open (D-5, TEST-LIVE-OPS.md): an ask that was offered and
 * has left Needs You is answered. It is never offered as owed again, even before the next board
 * read says so, and the host reads the board again at once. */

/** The asks shown before that are no longer answerable now. */
export function leftNeedsYou(shownBefore: ReadonlySet<string>, answerableNow: ReadonlySet<string>): string[] {
  return [...shownBefore].filter((a) => !answerableNow.has(a))
}

/** Owed rows still to offer: not answerable through Needs You and not answered here. */
export function stillOwed<T extends { expectation: string }>(owed: readonly T[], answerable: ReadonlySet<string>, answeredHere: ReadonlySet<string>): T[] {
  return owed.filter((r) => !answerable.has(r.expectation) && !answeredHere.has(r.expectation))
}
