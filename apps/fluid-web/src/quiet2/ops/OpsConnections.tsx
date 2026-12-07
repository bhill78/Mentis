/** Original local instance editor; destinations authenticate in their own browser origin. */
import { useEffect, useId, useRef, useState, type KeyboardEvent } from 'react'
import { useLayer } from '../../fluid/frame/layer'
import type { OpsConnection } from './contract'
import { isConnection } from './projections'
import './editor.css'

export function connectionValue(value: OpsConnection): OpsConnection {
  const clean = { ...value, name: value.name.trim(), base_url: value.base_url.trim(), note: value.note.trim() }
  if (!isConnection(clean)) throw new Error('Enter a friendly name and an HTTP or HTTPS base URL without credentials, query or fragment.')
  return clean
}
export function connectionDestination(connection: OpsConnection): string {
  const url = new URL(connectionValue(connection).base_url)
  url.searchParams.set('operations', '1')
  return url.href
}

interface ConnectionEditorProps {
  connection: OpsConnection; existing: boolean; onClose: () => void
  onSave: (value: OpsConnection) => string | null; onDelete: () => string | null
}
function ConnectionEditor(props: ConnectionEditorProps) {
  const [value, setValue] = useState(props.connection), [error, setError] = useState<string | null>(null), [deleting, setDeleting] = useState(false)
  const dialog = useRef<HTMLDivElement>(null), title = useId()
  useEffect(() => {
    const opener = document.activeElement as HTMLElement | null
    dialog.current?.querySelector<HTMLInputElement>('input')?.focus()
    return () => { if (opener?.isConnected) opener.focus() }
  }, [])
  const keydown = (event: KeyboardEvent<HTMLDivElement>) => {
    event.stopPropagation()
    if (event.key === 'Escape') { event.preventDefault(); props.onClose() }
    if (event.key !== 'Tab') return
    const nodes = [...(dialog.current?.querySelectorAll<HTMLElement>('input,button:not(:disabled)') ?? [])].filter((e) => e.getClientRects().length)
    const first = nodes[0], last = nodes[nodes.length - 1]
    if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last?.focus() }
    else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first?.focus() }
  }
  const save = () => {
    try { const error = props.onSave(connectionValue(value)); if (error) setError(error); else props.onClose() }
    catch (error) { setError(error instanceof Error ? error.message : String(error)) }
  }
  return <div className="q-shell q-ops-editor-layer"><div className="q-modal-backdrop" onClick={(e) => { if (e.currentTarget === e.target) props.onClose() }}><div className="q-modal" style={{ width: 'min(480px,100%)' }} role="dialog" aria-modal="true" aria-labelledby={title} ref={dialog} onKeyDown={keydown}>
    <div className="q-modal-head"><div><span className="q-kicker">Local Connection Config</span><h3 id={title}>{props.existing ? `Edit Instance: ${props.connection.name}` : 'Add Mentis Instance'}</h3></div><button type="button" className="q-icon-btn" aria-label="Close instance editor" onClick={props.onClose}>×</button></div>
    <form className="q-modal-body" onSubmit={(e) => { e.preventDefault(); save() }}><div className="q-form-grid" style={{ gridTemplateColumns: '1fr' }}>
      <label>Friendly Name<input required value={value.name} onChange={(e) => setValue({ ...value, name: e.target.value })} placeholder="e.g. Office Brain, Staging, Desktop" /></label>
      <label>Mentis Base URL<input type="url" required value={value.base_url} onChange={(e) => setValue({ ...value, base_url: e.target.value })} placeholder="http://mentis.invalid:8780" /></label>
      <label>Note (optional)<input value={value.note} onChange={(e) => setValue({ ...value, note: e.target.value })} placeholder="e.g. SSH forward, Local desktop" /></label>
    </div><p className="q-modal-note">Switching opens the selected Mentis instance. It uses that instance’s own sign-in.</p>
    {error && <p role="alert">{error}</p>}
    {deleting ? <div className="q-form-box"><p>Delete this saved connection? The instance and its Brain are kept.</p><button type="button" className="q-btn q-btn-fail" onClick={() => { const error = props.onDelete(); if (error) setError(error); else props.onClose() }}>Delete Instance</button><button type="button" className="q-btn" onClick={() => setDeleting(false)}>Keep Instance</button></div> : <div className="q-modal-foot">{props.existing && <button type="button" className="q-btn q-btn-fail" onClick={() => setDeleting(true)}>Delete Instance</button>}<span className="q-ops-spacer" /><button type="button" className="q-btn" onClick={props.onClose}>Cancel</button><button type="submit" className="q-btn q-btn-accent">Save Instance</button></div>}
    </form></div></div></div>
}

export function useOpsConnections(props: { connections: OpsConnection[]; currentName: string; onSave: (connections: OpsConnection[]) => string | null; onNavigate: (url: string) => void }) {
  const [editor, setEditor] = useState<{ connection: OpsConnection; existing: boolean } | null>(null)
  const add = () => setEditor({ connection: { id: `instance-${crypto.randomUUID()}`, name: '', base_url: '', note: '' }, existing: false })
  useLayer(editor ? <ConnectionEditor key={editor.connection.id} {...editor} onClose={() => setEditor(null)} onSave={(value) => props.onSave(editor.existing ? props.connections.map((c) => c.id === value.id ? value : c) : [...props.connections, value])} onDelete={() => props.onSave(props.connections.filter((c) => c.id !== editor.connection.id))} /> : null)
  return {
    editing: !!editor,
    controls: <select className="q-select" aria-label="Switch Mentis instance" value="" onChange={(e) => { const connection = props.connections.find((c) => c.id === e.target.value); if (connection) props.onNavigate(connectionDestination(connection)) }}><option value="">{props.currentName}</option>{props.connections.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}</select>,
    settings: <><div className="q-inst-list">{props.connections.map((c) => <div className="q-mc-row" key={c.id}><div><strong>{c.name}</strong><div className="mono">{c.base_url}</div>{c.note && <div>{c.note}</div>}</div><button type="button" className="q-btn" aria-label={`Edit instance ${c.name}`} onClick={() => setEditor({ connection: c, existing: true })}>Edit</button></div>)}</div><button type="button" className="q-btn" onClick={add}>+ Add Instance</button></>,
  }
}
