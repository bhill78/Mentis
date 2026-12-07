/* WHAT IS SENT IS WHAT IS SHOWN, AND WHAT ARRIVED IS WHAT WAS SENT.
 *
 * Four owner instructions were recorded cut off mid-sentence, and the server's
 * own receipt showed the browser had sent exactly the cut text
 * (fleet-20261207/TRUNCATION.md). Nothing then said so: not the composer, not
 * the record. These checks make a loss between the editor and the record
 * impossible to miss rather than impossible to notice:
 *
 *  - BEFORE SENDING, the words the post is built from are compared with what
 *    the editor shows (`editorDiffers`), and the parts built from them with the
 *    words themselves (`partsDiffer`). A difference refuses the send and says
 *    so; the editor's text is what stays.
 *  - AFTER SENDING, the server's receipt of what it received
 *    (`received: {parts_text_chars, parts_text_sha256}`, the post door's
 *    `Asked::received` / `fluid.commands.received`) is compared with the same
 *    measure of what was sent (`receiptDiffers`). A difference keeps the words
 *    in the composer and says so.
 *
 * No imports from React: this is the part that has to be right, so it is
 * testable without a DOM (tests/fluid_composer_integrity_unit.ts). */

/** The words of every part that carries any, joined in order: what the
 *  server's receipt measures. A body without parts is its `text`. */
export function partsText(parts: unknown, text?: unknown): string {
  const list = Array.isArray(parts) ? parts : []
  if (!list.length) return typeof text === 'string' ? text : ''
  return list.map((p) => (p && typeof p === 'object' && typeof (p as { text?: unknown }).text === 'string' ? (p as { text: string }).text : '')).join('')
}

/** Characters as the server counts them (Unicode code points, Python's `len`). */
export const chars = (s: string): number => [...s].length

export interface Differs { shown: number; sending: number; at: number; tail: string }

/** Where two texts first differ, for a message the owner can act on. */
function firstDifference(a: string, b: string): number {
  const n = Math.min(a.length, b.length)
  let i = 0
  while (i < n && a[i] === b[i]) i++
  return i
}

/** THE EDITOR AGAINST THE DRAFT. `editor` is the textarea's own value, or
 *  null when no editor is shown (a preview, a collapsed composer): then there
 *  is nothing on screen to disagree with. */
export function editorDiffers(editor: string | null | undefined, draft: string): Differs | null {
  if (editor === null || editor === undefined || editor === draft) return null
  const at = firstDifference(editor, draft)
  return { shown: chars(editor), sending: chars(draft), at, tail: editor.slice(at, at + 60) }
}

/** THE PARTS AGAINST THE WORDS: the leading parts built from the draft's text
 *  (prose and the references typed into it) must spell exactly that text. */
export function partsDiffer(textParts: unknown, draft: string): Differs | null {
  const spelled = partsText(textParts, '')
  if (spelled === draft) return null
  const at = firstDifference(spelled, draft)
  return { shown: chars(draft), sending: chars(spelled), at, tail: draft.slice(at, at + 60) }
}

export interface Receipt { parts_text_chars: number; parts_text_sha256: string | null }

/** SHA-256 of the UTF-8, in hex; null where the page has no WebCrypto
 *  (an insecure origin), and then only the count is compared. */
export async function sha256Hex(s: string): Promise<string | null> {
  const subtle = (globalThis as { crypto?: Crypto }).crypto?.subtle
  if (!subtle) return null
  const digest = await subtle.digest('SHA-256', new TextEncoder().encode(s))
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, '0')).join('')
}

export async function receiptOf(parts: unknown, text?: unknown): Promise<Receipt> {
  const words = partsText(parts, text)
  return { parts_text_chars: chars(words), parts_text_sha256: await sha256Hex(words) }
}

/** THE SERVER'S RECEIPT AGAINST WHAT WAS SENT. An answer without a receipt
 *  (an older server) is not a difference: there is nothing to compare. */
export function receiptDiffers(sent: Receipt, received: unknown): { sent: number; received: number } | null {
  if (!received || typeof received !== 'object') return null
  const r = received as { parts_text_chars?: unknown; parts_text_sha256?: unknown }
  const count = typeof r.parts_text_chars === 'number' ? r.parts_text_chars : Number(r.parts_text_chars)
  if (!Number.isFinite(count)) return null
  const sameCount = count === sent.parts_text_chars
  const sameHash = sent.parts_text_sha256 === null || typeof r.parts_text_sha256 !== 'string' || r.parts_text_sha256 === sent.parts_text_sha256
  return sameCount && sameHash ? null : { sent: sent.parts_text_chars, received: count }
}

export const editorMessage = (d: Differs) =>
  `Not sent: the words this would send (${d.sending} characters) are not what the editor shows (${d.shown} characters), from character ${d.at + 1}${d.tail ? ` ("${d.tail}…")` : ''}. The editor's text is kept as it is shown; read it and send again.`

export const partsMessage = (d: Differs) =>
  `Not sent: the post built from your words (${d.sending} characters) does not spell them (${d.shown} characters), from character ${d.at + 1}. Nothing was sent; your words are unchanged.`

export const receiptMessage = (d: { sent: number; received: number }) =>
  `Mentis recorded this post, but what it received (${d.received} characters) is not what was sent (${d.sent} characters). Your words are kept here: compare them with the post, and edit it or send them again.`

/** WHAT A PASTE DOES WITH ITS FILES: attaches them always, and takes the
 *  paste over (no text inserted) only when it brings no words. Office and
 *  some browsers put an image of copied text beside the text, and taking
 *  every file paste over dropped all of its words (instr-integrity F2). */
export const pasteTakesOver = (files: number, text: string): boolean => files > 0 && !text

/** WHAT FOLLOWS A RECORDED POST. Normally the draft is emptied, its
 *  attachment previews released, the reply let go, and a first post goes on
 *  into its new Conversation. When what arrived is not what was sent
 *  (`lost`), the words, the previews, the reply target and the place all
 *  stay, so the message is seen and sending again is the same reply, under a
 *  new key so it is a new post. */
export function afterPost(lost: { sent: number; received: number } | null) {
  const kept = !!lost
  return { clearDraft: !kept, revokePreviews: !kept, clearReply: !kept, follow: !kept, newKey: kept }
}
