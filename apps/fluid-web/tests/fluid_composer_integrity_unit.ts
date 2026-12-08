/* WHAT IS SENT IS WHAT IS SHOWN, AND WHAT ARRIVED IS WHAT WAS SENT
 * (src/fluid/composer/integrity.ts; instr-integrity, after four owner
 * instructions were recorded cut off and nothing said so). */
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { afterPost, chars, editorDiffers, partsDiffer, partsText, pasteTakesOver, receiptDiffers, receiptOf } from '../src/fluid/composer/integrity'
import { partsOf } from '../src/composer/draft'
import { routeKey } from '../src/fluid/composer/sendKey'

const long = '## Verification and delivery\n\nFollow the established governing directions for scope control, Work lifecycle and review.\n'.repeat(80) + 'Determine whether adapting it is worth it — ünïcödé 😀.'

// 1. THE EDITOR AGAINST THE DRAFT
assert.equal(editorDiffers(long, long), null, 'the same words are no difference')
assert.equal(editorDiffers(null, long), null, 'no editor shown (preview, collapsed): nothing to compare')
const cut = long.slice(0, 6112)
const d = editorDiffers(long, cut)
assert.ok(d, 'a draft shorter than the editor is caught')
assert.equal(d!.at, 6112, 'it says where the two part')
assert.equal(d!.shown, chars(long))
assert.equal(d!.sending, chars(cut))
assert.ok(d!.tail.length > 0 && long.slice(6112).startsWith(d!.tail), 'it quotes what would have been lost')
assert.ok(editorDiffers(cut, long), 'a draft longer than the editor is caught too')

// 2. THE PARTS AGAINST THE WORDS
assert.equal(partsDiffer(partsOf(long, []), long), null, 'plain words are one part that spells them')
const marked = 'Ask about #Thermal drift today, then stop.'
const marks = [{ kind: 'topic' as const, topic: 'ent-0123456789ab', text: '#Thermal drift', start: 10 }]
assert.equal(partsDiffer(partsOf(marked, marks), marked), null, 'a typed reference is spelled by its part')
assert.ok(partsDiffer([{ type: 'text', text: marked.slice(0, 20) }], marked), 'parts that drop the tail are caught')

// 3. THE SERVER'S RECEIPT
assert.equal(partsText([{ type: 'text', text: 'a' }, { type: 'image', ref: 'adm-1' }, { type: 'topic', ref: 'ent-1', text: '#b' }, { type: 'text', text: 'c' }]), 'a#bc',
  'the words of every part that carries any, in order')
assert.equal(partsText([], 'only text'), 'only text', 'a body without parts is its text')
const sent = await receiptOf([{ type: 'text', text: long }])
assert.equal(sent.parts_text_chars, chars(long), 'counted in code points, as Python counts')
assert.equal(sent.parts_text_sha256, createHash('sha256').update(long, 'utf8').digest('hex'), 'SHA-256 of the UTF-8, as the server hashes')
assert.equal(receiptDiffers(sent, { parts_text_chars: chars(long), parts_text_sha256: sent.parts_text_sha256 }), null, 'an exact receipt passes')
assert.deepEqual(receiptDiffers(sent, { parts_text_chars: 6112, parts_text_sha256: 'x' }), { sent: chars(long), received: 6112 }, 'a short receipt is caught')
assert.ok(receiptDiffers(sent, { parts_text_chars: chars(long), parts_text_sha256: '0'.repeat(64) }), 'the same length with other words is caught')
assert.equal(receiptDiffers(sent, undefined), null, 'an older server without a receipt is not a difference')
assert.equal(receiptDiffers({ parts_text_chars: 3, parts_text_sha256: null }, { parts_text_chars: 3, parts_text_sha256: 'abc' }), null, 'without WebCrypto the count alone is compared')

console.log('fluid composer integrity checks: ok')

// 4. THE SEND KEYS ARE NEVER A PALETTE'S (`routeKey`, which both composers route through)
const taken: string[] = []
const palette = (e: never) => { taken.push(JSON.stringify(e)); return true }  // an open list that takes any key
const ctrlEnter = { key: 'Enter', ctrlKey: true }
assert.equal(routeKey(ctrlEnter, palette, false), 'send', 'Ctrl+Enter sends with a list open')
assert.equal(routeKey({ key: 'Enter', metaKey: true }, palette, false), 'send', 'Cmd+Enter sends with a list open')
assert.equal(routeKey({ key: 'Enter', altKey: true }, palette, false), 'record-only', 'Alt+Enter is never a pick either')
assert.equal(taken.length, 0, 'the open list was never asked about a send key, so it rewrote nothing')
assert.equal(routeKey({ key: 'Enter' }, palette, false), 'palette', 'a plain Enter is still the list\'s pick')
assert.equal(routeKey({ key: 'Tab' }, palette, false), 'palette')
assert.equal(routeKey({ key: 'ArrowDown' }, () => false, false), null, 'a key the list declines goes on')
assert.equal(routeKey(ctrlEnter, null, false), 'send', 'no list open: Ctrl+Enter sends')
assert.equal(routeKey(ctrlEnter, palette, true), 'composing', 'nothing is sent while an IME composes')
assert.equal(routeKey({ key: 'Enter' }, null, false), null, 'a plain Enter with no list is a newline')
const quiet = readFileSync(fileURLToPath(new URL('../src/quiet/composer/Composer.tsx', import.meta.url)), 'utf8')
const fluid = readFileSync(fileURLToPath(new URL('../src/fluid/Composer.tsx', import.meta.url)), 'utf8')
for (const [name, src] of [['fluid', fluid], ['quiet', quiet]] as const) {
  assert.ok(src.includes('routeKey(e, trigger ? paletteKeys.current : null, e.nativeEvent.isComposing)'), `${name} routes its keys through routeKey`)
  assert.ok(!/paletteKeys\.current\(e\)/.test(src), `${name} never hands a key to the list directly`)
}
console.log('composer send keys never a palette\'s: ok')

// 5. A PASTE WITH FILES KEEPS ITS WORDS
assert.equal(pasteTakesOver(1, ''), true, 'files alone: attached, nothing else pasted')
assert.equal(pasteTakesOver(1, 'six thousand words'), false, 'files with text: attached AND the text lands')
assert.equal(pasteTakesOver(0, 'text'), false)
console.log('fluid composer paste keeps words: ok')

// 6. AFTER A POST: everything kept when what arrived is not what was sent
assert.deepEqual(afterPost(null), { clearDraft: true, revokePreviews: true, clearReply: true, follow: true, newKey: false })
assert.deepEqual(afterPost({ sent: 8542, received: 6112 }), { clearDraft: false, revokePreviews: false, clearReply: false, follow: false, newKey: true },
  'words, previews, reply target and place stay; a resend is a new post')
console.log('fluid composer after-post: ok')
