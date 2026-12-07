/** Port of preserved prototype/app.js:2586-2683. External observations never become Work.
 * EC4/host seam: pass `external` explicitly; the shared contract is owned by the integrator.
 * Source/record fields match mars/external::{Snapshot, types::SourceReport}; age is seconds.
 * Labels must be admitted configuration, never filenames, session titles or error text.
 */
import type { ReactNode } from 'react'
import type { OpsSurfaceHostProps } from './contract'
import './external.css'

export type ExternalAdapter = 'git_v1' | 'job_index_v1' | 'cli_index_v1' | 'release_index_v1'
export type ExternalState = 'ready' | 'disabled' | 'unsupported' | 'denied' | 'malformed' | 'unavailable' | 'timeout' | 'truncated'
export type ExternalStatus = 'unknown' | 'queued' | 'running' | 'succeeded' | 'failed' | 'cancelled' | 'built' | 'installed' | 'serving'
export type ExternalBasis = 'producer_reported' | 'process_observed' | 'git_observed' | 'manifest_present'
export type ExternalProcess = 'running' | 'exited' | 'mismatch' | 'unavailable' | 'denied' | 'unsupported'
export type ExternalDiagnostic = 'exit_failure' | 'checks_failed' | 'process_mismatch' | 'identity_unavailable' | 'budget_exceeded'
export interface ExternalChecks { passed: number; failed: number; skipped: number; errors: number }
export type ExternalRecord =
  | { kind: 'git'; id: string; head: string | null; detached: boolean; dirty_count: number | null; commit_time: number | null }
  | { kind: 'job'; id: string; status: ExternalStatus; basis: ExternalBasis; exit_code: number | null; duration_ms: number | null; checks: ExternalChecks | null; diagnostic: ExternalDiagnostic | null }
  | { kind: 'cli'; id: string; runtime: 'claude' | 'codex' | 'antigravity' | 'kimi' | 'other'; status: ExternalStatus; process: ExternalProcess }
  | { kind: 'release'; id: string; commit: string; status: ExternalStatus; basis: ExternalBasis }
export interface ExternalSource {
  node_id: string; generation: number; label: string; age_s: number | null
  freshness: 'fresh' | 'stale' | 'offline'
  report: { source_id: string; adapter: ExternalAdapter; observed_at: number | null; state: ExternalState; truncated: boolean; more: number | null; records: ExternalRecord[] }
}
/** authorization_required carries no source labels, counts or records. */
export type ExternalSnapshot = { format: 1; state: 'ready'; sources: ExternalSource[] }
  | { format: 1; state: 'authorization_required' | 'unavailable'; sources?: never }
export type ExternalProps = Pick<OpsSurfaceHostProps, 'slot' | 'totalPanes' | 'side' | 'onRecede' | 'onClose'> & {
  external?: ExternalSnapshot | null
  /** Host supplies its clock tick, including while polling is paused. No collection occurs here. */
  elapsedSinceRead_s?: number
}

const stateWords: Record<ExternalState, string> = { ready: 'Reported', disabled: 'Disabled', unsupported: 'Unsupported', denied: 'Access denied', malformed: 'Malformed report', unavailable: 'Unavailable', timeout: 'Timed out', truncated: 'Truncated' }
const statusWords: Record<ExternalStatus, string> = { unknown: 'Unknown', queued: 'Queued', running: 'Running', succeeded: 'Succeeded', failed: 'Failed', cancelled: 'Cancelled', built: 'Built', installed: 'Installed', serving: 'Serving' }
const basisWords: Record<ExternalBasis, string> = { producer_reported: 'Producer reported', process_observed: 'Process observed', git_observed: 'Git observed', manifest_present: 'Manifest present' }
const processWords: Record<ExternalProcess, string> = { running: 'Running (identity verified)', exited: 'Exited', mismatch: 'Identity mismatch', unavailable: 'Unavailable', denied: 'Access denied', unsupported: 'Unsupported' }
const diagnosticWords: Record<ExternalDiagnostic, string> = { exit_failure: 'Nonzero exit', checks_failed: 'Checks failed', process_mismatch: 'Process identity mismatch', identity_unavailable: 'Process identity unavailable', budget_exceeded: 'Collection budget exceeded' }
const runtimeWords = { claude: 'Claude', codex: 'Codex', antigravity: 'Antigravity', kimi: 'Kimi', other: 'Other' }
const adapters: ExternalAdapter[] = ['git_v1', 'job_index_v1', 'cli_index_v1', 'release_index_v1']
const id = (value: string) => /^[a-zA-Z0-9_-]{1,96}$/.test(value) ? value : 'Unreported'
// This is a display guard, not an authorization boundary. No arbitrary strings/objects are dumped.
export const externalLabel = (value: string) => value && value.length <= 256 && !/[\\/:<>\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/.test(value) ? value : 'Configured source'
const numeric = (value: number | null | undefined) => value != null && Number.isFinite(value) && value >= 0
const amount = (value: number | null | undefined) => numeric(value) ? String(value) : 'Unreported'
const head = (value: string | null) => value && /^(?:[\da-f]{40}|[\da-f]{64})$/i.test(value) ? value.slice(0, 10) : 'Unreported'
export function externalAge(seconds: number | null | undefined): string {
  if (!numeric(seconds)) return 'Age unavailable'
  const n = Math.floor(seconds!)
  return `${n < 60 ? `${n}s` : n < 3600 ? `${Math.floor(n / 60)}m` : n < 86400 ? `${Math.floor(n / 3600)}h` : `${Math.floor(n / 86400)}d`} old`
}
export function externalFreshness(source: ExternalSource, elapsed = 0): string {
  if (source.freshness === 'offline') return 'Offline · held observation'
  if (!numeric(source.age_s)) return 'Freshness unavailable'
  return source.freshness === 'stale' || source.age_s! + (numeric(elapsed) ? elapsed : 0) >= 300 ? 'Stale · held observation' : 'Fresh'
}
const timestamp = (seconds: number | null) => {
  if (!numeric(seconds)) return 'Unreported'
  const d = new Date(seconds! * 1000)
  return Number.isNaN(d.getTime()) ? 'Unreported' : d.toISOString().replace('T', ' ').replace('.000Z', ' UTC')
}
const canShow = (s: ExternalSource) => s.report.state === 'ready' || s.report.state === 'truncated'
function sourceAge(source: ExternalSource, elapsed: number) { return source.age_s == null ? null : source.age_s + (numeric(elapsed) ? elapsed : 0) }
function Sources({ sources, elapsed }: { sources: ExternalSource[]; elapsed: number }) {
  if (!sources.length) return <p className="muted">Unavailable · no source report received for this category.</p>
  return <div className="q-ext-sources">{sources.map((s, i) => <div key={i} className="q-ext-source">
    <strong>{externalLabel(s.label)}</strong> <span className="mono muted">{id(s.node_id)} · {id(s.report.source_id)}</span>
    <span className="q-ext-state">{stateWords[s.report.state] ?? 'Unavailable'}</span>
    <span>{externalFreshness(s, elapsed)} · {externalAge(sourceAge(s, elapsed))}</span>
    {s.report.truncated && <strong className="q-ext-warning">Truncated · {canShow(s) ? s.report.records.length : 0} received · {numeric(s.report.more) ? `${s.report.more} more` : 'additional count unknown'}</strong>}
  </div>)}</div>
}
function Metadata({ source, elapsed, children }: { source: ExternalSource; elapsed: number; children?: ReactNode }) {
  return <details className="q-ext-details"><summary>Metadata</summary><dl>
    <dt>Source</dt><dd>{externalLabel(source.label)} · {id(source.report.source_id)}</dd>
    <dt>Node</dt><dd>{id(source.node_id)} · link generation {amount(source.generation)}</dd>
    <dt>Receipt</dt><dd>{externalFreshness(source, elapsed)} · {externalAge(sourceAge(source, elapsed))}</dd>
    <dt>Sender time</dt><dd>{timestamp(source.report.observed_at)} (informational)</dd>
    {children}
  </dl></details>
}
function Records({ sources, kind, limit, children }: { sources: ExternalSource[]; kind: ExternalRecord['kind']; limit: number; children: (record: ExternalRecord, source: ExternalSource, index: number) => ReactNode }) {
  const rows = sources.filter(canShow).flatMap((s) => s.report.records.filter((r) => r.kind === kind).map((r) => ({ r, s })))
  return <>{rows.slice(0, limit).map(({ r, s }, i) => children(r, s, i))}{rows.length > limit && <tr><td colSpan={4} className="q-ext-warning">Display truncated · {limit} of {rows.length} received records shown.</td></tr>}{!rows.length && <tr><td colSpan={4} className="muted">{sources.length && sources.every((s) => s.report.state === 'ready' && !s.report.truncated) ? 'No records reported by these sources.' : 'Records unavailable; see source status.'}</td></tr>}</>
}
export default function External({ external, elapsedSinceRead_s = 0, ...host }: ExternalProps) {
  const ready = external?.format === 1 && external.state === 'ready'
  const sources = ready ? external.sources.filter((s) => adapters.includes(s.report.adapter)) : []
  const by = (adapter: ExternalAdapter) => sources.filter((s) => s.report.adapter === adapter)
  const git = by('git_v1'), jobs = by('job_index_v1'), cli = by('cli_index_v1'), releases = by('release_index_v1')
  const laneCount = git.filter(canShow).reduce((n, s) => n + s.report.records.filter((r) => r.kind === 'git').length, 0)
  const received = (group: ExternalSource[], kind: ExternalRecord['kind']) => group.some(canShow) ? `${group.filter(canShow).reduce((n, s) => n + s.report.records.filter((r) => r.kind === kind).length, 0)} received` : 'Unavailable'
  const partial = git.some((s) => !canShow(s) || s.report.truncated || externalFreshness(s, elapsedSinceRead_s) !== 'Fresh')
  const elapsed = elapsedSinceRead_s
  return <section className="q-ops-external" aria-label="External Coordinator">
    <div className="q-pane-head"><div className="q-pane-head-left"><span className="q-pill q-pill-ext">Outside Mentis Work</span><span className="q-pane-title">External Coordinator</span><span className="q-count">{!ready || !git.length ? 'Lanes unavailable' : `${laneCount} lanes received${partial ? ' · partial or held' : ''}`}</span></div>
      <div className="q-pane-head-actions"><span className="muted">{ready && sources.length ? `Oldest receipt: ${externalAge(sources.some((s) => !numeric(s.age_s)) ? null : Math.max(...sources.map((s) => sourceAge(s, elapsed)!)))}` : 'No observations available'}</span>
        {host.totalPanes > 1 && host.slot === 's1' && <button type="button" className="q-btn q-btn-sm" onClick={host.onRecede} title="Recede Operations to edge tab">{host.side === 'right' ? '⇤ Recede' : 'Recede ⇥'}</button>}
        {host.totalPanes > 1 && <button type="button" className="q-icon-btn" aria-label="Close pane" onClick={host.onClose}>×</button>}
      </div></div>
    <div className="q-surface-scroll q-ext-scroll">
      <p className="q-ext-note">External activity is separate from native Mentis Work. Only configured, read-only metadata is shown. Paths, credentials, log text and session contents are excluded. Reported status and observed process state are shown separately.</p>
      {!ready ? <div className="q-ext-card q-ext-boundary" role="status">{external?.format === 1 && external.state === 'authorization_required' ? 'Access denied · owner authorization is required to view external activity.' : 'External activity unavailable · no snapshot received.'}</div> : <>
        <article className="q-ext-card"><div className="q-ext-card-head"><strong>Coordinator &amp; Development Lanes</strong><span className="muted">Configured Git sources</span></div><Sources sources={git} elapsed={elapsed} />
          <div className="q-ext-table-scroll"><table className="q-table"><thead><tr><th>Lane</th><th>HEAD</th><th>Commit time</th><th>Last event / metadata</th></tr></thead><tbody><Records sources={git} kind="git" limit={20}>{(r, s, i) => r.kind === 'git' && <tr key={i}><td className="mono"><strong>{id(r.id)}</strong>{r.detached && <span className="q-pill q-pill-ext">detached</span>}</td><td className="mono">{head(r.head)}</td><td>{timestamp(r.commit_time)}</td><td><span className="muted">Reflog event not collected</span><Metadata source={s} elapsed={elapsed}><dt>Basis</dt><dd>Git observed</dd><dt>Dirty tracked files</dt><dd>{amount(r.dirty_count)}</dd><dt>Untracked files</dt><dd>Unreported</dd></Metadata></td></tr>}</Records></tbody></table></div>
        </article>
        <div className="q-ext-grid">
          <article className="q-ext-card"><div className="q-ext-card-head"><strong>Node Job Logs &amp; Scripts</strong><span className="q-count">{received(jobs, 'job')}</span></div><Sources sources={jobs} elapsed={elapsed} />
            <div className="q-ext-table-scroll"><table className="q-table"><thead><tr><th>Job / Script</th><th>Machine</th><th>Status</th><th>Summary</th></tr></thead><tbody><Records sources={jobs} kind="job" limit={12}>{(r, s, i) => r.kind === 'job' && <tr key={i}><td className="mono">{id(r.id)}</td><td>{id(s.node_id)}</td><td>{statusWords[r.status] ?? 'Unknown'}<div className="muted">{basisWords[r.basis] ?? 'Basis unavailable'}</div></td><td><Metadata source={s} elapsed={elapsed}><dt>Exit code</dt><dd>{r.exit_code != null && Number.isInteger(r.exit_code) ? r.exit_code : 'Unreported'}</dd><dt>Duration</dt><dd>{amount(r.duration_ms)}{numeric(r.duration_ms) ? ' ms' : ''}</dd><dt>Checks</dt><dd>{r.checks ? `${amount(r.checks.passed)} passed · ${amount(r.checks.failed)} failed · ${amount(r.checks.skipped)} skipped · ${amount(r.checks.errors)} errors` : 'Unreported'}</dd><dt>Diagnostic</dt><dd>{r.diagnostic ? diagnosticWords[r.diagnostic] ?? 'Unreported' : 'Unreported'}</dd></Metadata></td></tr>}</Records></tbody></table></div>
          </article>
          <article className="q-ext-card"><div className="q-ext-card-head"><strong>External CLI Sessions &amp; Releases</strong><span className="q-count">{received(cli, 'cli')} sessions</span></div><Sources sources={cli} elapsed={elapsed} />
            <div className="q-ext-table-scroll"><table className="q-table"><thead><tr><th>Session</th><th>Runtime</th><th>Reported status</th><th>Process observation</th></tr></thead><tbody><Records sources={cli} kind="cli" limit={12}>{(r, s, i) => r.kind === 'cli' && <tr key={i}><td className="mono">{id(r.id)}</td><td>{runtimeWords[r.runtime] ?? 'Unreported'}</td><td>{statusWords[r.status] ?? 'Unknown'}</td><td>{processWords[r.process] ?? 'Unavailable'}<Metadata source={s} elapsed={elapsed} /></td></tr>}</Records></tbody></table></div>
            <div className="q-kicker">Builds &amp; Releases</div><Sources sources={releases} elapsed={elapsed} />
            <div className="q-ext-table-scroll"><table className="q-table"><thead><tr><th>Release</th><th>Commit</th><th>Status</th><th>Evidence</th></tr></thead><tbody><Records sources={releases} kind="release" limit={6}>{(r, s, i) => r.kind === 'release' && <tr key={i}><td className="mono">{id(r.id)}</td><td className="mono">{head(r.commit)}</td><td>{statusWords[r.status] ?? 'Unknown'}</td><td>{basisWords[r.basis] ?? 'Basis unavailable'}<Metadata source={s} elapsed={elapsed} /></td></tr>}</Records></tbody></table></div>
            <p className="muted">A build or installed manifest does not establish serving, acceptance or verification.</p>
          </article>
        </div>
      </>}
    </div>
  </section>
}
