/* SECURITY IN QUIET CHAT (auth providers), checked without a browser: the QR code matches a
 * reference encoder module for module; the client asks the server's routes with the client
 * header and says refusals in the server's words; the words the page uses; the dialog's three
 * tabs as they render; and the Brain menu offering Security only where the owner signs in. */
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { encode, svgPath } from '../src/quiet2/security/qr'
import { client, deviceName, lastUsedWords, nodeStatusWords, ordered, passphraseProblem, providerProblem, Refused, securityOffered, signedInWith, type Device, type Fetch, type Security } from '../src/quiet2/security/model'
import SecurityDialog, { QrPicture } from '../src/quiet2/security/Security'
import BrandMenu from '../src/surfaces/BrandMenu'

let checks = 0
const eq = (a: unknown, b: unknown, what: string) => { assert.deepEqual(a, b, what); checks++ }
const ok = (a: unknown, what: string) => { assert.ok(a, what); checks++ }

/* -- the QR code, against Project Nayuki's qrcodegen 1.8.0 (tests/fixtures/qr_reference.json) --- */
const all = JSON.parse(readFileSync(new URL('./fixtures/qr_reference.json', import.meta.url), 'utf8')) as { text: string; mask: number; chosen?: number; version: number; rows: string[] }[]
const cases = all.filter((c) => c.mask >= 0)
/* (the automatic mask may differ from the reference's: its penalty's finder rule is computed
   differently, and every mask gives a valid code; each mask's modules are what is checked) */
for (const c of cases) {
  const q = encode(c.text, c.mask)
  eq(q.version, c.version, `version for ${c.text.slice(0, 12)}…`)
  eq(q.rows.map((r) => r.map((d) => (d ? '1' : '0')).join('')), c.rows, `every module, mask ${c.mask}, ${c.text.slice(0, 12)}…`)
}
{
  const q = encode(cases[0].text)
  ok(q.mask >= 0 && q.mask < 8, 'a mask is chosen by the penalty')
  const { view, d } = svgPath(q)
  eq(view, q.size + 8, 'a four-module quiet zone')
  ok(d.startsWith('M'), 'the dark modules are a path')
  ok(renderToStaticMarkup(createElement(QrPicture, { text: cases[0].text })).includes('aria-label="QR code for your authenticator app"'), 'the picture is named')
}

/* -- the client ------------------------------------------------------------------------------ */
const sent: { url: string; init?: RequestInit }[] = []
const answers: Record<string, [number, unknown]> = {}
const fake: Fetch = async (url, init) => {
  sent.push({ url, init })
  const [status, body] = answers[url] ?? [200, { ok: true }]
  return new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } })
}
const api = client(fake)
await api.signOutOthers()
eq(sent.at(-1)!.url, '/api/owner/sessions/others', 'sign out everywhere else')
eq((sent.at(-1)!.init!.headers as Record<string, string>)['X-Mentis-Client'], '1', 'with the client header')
eq(sent.at(-1)!.init!.method, 'POST', '')
await api.mfaBegin('pass phrase here')
eq(JSON.parse(String(sent.at(-1)!.init!.body)), { passphrase: 'pass phrase here' }, 'no code sent when none is typed')
await api.changePassphrase('old one is long', 'new one is long!', '123456')
eq(JSON.parse(String(sent.at(-1)!.init!.body)), { current: 'old one is long', new: 'new one is long!', code: '123456' }, 'the change carries the code')
answers['/api/owner/mfa/disable'] = [401, { error: 'this installation asks for a code', kind: 'OwnerSecondFactorRequired' }]
try { await api.mfaDisable('x', ''); assert.fail('refused') } catch (e) {
  ok(e instanceof Refused && e.needsCode && !e.signedOut, 'a code is asked for, in the server\'s words')
  eq((e as Error).message, 'this installation asks for a code', '')
}
answers['/api/owner/security'] = [401, { error: 'log in', kind: 'OwnerAuthRequired' }]
try { await api.read(); assert.fail('refused') } catch (e) { ok(e instanceof Refused && e.signedOut, 'a lapsed session reads as signed out') }
answers['/api/owner/session'] = [200, { mode: 'trusted-local', configured: true }]
eq(await securityOffered(fake), false, 'trusted-local (DAY-TO-DAY): the menu offers no Security')
answers['/api/owner/session'] = [200, { mode: 'authenticated', configured: true }]
eq(await securityOffered(fake), true, 'a server the owner signs in to offers it')
answers['/api/owner/session'] = [500, {}]
eq(await securityOffered(fake), false, 'nothing is offered on a failed read')

/* -- words ----------------------------------------------------------------------------------- */
const now = Date.parse('2026-11-28T12:00:00Z')
eq(lastUsedWords('2026-11-28T11:59:30+00:00', now), 'just now', '')
eq(lastUsedWords('2026-11-28T11:40:00+00:00', now), '20 minutes ago', '')
eq(lastUsedWords('2026-11-28T11:00:00+00:00', now), '1 hour ago', '')
eq(lastUsedWords('2026-11-25T12:00:00+00:00', now), '3 days ago', '')
eq(lastUsedWords('2026-10-01T12:00:00+00:00', now), '2026-10-01', '')
eq(lastUsedWords(null, now), 'never used', '')
eq(deviceName({ device: 'Firefox on Linux', label: '', kind: 'cookie' }), 'Firefox on Linux', '')
eq(deviceName({ device: '', label: 'ci', kind: 'bearer' }), 'ci', '')
eq(deviceName({ device: '', label: '', kind: 'bearer' }), 'An owner tool', '')
eq(signedInWith('local'), 'passphrase', '')
eq(signedInWith('oidc:corp', [{ id: 'oidc:corp', label: 'Corp sign-in' }]), 'Corp sign-in', '')
eq(passphraseProblem('', 'x', 'x'), 'Type your current passphrase.', '')
eq(passphraseProblem('current one', 'short', 'short'), 'A passphrase is at least 12 characters.', '')
eq(passphraseProblem('current one', 'a long new one', 'a long new on'), 'The two new passphrases differ.', '')
eq(passphraseProblem('current one', 'a long new one', 'a long new one'), null, '')
eq(providerProblem({ name: 'corp', issuer: 'http://login.example.com', client_id: 'c', client_secret: 's' }, false), 'The issuer must be https.', '')
eq(providerProblem({ name: 'corp', issuer: 'https://login.example.com', client_id: 'c' }, false), 'The client secret is required.', '')
eq(providerProblem({ name: 'corp', issuer: 'https://login.example.com', client_id: 'c' }, true), null, 'an existing one keeps its secret')
eq(providerProblem({ name: 'c o', issuer: 'https://x', client_id: 'c', client_secret: 's' }, false), 'A short name: letters, digits, - or _.', '')
function dev(id: string, current: boolean, last: string): Device {
  return { id, kind: 'cookie', label: '', device: id, provider: 'local', created: null, last_used: last, expires: '', current }
}
{
  const o = ordered([dev('a', false, '2026-11-20T00:00:00Z'), dev('me', true, '2026-11-01T00:00:00Z'), dev('b', false, '2026-11-27T00:00:00Z')])
  eq(o.mine?.id, 'me', 'this device first')
  eq(o.others.map((d) => d.id), ['b', 'a'], 'then the others, most recent first')
}

/* -- the dialog renders (first paint: reading) and the menu row -------------------------------- */
const pending: Fetch = () => new Promise(() => {})
const html = renderToStaticMarkup(createElement(SecurityDialog, { onClose: () => {}, api: client(pending) }))
for (const words of ['Signed-in devices', 'Execution nodes', 'Sign-in methods', 'aria-modal="true"', 'Reading']) ok(html.includes(words), `the dialog shows ${words}`)
const menu = (onSecurity?: () => void) => createElement(BrandMenu, { name: 'b', atBrain: false, clickOnly: true, onSecurity })
ok(!renderToStaticMarkup(menu()).includes('Security'), 'no Security row unless offered')
void ({} as Security)

/* -- an execution node's link, as the front reports it (exec-nodes, `GET /private/nodes`) -------- */
{
  const now = Date.parse('2026-11-28T12:00:00Z')
  eq(nodeStatusWords({ status: 'linked', last_seen: '2026-11-28T12:00:00Z', runs: 0 }, now), 'linked now', 'a linked node')
  eq(nodeStatusWords({ status: 'linked', last_seen: '2026-11-28T12:00:00Z', runs: 2 }, now), 'linked now · 2 runs', 'a linked node with runs')
  eq(nodeStatusWords({ status: 'not linked', last_seen: '2026-11-28T10:00:00Z' }, now), 'not linked · last seen 2 hours ago', 'a node whose link went')
  eq(nodeStatusWords({ status: 'not linked', last_seen: null }, now), 'not linked · never seen', 'a node never linked')
  eq(nodeStatusWords({}, now), 'link status unknown', 'no front answered')
}

console.log(`quiet security: ${checks} checks`)
