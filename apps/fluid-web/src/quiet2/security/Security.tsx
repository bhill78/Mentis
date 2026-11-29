import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { client, deviceName, lastUsedWords, loginHref, ordered, passphraseProblem, providerProblem, Refused, signedInWith, TRUSTED_WORDS, type Client, type Security as Picture } from './model'
import { encode, svgPath } from './qr'
import './security.css'

/* SECURITY (auth providers): one place in Quiet Chat's Brain menu for who is signed in where,
 * the execution nodes, and how the owner signs in. A modal card over the page, like the Danger
 * Zone: Esc closes it, Tab stays inside. What changes how the owner signs in asks for the
 * passphrase again (and a code, with two-step on): the server insists, the page only asks. */

type Tab = 'devices' | 'nodes' | 'signin'

export default function SecurityDialog({ onClose, api: given }: { onClose: () => void; api?: Client }) {
  const api = useMemo(() => given ?? client(), [given])
  const [tab, setTab] = useState<Tab>('devices')
  const [pic, setPic] = useState<Picture | null>(null)
  const [error, setError] = useState<Refused | Error | null>(null)
  const [said, setSaid] = useState<string | null>(null)
  const [reads, setReads] = useState(0)
  const close = useRef<HTMLButtonElement>(null)
  useEffect(() => { close.current?.focus() }, [])
  useEffect(() => {
    let live = true
    api.read().then((p) => { if (live) { setPic(p); setError(null) } }, (e: Error) => { if (live) setError(e) })
    return () => { live = false }
  }, [api, reads])
  const reread = (words?: string) => { if (words) setSaid(words); setReads((n) => n + 1) }
  const signedOut = error instanceof Refused && error.signedOut

  return (
    <div className="q2-danger-veil q2-sec-veil" onPointerDown={(e) => { if (e.target === e.currentTarget) onClose() }} onKeyDown={(e) => {
      if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); onClose(); return }
      if (e.key !== 'Tab') return
      const all = [...e.currentTarget.querySelectorAll<HTMLElement>('input:not(:disabled), button:not(:disabled), a[href]')]
      if (!all.length) return
      const i = all.indexOf(document.activeElement as HTMLElement)
      const n = e.shiftKey ? (i <= 0 ? all.length - 1 : i - 1) : (i === -1 || i === all.length - 1 ? 0 : i + 1)
      e.preventDefault(); all[n].focus()
    }}>
      <div className="q2-sec" role="dialog" aria-modal="true" aria-labelledby="q2-sec-title">
        <header className="q2-sec-head">
          <h2 id="q2-sec-title">Security</h2>
          <button ref={close} type="button" className="q2-surface-close" aria-label="Close security" onClick={onClose}>×</button>
        </header>
        <nav className="q2-sec-tabs" role="tablist" aria-label="Security">
          {([['devices', 'Signed-in devices'], ['nodes', 'Execution nodes'], ['signin', 'Sign-in methods']] as [Tab, string][]).map(([k, words]) => (
            <button key={k} type="button" role="tab" aria-selected={tab === k} className={'q2-sec-tab' + (tab === k ? ' on' : '')} onClick={() => { setTab(k); setSaid(null) }}>{words}</button>
          ))}
        </nav>
        {said && <p className="q2-sec-said" role="status">{said}</p>}
        {signedOut
          ? <p className="q2-sec-said" role="alert">You are signed out on this device. <a href={loginHref()}>Sign in again</a></p>
          : error ? <p className="q2-sec-refused" role="alert">Could not read the security settings: {error.message}</p>
          : !pic ? <p role="status">Reading…</p>
          : <div className="q2-sec-body" role="tabpanel">
              {tab === 'devices' && <Devices pic={pic} api={api} reread={reread} />}
              {tab === 'nodes' && <Nodes pic={pic} api={api} reread={reread} />}
              {tab === 'signin' && <SignIn pic={pic} api={api} reread={reread} />}
            </div>}
      </div>
    </div>
  )
}

interface Part { pic: Picture; api: Client; reread: (words?: string) => void }

function useAct() {
  const [busy, setBusy] = useState(false)
  const [refused, setRefused] = useState<string | null>(null)
  const run = async (f: () => Promise<unknown>, after?: (got: unknown) => void) => {
    setBusy(true); setRefused(null)
    try { const got = await f(); after?.(got) } catch (e) {
      if (e instanceof Refused && e.signedOut) { location.assign(loginHref()); return }
      setRefused(e instanceof Error ? e.message : String(e))
    } finally { setBusy(false) }
  }
  return { busy, refused, run, setRefused }
}

function Devices({ pic, api, reread }: Part) {
  const { mine, others } = ordered(pic.devices)
  const act = useAct()
  const row = (d: typeof pic.devices[number], current: boolean) => (
    <li key={d.id} className="q2-sec-row">
      <span className="q2-sec-row-text">
        <b>{deviceName(d)}</b>{current && <span className="q2-sec-here"> · this device</span>}
        <span className="q2-sec-sub">signed in with {signedInWith(d.provider, pic.providers)} · last used {lastUsedWords(d.last_used)}{d.label && d.label !== d.device ? ` · ${d.label}` : ''}</span>
      </span>
      <button type="button" className="q2-link-quiet" disabled={act.busy} onClick={() => act.run(() => api.signOut(d.id), () => {
        if (current) location.assign(loginHref()); else reread(`${deviceName(d)} is signed out.`)
      })}>Sign out</button>
    </li>
  )
  if (pic.mode === 'trusted-local') return <p className="q2-sec-note">{TRUSTED_WORDS}</p>
  return (
    <>
      <h3>This device</h3>
      <ul className="q2-sec-list">{mine ? row(mine, true) : <li className="q2-sec-sub">This page is not using a sign-in of its own.</li>}</ul>
      <h3>Other devices</h3>
      {others.length
        ? <ul className="q2-sec-list">{others.map((d) => row(d, false))}</ul>
        : <p className="q2-sec-sub">No other device is signed in.</p>}
      {others.length > 0 && (
        <button type="button" className="q2-sec-primary" disabled={act.busy} onClick={() => act.run(() => api.signOutOthers(), () => reread('Every other device is signed out.'))}>Sign out everywhere else</button>
      )}
      {act.refused && <p className="q2-sec-refused" role="alert">{act.refused}</p>}
    </>
  )
}

function Nodes({ pic, api, reread }: Part) {
  const act = useAct()
  const [label, setLabel] = useState('')
  const [paired, setPaired] = useState<{ node: string; code: string; commands: string[]; expires: string } | null>(null)
  const [revoking, setRevoking] = useState<string | null>(null)
  return (
    <>
      <p className="q2-sec-note">An execution node is another machine that runs agents for this Mentis. Its credential only opens its own link: it can never sign in as you.</p>
      {pic.nodes.length
        ? <ul className="q2-sec-list">{pic.nodes.map((n) => (
            <li key={n.id} className="q2-sec-row">
              <span className="q2-sec-row-text"><b>{n.label || n.node}</b>
                <span className="q2-sec-sub">{n.node} · paired {lastUsedWords(n.created)} · last seen {lastUsedWords(n.last_used)}</span></span>
              {revoking === n.id
                ? <span className="q2-sec-confirm">Revoke it? Its link closes and it must be paired again.
                    <button type="button" className="q2-sec-danger" disabled={act.busy} onClick={() => act.run(() => api.signOut(n.id), () => { setRevoking(null); reread(`${n.label || n.node} is revoked.`) })}>Revoke</button>
                    <button type="button" className="q2-link-quiet" onClick={() => setRevoking(null)}>Keep it</button></span>
                : <button type="button" className="q2-link-quiet" onClick={() => setRevoking(n.id)}>Revoke</button>}
            </li>))}</ul>
        : <p className="q2-sec-sub">No execution node is paired.</p>}
      <h3>Pair a new node</h3>
      {!pic.node_links && <p className="q2-sec-sub">Node links are off on this server. They are turned on where the server is started with node links (MENTIS_NODE_LINKS=1).</p>}
      {paired
        ? <div className="q2-sec-pair">
            <p>Run this on the new machine within ten minutes (the code works once):</p>
            {paired.commands.map((c) => <Copyable key={c} text={c} />)}
            <p className="q2-sec-sub">It will appear here as <b>{paired.node}</b> once it has joined.</p>
            <button type="button" className="q2-link-quiet" onClick={() => { setPaired(null); reread() }}>Done</button>
          </div>
        : <form className="q2-sec-form" onSubmit={(e) => { e.preventDefault(); act.run(() => api.pairNode(label), (got) => setPaired(got as typeof paired)) }}>
            <label><span>Name for the machine</span><input value={label} maxLength={80} placeholder="e.g. build box" onChange={(e) => setLabel(e.target.value)} disabled={!pic.node_links} /></label>
            <button type="submit" className="q2-sec-primary" disabled={act.busy || !pic.node_links}>Make a pairing code</button>
          </form>}
      {act.refused && <p className="q2-sec-refused" role="alert">{act.refused}</p>}
    </>
  )
}

function Copyable({ text }: { text: string }) {
  const [done, setDone] = useState(false)
  return (
    <div className="q2-sec-copy"><code>{text}</code>
      <button type="button" className="q2-link-quiet" onClick={() => { void navigator.clipboard?.writeText(text).then(() => setDone(true)) }}>{done ? 'Copied' : 'Copy'}</button>
    </div>
  )
}

/** The passphrase (and a code with two-step on), asked again before a sign-in change. */
function Proof({ mfa, children, submit, busy, words }: { mfa: boolean; children?: ReactNode; busy: boolean; words: string; submit: (passphrase: string, code: string) => void }) {
  const [p, setP] = useState('')
  const [c, setC] = useState('')
  return (
    <form className="q2-sec-form" onSubmit={(e) => { e.preventDefault(); submit(p, c.trim()) }}>
      {children}
      <label><span>Your passphrase</span><input type="password" autoComplete="current-password" value={p} onChange={(e) => setP(e.target.value)} required /></label>
      {mfa && <label><span>Code from your authenticator app (or a recovery code)</span><input inputMode="numeric" autoComplete="one-time-code" value={c} onChange={(e) => setC(e.target.value)} required /></label>}
      <button type="submit" className="q2-sec-primary" disabled={busy || !p}>{words}</button>
    </form>
  )
}

function SignIn({ pic, api, reread }: Part) {
  if (pic.mode === 'trusted-local') return <p className="q2-sec-note">{TRUSTED_WORDS}</p>
  return (
    <>
      <Passphrase pic={pic} api={api} reread={reread} />
      <TwoStep pic={pic} api={api} reread={reread} />
      <Providers pic={pic} api={api} reread={reread} />
    </>
  )
}

function Passphrase({ pic, api, reread }: Part) {
  const act = useAct()
  const [open, setOpen] = useState(false)
  const [cur, setCur] = useState(''), [next, setNext] = useState(''), [again, setAgain] = useState(''), [code, setCode] = useState('')
  const problem = passphraseProblem(cur, next, again)
  return (
    <section>
      <h3>Passphrase</h3>
      <p className="q2-sec-sub">Set {pic.passphrase.set_at ? lastUsedWords(pic.passphrase.set_at) : 'at installation'}. Changing it signs out every other device.</p>
      {!open ? <button type="button" className="q2-link-quiet" onClick={() => setOpen(true)}>Change passphrase</button>
        : <form className="q2-sec-form" onSubmit={(e) => { e.preventDefault(); if (problem) { act.setRefused(problem); return } act.run(() => api.changePassphrase(cur, next, code || undefined), () => { setOpen(false); setCur(''); setNext(''); setAgain(''); setCode(''); reread('Your passphrase is changed. Every other device is signed out.') }) }}>
            <label><span>Current passphrase</span><input type="password" autoComplete="current-password" value={cur} onChange={(e) => setCur(e.target.value)} /></label>
            <label><span>New passphrase (at least 12 characters)</span><input type="password" autoComplete="new-password" value={next} onChange={(e) => setNext(e.target.value)} /></label>
            <label><span>The new passphrase again</span><input type="password" autoComplete="new-password" value={again} onChange={(e) => setAgain(e.target.value)} /></label>
            {pic.mfa.enabled && <label><span>Code from your authenticator app</span><input inputMode="numeric" autoComplete="one-time-code" value={code} onChange={(e) => setCode(e.target.value)} /></label>}
            <span className="q2-sec-acts"><button type="submit" className="q2-sec-primary" disabled={act.busy}>Change it</button><button type="button" className="q2-link-quiet" onClick={() => setOpen(false)}>Cancel</button></span>
          </form>}
      {act.refused && <p className="q2-sec-refused" role="alert">{act.refused}</p>}
    </section>
  )
}

export function QrPicture({ text }: { text: string }) {
  const { view, d } = useMemo(() => svgPath(encode(text)), [text])
  return <svg className="q2-sec-qr" viewBox={`0 0 ${view} ${view}`} role="img" aria-label="QR code for your authenticator app" shapeRendering="crispEdges"><rect width={view} height={view} fill="#fff" /><path d={d} fill="#000" /></svg>
}

function TwoStep({ pic, api, reread }: Part) {
  const act = useAct()
  const [step, setStep] = useState<'idle' | 'proof' | 'scan' | 'codes' | 'off' | 'renew'>('idle')
  const [enrol, setEnrol] = useState<{ secret: string; uri: string } | null>(null)
  const [codes, setCodes] = useState<string[]>([])
  const [code, setCode] = useState('')
  const on = pic.mfa.enabled
  return (
    <section>
      <h3>Two-step sign-in</h3>
      <p className="q2-sec-sub">{on ? `On since ${lastUsedWords(pic.mfa.enrolled)}: signing in asks for a code from your authenticator app as well. ${pic.mfa.recovery_left} recovery codes left.` : 'Off. When on, signing in asks for a code from an authenticator app as well as your passphrase.'}</p>
      {step === 'idle' && (on
        ? <span className="q2-sec-acts"><button type="button" className="q2-link-quiet" onClick={() => setStep('renew')}>New recovery codes</button><button type="button" className="q2-link-quiet" onClick={() => setStep('off')}>Turn off</button></span>
        : <button type="button" className="q2-link-quiet" onClick={() => setStep('proof')}>Turn on</button>)}
      {step === 'proof' && <Proof mfa={false} busy={act.busy} words="Continue" submit={(p) => act.run(() => api.mfaBegin(p), (got) => { setEnrol(got as typeof enrol); setStep('scan') })} />}
      {step === 'scan' && enrol && (
        <form className="q2-sec-form" onSubmit={(e) => { e.preventDefault(); act.run(() => api.mfaConfirm(code.trim()), (got) => { setCodes((got as { recovery_codes: string[] }).recovery_codes); setStep('codes') }) }}>
          <p>Scan this with your authenticator app (or type the key into it):</p>
          <QrPicture text={enrol.uri} />
          <Copyable text={enrol.secret} />
          <label><span>Then type the code it shows</span><input inputMode="numeric" autoComplete="one-time-code" value={code} onChange={(e) => setCode(e.target.value)} required /></label>
          <span className="q2-sec-acts"><button type="submit" className="q2-sec-primary" disabled={act.busy}>Turn on two-step sign-in</button><button type="button" className="q2-link-quiet" onClick={() => { setStep('idle'); setEnrol(null) }}>Cancel</button></span>
        </form>)}
      {step === 'codes' && (
        <div className="q2-sec-pair">
          <p><b>Save these recovery codes</b> somewhere safe. Each one signs you in once if you lose your authenticator. They are not shown again.</p>
          <ol className="q2-sec-codes">{codes.map((c) => <li key={c}><code>{c}</code></li>)}</ol>
          <Copyable text={codes.join('\n')} />
          <button type="button" className="q2-sec-primary" onClick={() => { setStep('idle'); setCodes([]); setCode(''); reread(on ? 'New recovery codes are ready; the old ones no longer work.' : 'Two-step sign-in is on.') }}>I have saved them</button>
        </div>)}
      {step === 'off' && <Proof mfa busy={act.busy} words="Turn off two-step sign-in" submit={(p, c) => act.run(() => api.mfaDisable(p, c), () => { setStep('idle'); reread('Two-step sign-in is off.') })}><button type="button" className="q2-link-quiet" onClick={() => setStep('idle')}>Cancel</button></Proof>}
      {step === 'renew' && <Proof mfa busy={act.busy} words="Make new recovery codes" submit={(p, c) => act.run(() => api.mfaRecovery(p, c), (got) => { setCodes((got as { recovery_codes: string[] }).recovery_codes); setStep('codes') })}><button type="button" className="q2-link-quiet" onClick={() => setStep('idle')}>Cancel</button></Proof>}
      {act.refused && <p className="q2-sec-refused" role="alert">{act.refused}</p>}
    </section>
  )
}

function Providers({ pic, api, reread }: Part) {
  const act = useAct()
  const [adding, setAdding] = useState(false)
  const [linking, setLinking] = useState<string | null>(null)
  const [f, setF] = useState({ name: '', label: '', issuer: '', client_id: '', client_secret: '' })
  const existing = pic.providers.some((p) => p.name === f.name)
  return (
    <section>
      <h3>Sign-in providers</h3>
      <p className="q2-sec-sub">Sign in with an identity provider (OpenID Connect: your company's sign-in, Google, Microsoft, Keycloak, Authentik and others, including directories behind them). None is needed: the passphrase always works.</p>
      {pic.providers.length > 0 && <ul className="q2-sec-list">{pic.providers.map((p) => (
        <li key={p.id} className="q2-sec-row q2-sec-provider">
          <span className="q2-sec-row-text"><b>{p.label}</b><span className="q2-sec-sub">{p.issuer}{p.usable ? '' : ' · not usable yet (check the issuer and secret)'}</span>
            {p.bound.length
              ? p.bound.map((b) => <span key={b.subject} className="q2-sec-sub">linked: {b.label || b.subject} <button type="button" className="q2-link-quiet" disabled={act.busy} onClick={() => act.run(() => api.unlink(b.provider, b.subject), () => reread('That account is unlinked; its sign-ins have ended.'))}>Unlink</button></span>)
              : <span className="q2-sec-sub">no account linked yet: signing in with it is refused until you link yours</span>}
          </span>
          <span className="q2-sec-acts">
            <button type="button" className="q2-link-quiet" disabled={!p.usable} onClick={() => setLinking(linking === p.id ? null : p.id)}>Link my account</button>
            <button type="button" className="q2-link-quiet" disabled={act.busy} onClick={() => act.run(() => api.removeProvider(p.name), () => reread(`${p.label} is removed.`))}>Remove</button>
          </span>
          {linking === p.id && <Proof mfa={pic.mfa.enabled} busy={act.busy} words={`Continue to ${p.label}`} submit={(pp, c) => act.run(() => api.linkProvider(p.id, pp, c || undefined), (got) => location.assign((got as { redirect: string }).redirect))} />}
        </li>))}</ul>}
      {!adding ? <button type="button" className="q2-link-quiet" onClick={() => setAdding(true)}>Add a sign-in provider</button>
        : <Proof mfa={pic.mfa.enabled} busy={act.busy} words="Save provider" submit={(pp, c) => {
            const problem = providerProblem(f, existing)
            if (problem) { act.setRefused(problem); return }
            act.run(() => api.saveProvider({ ...f, client_secret: f.client_secret || undefined, passphrase: pp, code: c || undefined }), () => { setAdding(false); setF({ name: '', label: '', issuer: '', client_id: '', client_secret: '' }); reread('The provider is saved. Link your account to sign in with it.') })
          }}>
            <p className="q2-sec-sub">Register Mentis with the provider first, with this redirect address: <code>{location.origin}/owner/oidc/callback</code></p>
            <label><span>Short name</span><input value={f.name} placeholder="corp" onChange={(e) => setF({ ...f, name: e.target.value })} required /></label>
            <label><span>Shown as</span><input value={f.label} placeholder="Company sign-in" onChange={(e) => setF({ ...f, label: e.target.value })} /></label>
            <label><span>Issuer</span><input value={f.issuer} placeholder="https://login.example.com" onChange={(e) => setF({ ...f, issuer: e.target.value })} required /></label>
            <label><span>Client id</span><input value={f.client_id} onChange={(e) => setF({ ...f, client_id: e.target.value })} required /></label>
            <label><span>Client secret{existing ? ' (leave empty to keep the saved one)' : ''}</span><input type="password" autoComplete="off" value={f.client_secret} onChange={(e) => setF({ ...f, client_secret: e.target.value })} /></label>
            <button type="button" className="q2-link-quiet" onClick={() => setAdding(false)}>Cancel</button>
          </Proof>}
      {act.refused && <p className="q2-sec-refused" role="alert">{act.refused}</p>}
    </section>
  )
}
