/* OPERATIONS SETTINGS, DRAWN AS QUIET DRAWS ITS OWN (owner feedback 2026-12-07).
 *
 * Quiet's Settings panel (Quiet2.tsx `Settings`, opened from the global dock's
 * pill) is the model: icon tabs over sections, segmented choices, Quiet's own
 * classes. Three kinds of setting are kept apart, each in its own tab:
 *
 *   General    Mentis-wide and shared with Quiet: Quiet's own Backgrounds and
 *              theme (Look.tsx `LookGallery`, reused as it is). A change here
 *              is the same change in Quiet.
 *   Workspace  this Operations workspace: its columns, the primary side, the
 *              conversation restored or receded, how much the background is
 *              dimmed behind the boards (opsLook.ts), auto-refresh, and the
 *              Mentis instances it can switch to.
 *   Boards     the saved board projections: each board's own configuration
 *              (its editor), and export, import and reset.
 *
 * What the snapshot does not report (its data boundaries) is not a setting:
 * it is information about the data, shown by the top bar's ⓘ (OpsAbout). */
import { useState, type ReactNode } from 'react'
import { LookGallery } from '../Look'
import { opsSlots, type OpsLayout, type OpsProjection, type OpsSlot } from './contract'
import { schemeLabel } from './columns'
import { setOpsLook, useOpsLook } from './opsLook'

export type OpsSettingsTab = 'general' | 'workspace' | 'boards'

/** The slot the conversation is in, shown or receded; null when no pane holds it. */
export function conversationSlot(layout: OpsLayout): OpsSlot | null {
  const all: OpsSlot[] = layout.arr === 'one' ? ['primary'] : layout.arr === 'two' ? ['primary', 's1'] : ['primary', 's1', 's2']
  return all.find((s) => (s === 'primary' ? layout.primary : layout.surfaces[s]) === 'conv') ?? null
}

/** The layout with the conversation receded (or restored). Unchanged where
 *  there is no conversation pane, or only one pane to recede it beside. */
export function withConversationReceded(layout: OpsLayout, receded: boolean): OpsLayout {
  const slot = conversationSlot(layout)
  if (!slot || layout.arr === 'one') return layout
  if (receded) return { ...layout, recededSlot: slot }
  return layout.recededSlot === slot ? { ...layout, recededSlot: null } : layout
}

function Choice<T extends string>({ label, value, options, onChange, disabled }: {
  label: string; value: T; options: { v: T; label: ReactNode; title?: string }[]; onChange: (v: T) => void; disabled?: boolean
}) {
  return (
    <div className="q2-set-row">
      <span className="q2-set-label">{label}</span>
      <span className="q2-seg" role="radiogroup" aria-label={label}>
        {options.map((o) => (
          <button type="button" key={o.v} role="radio" aria-checked={value === o.v} title={o.title} disabled={disabled} onClick={() => onChange(o.v)}>{o.label}</button>
        ))}
      </span>
    </div>
  )
}

const Glyph = ({ a }: { a: OpsLayout['arr'] }) => (
  <svg width="18" height="14" viewBox="0 0 18 14" aria-hidden="true" fill="none" stroke="currentColor" strokeWidth="1.3">
    <rect x=".65" y=".65" width="16.7" height="12.7" rx="2" />
    {a !== 'one' && <path d={a === 'two' ? 'M9 1v12' : 'M6.5 1v12M11.5 1v12'} />}
  </svg>
)

export interface OpsSettingsProps {
  layout: OpsLayout
  onLayout: (layout: OpsLayout) => void
  /** this workspace's data refresh controls (auto-refresh) */
  refresh?: ReactNode
  /** the Mentis instances this workspace can switch to */
  instances?: ReactNode
  /** export, import and reset of the saved projections */
  projectionTools?: ReactNode
  projections: Pick<OpsProjection, 'id' | 'name' | 'scheme'>[]
  onEditProjection?: (id: string) => void
  onNewProjection?: () => void
  /** a tab to open on, for tests and for a host that knows why it is opening */
  initialTab?: OpsSettingsTab
}

export default function OpsSettings(props: OpsSettingsProps) {
  const { layout, onLayout } = props
  const [tab, setTab] = useState<OpsSettingsTab>(props.initialTab ?? 'workspace')
  const look = useOpsLook()
  const conv = conversationSlot(layout)
  const receded = !!conv && layout.recededSlot === conv
  return (
    <div className="q2-settings-panel q-ops-settings-panel" role="group" aria-label="Operations settings">
      <div className="q2-settings-tabs" role="tablist" aria-label="Settings">
        <button type="button" role="tab" aria-selected={tab === 'general'} onClick={() => setTab('general')} title="General: backgrounds and theme, shared with Quiet" data-ops-settings-tab="general">
          <svg width="18" height="18" viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" strokeWidth="1.5">
            <path d="M12 3a9 9 0 0 0 0 18c1.1 0 1.8-.8 1.8-1.7 0-.5-.2-.9-.5-1.2-.3-.4-.5-.8-.5-1.3 0-1 .8-1.8 1.8-1.8h2.1A4.3 4.3 0 0 0 21 10.7C21 6.4 17 3 12 3Z" />
            <circle cx="7.5" cy="11" r="1.2" /><circle cx="10" cy="7" r="1.2" /><circle cx="15" cy="7" r="1.2" />
          </svg>
          <span>General</span>
        </button>
        <button type="button" role="tab" aria-selected={tab === 'workspace'} onClick={() => setTab('workspace')} title="This Operations workspace" data-ops-settings-tab="workspace">
          <Glyph a="three" /><span>Workspace</span>
        </button>
        <button type="button" role="tab" aria-selected={tab === 'boards'} onClick={() => setTab('boards')} title="Saved boards and their configuration" data-ops-settings-tab="boards">
          <svg width="18" height="16" viewBox="0 0 18 14" aria-hidden="true" fill="none" stroke="currentColor" strokeWidth="1.3"><rect x=".65" y=".65" width="4.5" height="12.7" rx="1" /><rect x="6.75" y=".65" width="4.5" height="8.7" rx="1" /><rect x="12.85" y=".65" width="4.5" height="10.7" rx="1" /></svg>
          <span>Boards</span>
        </button>
      </div>
      {tab === 'general' && <section aria-label="General">
        <h2>Backgrounds and theme <span>shared with Quiet</span></h2>
        <LookGallery />
      </section>}
      {tab === 'workspace' && <>
        <section aria-label="Layout">
          <h2>Layout</h2>
          <Choice label="Columns" value={layout.arr} onChange={(arr) => onLayout({ ...layout, arr, recededSlot: null })} options={[
            { v: 'one', label: <><Glyph a="one" /> One</>, title: 'One pane' },
            { v: 'two', label: <><Glyph a="two" /> Two</>, title: 'Two panes' },
            { v: 'three', label: <><Glyph a="three" /> Three</>, title: 'Three panes' },
          ]} />
          <Choice label="Primary side" value={layout.side} onChange={(side) => onLayout({ ...layout, side })} options={[
            { v: 'left', label: 'Left' }, { v: 'right', label: 'Right' },
          ]} />
          <Choice label="Conversation is" value={receded ? 'receded' : 'shown'} disabled={!conv || layout.arr === 'one'}
            onChange={(v) => onLayout(withConversationReceded(layout, v === 'receded'))} options={[
              { v: 'shown', label: 'Restored', title: 'Restore the conversation to its pane' },
              { v: 'receded', label: 'Receded', title: 'Let the conversation recede to the edge; the boards take its space' },
            ]} />
          {(!conv || layout.arr === 'one') && <p className="q2-set-note">{conv ? 'Recede needs another pane beside the conversation.' : 'No conversation is open beside the boards.'}</p>}
          <p className="q2-set-note">Drag the dividers between panes to resize them. {opsSlots(layout).length} pane{opsSlots(layout).length === 1 ? '' : 's'} shown.</p>
        </section>
        <section aria-label="Background in Operations">
          <h2>Background <span>this workspace</span></h2>
          <label className="q2-set-range"><span className="q2-set-label">Dimming</span>
            <input type="range" min="0" max="100" value={look.dim} aria-label="Background dimming in Operations" onChange={(e) => setOpsLook({ dim: Number(e.target.value) })} />
            <output>{look.dim}%</output>
          </label>
          <p className="q2-set-note">The picture, theme and reading surface are General settings, shared with Quiet. Dimming applies to Operations only.</p>
        </section>
        {props.refresh && <section aria-label="Data refresh"><h2>Data refresh</h2>{props.refresh}</section>}
        {props.instances && <section aria-label="Mentis instances"><h2>Mentis instances</h2>{props.instances}</section>}
      </>}
      {tab === 'boards' && <>
        <section aria-label="Saved boards">
          <h2>Saved boards <span>{props.projections.length}</span></h2>
          <ul className="q-ops-set-boards">
            {props.projections.map((b) => <li key={b.id}>
              <span><b>{b.name}</b> <span className="q2-set-note">{schemeLabel(b.scheme)}</span></span>
              {props.onEditProjection && <button type="button" className="q2-link-quiet" aria-label={`Configure board ${b.name}`} onClick={() => props.onEditProjection?.(b.id)}>Configure…</button>}
            </li>)}
          </ul>
          {props.onNewProjection && <button type="button" className="q2-link-quiet" onClick={props.onNewProjection}>+ New board</button>}
        </section>
        {props.projectionTools && <section aria-label="Export and import" className="q-ops-set-tools">{props.projectionTools}</section>}
      </>}
    </div>
  )
}
