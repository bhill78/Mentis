/* SECURITY, as Quiet Chat shows it (auth providers): who is signed in where, the execution nodes,
 * and how the owner signs in. Everything here is read from and asked of the server
 * (`mentis/web/owner_routes.py`); nothing is decided in the page. Kept free of React so the unit
 * check can run it without a browser (tests/quiet_security_unit.ts). */

export interface Device {
  id: string
  kind: 'cookie' | 'bearer'
  label: string
  device: string
  provider: string
  created: string | null
  last_used: string | null
  expires: string
  current: boolean
}

export interface NodeRow {
  id: string
  node: string | null
  label: string
  created: string | null
  last_used: string | null
  expires: string
  /** from the front that holds the links: `unknown` when no front answered */
  status?: 'linked' | 'not linked' | 'unknown'
  /** now while linked, else when its link went; null when never linked or unknown */
  last_seen?: string | null
  /** runs it carries now, when the front said */
  runs?: number
}

export interface Provider {
  name: string
  id: string
  label: string
  issuer: string
  client_id: string
  redirect_uri: string | null
  has_secret: boolean
  usable: boolean
  bound: { provider: string; subject: string; label: string; created: string }[]
}

export interface Security {
  mode: 'trusted-local' | 'authenticated'
  exposed: boolean
  current: string | null
  devices: Device[]
  nodes: NodeRow[]
  node_links: boolean
  passphrase: { set: boolean; set_at: string | null }
  mfa: { available: boolean; enabled: boolean; enrolled: string | null; recovery_left: number }
  providers: Provider[]
}

export type Fetch = (url: string, init?: RequestInit) => Promise<Response>

export class Refused extends Error {
  constructor(message: string, readonly status: number, readonly kind: string | null) { super(message) }
  /** the session ended or was never there: the page offers to sign in again */
  get signedOut(): boolean { return this.status === 401 && (this.kind === 'OwnerAuthRequired' || this.kind === null) }
  /** the server wants a code from the authenticator as well */
  get needsCode(): boolean { return this.kind === 'OwnerSecondFactorRequired' }
}

const HEADERS = { 'X-Mentis-Client': '1', 'Content-Type': 'application/json' }

export function client(fetcher: Fetch = (u, i) => fetch(u, i)) {
  async function ask<T>(method: 'GET' | 'POST', path: string, body?: unknown): Promise<T> {
    const r = await fetcher(path, { method, credentials: 'same-origin', cache: 'no-store',
      headers: method === 'GET' ? { 'X-Mentis-Client': '1' } : HEADERS,
      body: method === 'POST' ? JSON.stringify(body ?? {}) : undefined })
    const j = await r.json().catch(() => ({})) as Record<string, unknown>
    if (!r.ok) throw new Refused(typeof j.error === 'string' ? j.error : `refused (${r.status})`, r.status, typeof j.kind === 'string' ? j.kind : null)
    return j as T
  }
  function post<T = { ok: boolean }>(path: string, body?: unknown): Promise<T> { return ask<T>('POST', path, body) }
  return {
    read: () => ask<Security>('GET', '/api/owner/security'),
    signOut: (id: string) => post('/api/owner/sessions/revoke', { id }),
    signOutOthers: () => post<{ ok: boolean; ended: number }>('/api/owner/sessions/others'),
    changePassphrase: (current: string, next: string, code?: string) => post('/api/owner/passphrase', { current, new: next, ...(code ? { code } : {}) }),
    mfaBegin: (passphrase: string, code?: string) => post<{ secret: string; uri: string }>('/api/owner/mfa/begin', { passphrase, ...(code ? { code } : {}) }),
    mfaConfirm: (code: string) => post<{ recovery_codes: string[] }>('/api/owner/mfa/confirm', { code }),
    mfaDisable: (passphrase: string, code: string) => post('/api/owner/mfa/disable', { passphrase, code }),
    mfaRecovery: (passphrase: string, code: string) => post<{ recovery_codes: string[] }>('/api/owner/mfa/recovery', { passphrase, code }),
    pairNode: (label: string) => post<{ node: string; code: string; commands: string[]; expires: string }>('/api/owner/nodes/pair', { label }),
    saveProvider: (p: { name: string; label: string; issuer: string; client_id: string; client_secret?: string; passphrase: string; code?: string }) => post('/api/owner/providers/save', p),
    removeProvider: (name: string) => post('/api/owner/providers/remove', { name }),
    linkProvider: (provider: string, passphrase: string, code?: string) => post<{ redirect: string }>('/api/owner/oidc/link', { provider, passphrase, ...(code ? { code } : {}) }),
    unlink: (provider: string, subject: string) => post('/api/owner/bindings/remove', { provider, subject }),
  }
}

export type Client = ReturnType<typeof client>

/** "Firefox on Linux", else the label the device was given, else what kind of thing it is. */
export function deviceName(d: Pick<Device, 'device' | 'label' | 'kind'>): string {
  const named = d.device?.trim() || d.label?.trim()
  if (named) return named
  return d.kind === 'bearer' ? 'An owner tool' : 'A browser'
}

/** How it signed in, in words. */
export function signedInWith(provider: string, providers: Pick<Provider, 'id' | 'label'>[] = []): string {
  if (!provider || provider === 'local') return 'passphrase'
  return providers.find((p) => p.id === provider)?.label ?? provider.replace(/^oidc:/, '')
}

/** "just now", "5 minutes ago", "3 hours ago", "2 days ago", or the date. */
export function lastUsedWords(iso: string | null, now: number = Date.now()): string {
  if (!iso) return 'never used'
  const t = Date.parse(iso)
  if (Number.isNaN(t)) return 'at an unknown time'
  const s = Math.max(0, Math.round((now - t) / 1000))
  if (s < 90) return 'just now'
  const m = Math.round(s / 60)
  if (m < 60) return `${m} minutes ago`
  const h = Math.round(m / 60)
  if (h < 36) return `${h} hour${h === 1 ? '' : 's'} ago`
  const d = Math.round(h / 24)
  if (d < 14) return `${d} days ago`
  return new Date(t).toISOString().slice(0, 10)
}

/** This device first, then the others by most recent use. */
export function ordered(devices: Device[]): { mine: Device | null; others: Device[] } {
  const mine = devices.find((d) => d.current) ?? null
  const others = devices.filter((d) => !d.current).sort((a, b) => (Date.parse(b.last_used ?? '') || 0) - (Date.parse(a.last_used ?? '') || 0))
  return { mine, others }
}

/** What the trusted-local installation says instead of sign-in settings. */
export const TRUSTED_WORDS = 'This installation trusts its local owner: nobody signs in here, so there are no passphrase, two-step or sign-in settings to change. Execution nodes are still listed below.'

export const MIN_PASSPHRASE = 12

/** A passphrase change's own checks, before it is sent. */
export function passphraseProblem(current: string, next: string, again: string): string | null {
  if (!current) return 'Type your current passphrase.'
  if (next.length < MIN_PASSPHRASE) return `A passphrase is at least ${MIN_PASSPHRASE} characters.`
  if (next !== again) return 'The two new passphrases differ.'
  if (next === current) return 'The new passphrase is the one you have now.'
  return null
}

/** The issuer form's own checks, before it is sent (the server checks again). */
export function providerProblem(p: { name: string; issuer: string; client_id: string; client_secret?: string }, existing: boolean): string | null {
  if (!/^[A-Za-z0-9_-]{1,40}$/.test(p.name)) return 'A short name: letters, digits, - or _.'
  let u: URL
  try { u = new URL(p.issuer) } catch { return 'The issuer is an address like https://login.example.com.' }
  const loop = ['localhost', '127.0.0.1', '[::1]'].includes(u.hostname)
  if (u.protocol !== 'https:' && !(u.protocol === 'http:' && loop)) return 'The issuer must be https.'
  if (!p.client_id.trim()) return 'The client id is required.'
  if (!existing && !p.client_secret) return 'The client secret is required.'
  return null
}

/** Where to sign in again, coming back here. */
export function loginHref(here: string = typeof location !== 'undefined' ? location.pathname + location.search : '/'): string {
  return '/owner/login?next=' + encodeURIComponent(here)
}

/** Whether the Brain menu offers Security: wherever the owner signs in. A trusted-local
 *  installation (DAY-TO-DAY) has no sign-in, and its menu stays exactly as it was. */
export async function securityOffered(fetcher: Fetch = (u, i) => fetch(u, i)): Promise<boolean> {
  try {
    const r = await fetcher('/api/owner/session', { headers: { 'X-Mentis-Client': '1' }, cache: 'no-store', credentials: 'same-origin' })
    if (!r.ok) return false
    const j = await r.json() as { mode?: string | null; configured?: boolean }
    return j.mode === 'authenticated' && !!j.configured
  } catch { return false }
}

/** How one node's link stands, in the page's words: the front's status and when it was last seen. */
export function nodeStatusWords(n: Pick<NodeRow, 'status' | 'last_seen' | 'runs'>, now: number = Date.now()): string {
  if (n.status === 'linked') return n.runs ? `linked now · ${n.runs} run${n.runs === 1 ? '' : 's'}` : 'linked now'
  if (n.status === 'not linked') return n.last_seen ? `not linked · last seen ${lastUsedWords(n.last_seen, now)}` : 'not linked · never seen'
  return 'link status unknown'
}
