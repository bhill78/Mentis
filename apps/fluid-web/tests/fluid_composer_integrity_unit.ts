/* WHAT IS SENT IS WHAT IS SHOWN, AND WHAT ARRIVED IS WHAT WAS SENT
 * (src/fluid/composer/integrity.ts; instr-integrity, after four owner
 * instructions were recorded cut off and nothing said so). */
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { chars, editorDiffers, partsDiffer, partsText, receiptDiffers, receiptOf } from '../src/fluid/composer/integrity'
import { partsOf } from '../src/composer/draft'
import { sendKey } from '../src/fluid/composer/sendKey'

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

// 4. THE COMPOSER USES THEM, AND THE SEND KEYS ARE NEVER A PALETTE'S
const src = readFileSync(fileURLToPath(new URL('../src/fluid/Composer.tsx', import.meta.url)), 'utf8')
const go = src.slice(src.indexOf('const go = async'), src.indexOf('const onKeyDown'))
assert.ok(go.includes('editorDiffers(shown, draft.text)'), 'the send compares the editor with the draft')
assert.ok(go.indexOf('editorDiffers(') < go.indexOf('setBusy(true)'), 'before anything is sent')
assert.ok(go.includes('receiptDiffers(sent, got.received)'), 'the post compares the receipt with what was sent')
assert.ok(/if \(lost\) \{\s*op\.current = newOp\(\)/.test(go), 'a lost post keeps its words under a new key')
const keys = src.slice(src.indexOf('const onKeyDown'), src.indexOf('const reprobe'))
assert.ok(keys.includes('sendKey(e) === null && paletteKeys.current(e)'), 'a palette never takes a send key')
assert.equal(sendKey({ key: 'Enter', ctrlKey: true }), 'send')
assert.equal(sendKey({ key: 'Enter' }), null, 'a plain Enter is still the palette\'s pick')
console.log('fluid composer integrity: ok')

// 5. A PASTE WITH FILES KEEPS ITS WORDS
const paste = src.slice(src.indexOf('onPaste={'), src.indexOf('onKeyDown={onKeyDown}'))
assert.ok(paste.includes("if (!e.clipboardData.getData('text/plain')) e.preventDefault()"), 'only a paste of files alone is taken over; its text is never dropped')
console.log('fluid composer paste keeps words: ok')
