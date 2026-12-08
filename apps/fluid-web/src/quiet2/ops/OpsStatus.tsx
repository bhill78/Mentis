/** One status line for every Operations pane (workspace and Monitor) whenever the source is not
 * live: loading, retrying a busy first read, paused, or showing a kept snapshot after a failure.
 * Resume / Retry now is always there when it applies (D-1, D-2). */
import { opsStatus, type SourceView } from './notes'

export default function OpsStatus({ view, onAction }: { view: SourceView; onAction: () => void }) {
  const status = opsStatus(view)
  if (!status) return null
  return <p className={`q-ops-warning q-ops-status${status.kind === 'paused' ? ' q-ops-paused' : ''}`} role={status.kind === 'failed' ? 'alert' : 'status'}
    data-ops-status={status.kind} data-ops-read-failed={status.kind === 'failed' ? '' : undefined} data-ops-auto-paused={status.action === 'Resume' ? '' : undefined}>
    <span>{status.text}</span>{status.action && <button type="button" className="q-btn q-btn-sm" onClick={onAction}>{status.action}</button>}
  </p>
}
