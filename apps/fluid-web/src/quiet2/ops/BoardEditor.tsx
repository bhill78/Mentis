/** Saved projection modal ported from Antigravity; native Layer owns its portal. */
import { useEffect, useId, useRef, useState, type ChangeEvent, type KeyboardEvent } from 'react'
import { useLayer } from '../../fluid/frame/layer'
import type { OpsProjection, OpsSnapshot } from './contract'
import { cloneProjection, customColumns, defaultProjections, exportLocalLayout, isProjection, newProjection, parseConfiguration, readConfiguration, saveConfiguration, schemes, swimlanes, type OpsConfiguration } from './projections'
import './editor.css'

export interface BoardEditorProps {
  snapshot: OpsSnapshot | null; projection?: OpsProjection; preselectConversations?: string[]
  canDelete?: boolean; onSave: (board: OpsProjection) => string | null | Promise<string | null>
  onDelete?: (id: string) => string | null | Promise<string | null>; onClose: () => void
}
export function editorOptions(snapshot: OpsSnapshot | null, board: OpsProjection) {
  const mentis = snapshot?.mentis
  const conversations = (mentis?.conversations ?? []).filter((c) => !('is_load_harness' in c && c.is_load_harness))
  // Keep selected records which are outside the current time window; editing must not erase them.
  for (const id of board.conversations) if (!conversations.some((c) => c.id === id)) conversations.push({ id, name: id })
  const participants = [...new Set([...(mentis?.items ?? []).flatMap((w) => w.agents ?? []), ...board.participants])].sort((a, b) => a.localeCompare(b))
  const workflows = [...new Set([...(mentis?.workflows ?? []), ...(board.workflow && board.workflow !== '__none__' ? [board.workflow] : [])])]
  return { conversations, participants, workflows }
}
const selected = (e: ChangeEvent<HTMLSelectElement>) => Array.from(e.currentTarget.selectedOptions, (o) => o.value)
export function BoardEditorForm(props: BoardEditorProps) {
  const [board, setBoard] = useState<OpsProjection>(() => {
    const value = props.projection ? structuredClone(props.projection) : { ...newProjection(), conversations: [...(props.preselectConversations ?? [])] }
    if (!value.customCols.length) value.customCols = customColumns.map(([id]) => id)
    return value
  })
  const [error, setError] = useState<string | null>(null), [confirmDelete, setConfirmDelete] = useState(false), [saving, setSaving] = useState(false)
  const dialog = useRef<HTMLDivElement>(null), title = useId(), options = editorOptions(props.snapshot, board)
  const change = <K extends keyof OpsProjection>(key: K, value: OpsProjection[K]) => setBoard((b) => ({ ...b, [key]: value }))
  useEffect(() => { dialog.current?.querySelector<HTMLInputElement>('input[name="name"]')?.focus() }, [])
  const keydown = (e: KeyboardEvent<HTMLDivElement>) => {
    e.stopPropagation()
    if (e.key === 'Escape' && !saving) { e.preventDefault(); props.onClose() }
    if (e.key !== 'Tab') return
    const all = [...(dialog.current?.querySelectorAll<HTMLElement>('button:not(:disabled),input:not(:disabled),select:not(:disabled),[tabindex="0"]') ?? [])].filter((el) => el.getClientRects().length > 0)
    const first = all[0], last = all[all.length - 1]
    if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last?.focus() }
    else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first?.focus() }
  }
  const save = async () => {
    const value = { ...board, name: board.name.trim() }
    if (!isProjection(value)) { setError('Name the projection and select at least one custom column.'); return }
    setSaving(true)
    try { const error = await props.onSave(value); if (error) setError(error); else props.onClose() }
    catch (e) { setError(String((e as Error).message)) }
    finally { setSaving(false) }
  }
  const remove = async () => {
    if (!props.projection || !props.onDelete || !props.canDelete) return
    setSaving(true)
    try { const error = await props.onDelete(board.id); if (error) setError(error); else props.onClose() }
    catch (e) { setError(String((e as Error).message)) }
    finally { setSaving(false) }
  }
  return <div className="q-shell q-ops-editor-layer"><div className="q-modal-backdrop" onClick={(e) => { if (e.target === e.currentTarget && !saving) props.onClose() }}><div className="q-modal" role="dialog" aria-modal="true" aria-labelledby={title} ref={dialog} onKeyDown={keydown}><div className="q-modal-head"><div><span className="q-kicker">Saved Work Projection</span><h3 id={title}>{props.projection ? `Edit Projection: ${props.projection.name}` : 'Create Saved Work Projection'}</h3></div><button type="button" className="q-icon-btn" aria-label="Close projection editor" disabled={saving} onClick={props.onClose}>×</button></div>
    <form className="q-modal-body" onSubmit={(e) => { e.preventDefault(); void save() }}><p className="q-modal-note">A board is a reusable saved projection over existing Mentis Work across selected Conversations, Workflows, and participants. It never creates a new Project entity or duplicates Work records — any Conversation can participate in multiple boards.</p>
      <fieldset disabled={saving}><div className="q-form-grid"><label>Board Projection Name<input name="name" required value={board.name} onChange={(e) => change('name', e.target.value)} placeholder="e.g. Release Qualification, Quiet UI & Runtime, Caretaker Queue" /></label><label>Column Scheme (not limited to SDLC)<select value={board.scheme} onChange={(e) => change('scheme', e.target.value as OpsProjection['scheme'])}>{schemes.map(([v, label]) => <option key={v} value={v}>{label}</option>)}</select></label></div>
      {board.scheme === 'custom' && <div className="q-form-box"><span className="q-kicker">Select Columns</span><div className="q-chip-row">{customColumns.map(([id, label]) => <label className="q-chk" key={id}><input type="checkbox" checked={board.customCols.includes(id)} onChange={(e) => change('customCols', e.target.checked ? [...board.customCols, id] : board.customCols.filter((c) => c !== id))} />{label}</label>)}</div></div>}
      <div className="q-form-grid"><label>Swimlanes<select value={board.swimlane} onChange={(e) => change('swimlane', e.target.value as OpsProjection['swimlane'])}>{swimlanes.map(([v, label]) => <option key={v} value={v}>{label}</option>)}</select></label><label>Workflow Filter<select value={board.workflow} onChange={(e) => change('workflow', e.target.value)}><option value="">All Workflows</option><option value="__none__">No Named Workflow (General)</option>{options.workflows.map((w) => <option key={w} value={w}>{w}</option>)}</select></label></div>
      <div className="q-form-grid"><label>Conversations included in this projection (Ctrl/Cmd-click for multi-conversation project view)<select multiple size={5} value={board.conversations} onChange={(e) => change('conversations', selected(e))}>{options.conversations.map((c) => <option key={c.id} value={c.id}>{c.name}{c.work_count != null ? ` (${c.work_count} work)` : ''}</option>)}</select></label><label>Participants / Owners (Ctrl/Cmd-click for multi-owner projection)<select multiple size={5} value={board.participants} onChange={(e) => change('participants', selected(e))}>{options.participants.map((p) => <option key={p} value={p}>@{p.replace(/^@/, '')}</option>)}</select></label></div>
      <div className="q-form-box"><span className="q-kicker">Hygiene &amp; Default Density</span><div className="q-chip-row">{([['hideLoadHarness', 'Hide load-harness'], ['hideTestMarked', 'Exclude explicit TEST/DISPOSABLE/e2e'], ['onlyMetCompleted', 'Completed: objective_met only'], ['listView', 'Default to compact grouped list']] as const).map(([key, label]) => <label className="q-chk" key={key}><input type="checkbox" checked={board[key]} onChange={(e) => change(key, e.target.checked)} />{label}</label>)}</div></div></fieldset>
      {error && <p role="alert">{error}</p>}{confirmDelete ? <div className="q-form-box" role="group" aria-label="Confirm deletion"><p>Delete “{board.name}”? Existing Mentis Work is preserved.</p><button type="button" className="q-btn q-btn-fail" disabled={saving} onClick={() => void remove()}>Delete Projection</button><button type="button" className="q-btn" disabled={saving} onClick={() => setConfirmDelete(false)}>Keep Projection</button></div> : <div className="q-modal-foot">{props.projection && props.canDelete && props.onDelete && <button type="button" className="q-btn q-btn-fail" disabled={saving} onClick={() => setConfirmDelete(true)}>Delete Projection</button>}<span className="q-ops-spacer" /><button type="button" className="q-btn" disabled={saving} onClick={props.onClose}>Cancel</button><button type="submit" className="q-btn q-btn-accent" disabled={saving}>{saving ? 'Saving…' : 'Save Projection'}</button></div>}
    </form></div></div></div>
}
export default function BoardEditor(props: BoardEditorProps) {
  const opener = useRef(typeof document === 'undefined' ? null : document.activeElement as HTMLElement | null)
  useEffect(() => () => { if (opener.current?.isConnected) opener.current.focus() }, [])
  useLayer(<BoardEditorForm {...props} />)
  return null
}

/** Original settings controls, browser-local and Brain scoped. Parent applies the
 * returned layout/connections as well as boards; none are silently discarded. */
export function ProjectionSettings({ brainKey, onApplied, onApply }: { brainKey: string; onApplied: (value: OpsConfiguration) => void; onApply?: (value: OpsConfiguration) => Promise<string | null> | string | null }) {
  const [message, setMessage] = useState<string | null>(null), [resetting, setResetting] = useState(false)
  const file = useRef<HTMLInputElement>(null)
  const apply = async (value: OpsConfiguration) => {
    try {
      const error = onApply ? await onApply(value) : saveConfiguration(brainKey, value)
      if (error) setMessage(error)
      else { if (!onApply) onApplied(value); setMessage('Operations configuration saved.'); setResetting(false) }
    } catch (e) { setMessage(String((e as Error).message)) }
  }
  const exportConfig = () => {
    const held = readConfiguration(brainKey)
    if (held.state === 'corrupt') { setMessage(held.error); return }
    const url = URL.createObjectURL(new Blob([exportLocalLayout(held.value)], { type: 'application/json' }))
    const a = document.createElement('a'); a.href = url; a.download = 'mentis-quiet-ops-projections.json'; a.click(); window.setTimeout(() => URL.revokeObjectURL(url), 0)
  }
  return <section className="q-ops-projection-settings" aria-label="Saved Work Projections"><h3>Saved Work Projections</h3><div className="q-chip-row"><button type="button" className="q-btn" onClick={exportConfig}>Export Projections</button><button type="button" className="q-btn" onClick={() => file.current?.click()}>Import Projections</button><button type="button" className="q-btn" onClick={() => setResetting(true)}>Reset Default Boards</button></div><input type="file" accept="application/json,.json" ref={file} hidden onChange={async (e) => {
    const input = e.currentTarget, chosen = input.files?.[0]
    try { if (chosen) { if (chosen.size > 2 * 1024 * 1024) throw new Error('Configuration exceeds 2 MB.'); apply(parseConfiguration(await chosen.text())) } }
    catch (e) { setMessage(`Import failed: ${String((e as Error).message)}`) } finally { input.value = '' }
  }} />{resetting && <div className="q-form-box"><p>Replace saved projections with the four default boards? Layout and connections are kept.</p><button type="button" className="q-btn" onClick={() => {
    const held = readConfiguration(brainKey); if (held.state === 'corrupt') { setMessage(held.error); return }
    const next = { ...held.value, boards: defaultProjections() }, fallback = `board:${next.boards[0].id}` as const
    const known = (s: string) => !s.startsWith('board:') || next.boards.some((b) => s === `board:${b.id}`)
    if (!known(next.layout.primary)) next.layout.primary = fallback
    for (const slot of ['s1', 's2'] as const) if (!known(next.layout.surfaces[slot])) next.layout.surfaces[slot] = fallback
    apply(next)
  }}>Reset Boards</button><button type="button" className="q-btn" onClick={() => setResetting(false)}>Keep Boards</button></div>}{message && <p role="status">{message}</p>}</section>
}
export { cloneProjection }
