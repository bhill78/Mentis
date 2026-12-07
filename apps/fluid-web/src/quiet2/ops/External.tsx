/** Port of preserved prototype/app.js:2586-2683. External observations never become Work.
 * The snapshot's `external` (crates/mentis-server/src/handlers/ops_board.rs `external_view`):
 * per machine, whether and how freshly it reported (`machines`), and each reported source with
 * its age (`sources`, fields of mars/external::types::SourceReport). Ages are seconds.
 * Labels are the server's own words, never filenames, session titles or error text.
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
  | { kind: 'git'; id: string; branch: string | null; head: string | null; detached: boolean; moved_at: number | null; last_action: string | null }
  | { kind: 'job'; id: string; status: ExternalStatus; basis: ExternalBasis; exit_code: number | null; duration_ms: number | null; checks: ExternalChecks | null; diagnostic: ExternalDiagnostic | null; updated_at?: number | null }
  | { kind: 'cli'; id: string; runtime: 'claude' | 'codex' | 'antigravity' | 'kimi' | 'other'; status: ExternalStatus; process: ExternalProcess; version?: string | null; updated_at?: number | null }
  | { kind: 'release'; id: string; commit: string; status: ExternalStatus; basis: ExternalBasis; updated_at?: number | null }
export interface ExternalSource {
  node_id: string; machine?: string; label: string; age_s: number | null
  freshness: 'fresh' | 'stale' | 'offline' | 'unknown'
  report: { source_id: string; adapter: ExternalAdapter; observed_at: number | null; state: ExternalState; truncated: boolean; more: number | null; export_age_s?: number | null; records: ExternalRecord[] }
}
/** reported: a report arrived; not_configured: no external-activity root there; unknown: that
 * build carries none or none came; offline: not linked; rejected: a report that did not validate. */
export type ExternalMachineState = 'reported' | 'not_configured' | 'unknown' | 'offline' | 'rejected'
export interface ExternalMachine { node_id: string; machine: string; flavour?: string | null; linked: boolean; state: ExternalMachineState; age_s: number | null; freshness: 'fresh' | 'stale' | 'unknown' }
/** authorization_required carries no source labels, counts or records. */
export type ExternalSnapshot = { format: 1; state: 'ready'; sources: ExternalSource[]; machines?: ExternalMachine[]; truncated?: boolean; omitted_sources?: number }
  | { format: 1; state: 'authorization_required' | 'unavailable'; sources?: never; machines?: never }
export type ExternalProps = Pick<OpsSurfaceHostProps, 'slot' | 'totalPanes' | 'side' | 'onRecede' | 'onClose'> & {
  external?: ExternalSnapshot | null
  /** Host supplies its clock tick, including while polling is paused. No collection occurs here. */
  elapsedSinceRead_s?: number
  /** The clock relative times are read against (seconds); the browser's when absent. */
  now_s?: number
}

const stateWords: Record<ExternalState, string> = { ready: 'Reported', disabled: 'Disabled', unsupported: 'Unsupported', denied: 'Access denied', malformed: 'Malformed report', unavailable: 'Not exported on this machine', timeout: 'Timed out', truncated: 'Truncated' }
const statusWords: Record<ExternalStatus, string> = { unknown: 'Unknown', queued: 'Queued', running: 'Running', succeeded: 'Succeeded', failed: 'Failed', cancelled: 'Cancelled', built: 'Built', installed: 'Installed', serving: 'Serving' }
const basisWords: Record<ExternalBasis, string> = { producer_reported: 'Producer reported', process_observed: 'Process observed', git_observed: 'Git observed', manifest_present: 'Manifest present' }
const processWords: Record<ExternalProcess, string> = { running: 'Running (identity verified)', exited: 'Exited', mismatch: 'Identity mismatch', unavailable: 'Unavailable', denied: 'Access denied', unsupported: 'Unsupported' }
const diagnosticWords: Record<ExternalDiagnostic, string> = { exit_failure: 'Nonzero exit', checks_failed: 'Checks failed', process_mismatch: 'Process identity mismatch', identity_unavailable: 'Process identity unavailable', budget_exceeded: 'Collection budget exceeded' }
const machineWords: Record<ExternalMachineState, string> = { reported: 'Reported', not_configured: 'No external-activity root configured', unknown: 'Unknown · this machine reports no external activity', offline: 'Not linked · nothing held', rejected: 'Report rejected (did not validate)' }
const runtimeWords = { claude: 'Claude', codex: 'Codex', antigravity: 'Antigravity', kimi: 'Kimi', other: 'Other' }
const adapters: ExternalAdapter[] = ['git_v1', 'job_index_v1', 'cli_index_v1', 'release_index_v1']
const id = (value: string) => /^[a-zA-Z0-9_-]{1,96}$/.test(value) ? value : 'Unreported'
// This is a display guard, not an authorization boundary. No arbitrary strings/objects are dumped.
export const externalLabel = (value: string | null | undefined) => value && value.length <= 256 && !/[\\/:<>\x00-\x1f\x7f‪-‮⁦-⁩]/.test(value) ? value : 'Configured source'
const machineName = (s: { machine?: string; node_id: string }) => s.machine && s.machine !== s.node_id ? externalLabel(s.machine) : id(s.node_id)
const numeric = (value: number | null | undefined) => value != null && Number.isFinite(value) && value >= 0
const amount = (value: number | null | undefined) => numeric(value) ? String(value) : 'Unreported'
const head = (value: string | null) => value && /^(?:[\da-f]{40}|[\da-f]{64})$/i.test(value) ? value.slice(0, 10) : '—'
const branch = (value: string | null) => value && value.length <= 200 && /^[A-Za-z0-9._/-]+$/.test(value) ? value : null
const action = (value: string | null) => value && /^[a-z][a-z ()_-]{0,31}$/.test(value) ? value : null
export function externalAge(seconds: number | null | undefined): string {
  if (!numeric(seconds)) return 'Age unavailable'
  const n = Math.floor(seconds!)
  return `${n < 60 ? `${n}s` : n < 3600 ? `${Math.floor(n / 60)}m` : n < 86400 ? `${Math.floor(n / 3600)}h` : `${Math.floor(n / 86400)}d`} old`
}
/** The original's relative "updated" words: `5m ago`, `1d ago`. */
export function externalAgo(at: number | null | undefined, now_s: number): string {
  if (!numeric(at) || !Number.isFinite(now_s)) return '—'
  if (at! - now_s > 60) return 'time ahead of this clock'
  const n = Math.max(0, Math.floor(now_s - at!))
  return n < 60 ? 'just now' : n < 3600 ? `${Math.floor(n / 60)}m ago` : n < 86400 ? `${Math.floor(n / 3600)}h ago` : `${Math.floor(n / 86400)}d ago`
}
export function externalFreshness(source: ExternalSource, elapsed = 0): string {
  if (source.freshness === 'offline') return 'Offline · held observation'
  if (source.freshness === 'unknown') return 'Freshness unavailable'
  if (!numeric(source.age_s)) return 'Freshness unavailable'
  return source.freshness === 'stale' || source.age_s! + (numeric(elapsed) ? elapsed : 0) >= 300 ? 'Stale · held observation' : 'Fresh'
}
const timestamp = (seconds: number | null | undefined) => {
  if (!numeric(seconds)) return 'Unreported'
  const d = new Date(seconds! * 1000)
  return Number.isNaN(d.getTime()) ? 'Unreported' : d.toISOString().replace('T', ' ').replace('.000Z', ' UTC')
}
const canShow = (s: ExternalSource) => s.report.state === 'ready' || s.report.state === 'truncated'
function sourceAge(source: ExternalSource, elapsed: number) { return source.age_s == null ? null : source.age_s + (numeric(elapsed) ? elapsed : 0) }
/** The lanes received from every machine that reported them; null when none reported lanes. */
export function externalLaneCount(external: ExternalSnapshot | null | undefined): number | null {
  if (external?.format !== 1 || external.state !== 'ready') return null
  const lanes = external.sources.filter((s) => s.report.adapter === 'git_v1' && canShow(s))
  return lanes.length ? lanes.reduce((n, s) => n + s.report.records.filter((r) => r.kind === 'git').length, 0) : null
}
function Machines({ machines, elapsed }: { machines: ExternalMachine[]; elapsed: number }) {
  if (!machines.length) return null
  return <div className="q-ext-machines" aria-label="Machines reporting external activity">{machines.map((m, i) => <div key={i} className={`q-ext-machine is-${m.state}`}>
    <strong>{machineName(m)}</strong>{m.flavour === 'windows' || m.flavour === 'posix' ? <span className="muted"> · {m.flavour === 'windows' ? 'Windows' : 'Linux'}</span> : null} <span className="mono muted">{id(m.node_id)}</span>
    <span className="q-ext-state">{machineWords[m.state] ?? 'Unknown'}</span>
    {m.state === 'reported' && <span>{m.freshness === 'stale' || (numeric(m.age_s) && m.age_s! + elapsed >= 300) ? 'Stale · held observation' : m.freshness === 'fresh' ? 'Fresh' : 'Freshness unavailable'} · {externalAge(numeric(m.age_s) ? m.age_s! + elapsed : null)}</span>}
  </div>)}</div>
}
function Sources({ sources, elapsed }: { sources: ExternalSource[]; elapsed: number }) {
  if (!sources.length) return <p className="muted">Unavailable · no source report received for this category.</p>
  return <div className="q-ext-sources">{sources.map((s, i) => <div key={i} className="q-ext-source">
    <strong>{machineName(s)}</strong> <span className="mono muted">{externalLabel(s.label)}</span>
    <span className="q-ext-state">{stateWords[s.report.state] ?? 'Unavailable'}</span>
    {canShow(s) && <span>{externalFreshness(s, elapsed)} · {externalAge(sourceAge(s, elapsed))}</span>}
    {s.report.truncated && <strong className="q-ext-warning">Truncated · {canShow(s) ? s.report.records.length : 0}{numeric(s.report.more) ? ` of ${(canShow(s) ? s.report.records.length : 0) + s.report.more!} · ${s.report.more} more` : ' received · additional count unknown'}</strong>}
  </div>)}</div>
}
function Metadata({ source, elapsed, children }: { source: ExternalSource; elapsed: number; children?: ReactNode }) {
  return <details className="q-ext-details"><summary>Metadata</summary><dl>
    <dt>Source</dt><dd>{externalLabel(source.label)} · {id(source.report.source_id)}</dd>
    <dt>Machine</dt><dd>{machineName(source)} · {id(source.node_id)}</dd>
    <dt>Receipt</dt><dd>{externalFreshness(source, elapsed)} · {externalAge(sourceAge(source, elapsed))}</dd>
    <dt>Sender time</dt><dd>{timestamp(source.report.observed_at)} (informational)</dd>
    {children}
  </dl></details>
}
type Row = { r: ExternalRecord; s: ExternalSource }
const when = (r: ExternalRecord) => r.kind === 'git' ? r.moved_at : r.updated_at
function Records({ sources, kind, limit, columns = 4, children }: { sources: ExternalSource[]; kind: ExternalRecord['kind']; limit: number; columns?: number; children: (record: ExternalRecord, source: ExternalSource, index: number) => ReactNode }) {
  // Newest first, as the original: unknown times last, in the order received.
  const rows: Row[] = sources.filter(canShow).flatMap((s) => s.report.records.filter((r) => r.kind === kind).map((r) => ({ r, s })))
  const ordered = rows.map((row, i) => ({ row, i })).sort((a, b) => (numeric(when(b.row.r)) ? when(b.row.r)! : -1) - (numeric(when(a.row.r)) ? when(a.row.r)! : -1) || a.i - b.i).map((x) => x.row)
  return <>{ordered.slice(0, limit).map(({ r, s }, i) => children(r, s, i))}{rows.length > limit && <tr><td colSpan={columns} className="q-ext-warning">Display truncated · {limit} of {rows.length} received records shown.</td></tr>}{!rows.length && <tr><td colSpan={columns} className="muted">{sources.length && sources.every((s) => s.report.state === 'ready' && !s.report.truncated) ? 'No records reported by these sources.' : 'Records unavailable; see source status.'}</td></tr>}</>
}
export default function External({ external, elapsedSinceRead_s = 0, now_s, ...host }: ExternalProps) {
  const ready = external?.format === 1 && external.state === 'ready'
  const now = now_s ?? Date.now() / 1000
  const sources = ready ? external.sources.filter((s) => adapters.includes(s.report.adapter)) : []
  const machines = ready ? external.machines ?? [] : []
  const by = (adapter: ExternalAdapter) => sources.filter((s) => s.report.adapter === adapter)
  const git = by('git_v1'), jobs = by('job_index_v1'), cli = by('cli_index_v1'), releases = by('release_index_v1')
  const laneCount = externalLaneCount(external)
  const received = (group: ExternalSource[], kind: ExternalRecord['kind']) => group.some(canShow) ? `${group.filter(canShow).reduce((n, s) => n + s.report.records.filter((r) => r.kind === kind).length, 0)} received` : 'Unavailable'
  // A machine that does not export lanes is not partial; one whose lanes failed, were cut or are held is.
  const partial = git.some((s) => s.report.state === 'unavailable' ? false : !canShow(s) || s.report.truncated || externalFreshness(s, elapsedSinceRead_s) !== 'Fresh')
  const elapsed = elapsedSinceRead_s
  const shown = sources.filter((s) => numeric(s.age_s))
  return <section className="q-ops-external" aria-label="External Coordinator">
    <div className="q-pane-head"><div className="q-pane-head-left"><span className="q-pill q-pill-ext">Outside Mentis Work</span><span className="q-pane-title">External Coordinator</span><span className="q-count">{laneCount == null ? 'Lanes unavailable' : `${laneCount} lanes${partial ? ' · partial or held' : ''}`}</span></div>
      <div className="q-pane-head-actions"><span className="muted">{shown.length ? `Oldest receipt: ${externalAge(Math.max(...shown.map((s) => sourceAge(s, elapsed)!)))}` : 'No observations available'}</span>
        {host.totalPanes > 1 && host.slot === 's1' && <button type="button" className="q-btn q-btn-sm" onClick={host.onRecede} title="Recede Operations to edge tab">{host.side === 'right' ? '⇤ Recede' : 'Recede ⇥'}</button>}
        {host.totalPanes > 1 && <button type="button" className="q-icon-btn" aria-label="Close pane" onClick={host.onClose}>×</button>}
      </div></div>
    <div className="q-surface-scroll q-ext-scroll">
      <p className="q-ext-note">External activity is separate from native Mentis Work. Each machine's own lanes, job logs and scripts, CLI sessions and releases are exported there as metadata only, read bounded and read-only, and carried by its node link. Paths, credentials, log text and session contents are excluded. Reported status and observed process state are shown separately.</p>
      {!ready ? <div className="q-ext-card q-ext-boundary" role="status">{external?.format === 1 && external.state === 'authorization_required' ? 'Access denied · owner authorization is required to view external activity.' : 'External activity unavailable · no snapshot received.'}</div> : <>
        <Machines machines={machines} elapsed={elapsed} />
        {ready && external.truncated && <p className="q-ext-warning" role="status">{numeric(external.omitted_sources) ? external.omitted_sources : 'Some'} external source report(s) left out of this snapshot to keep it within its size bound.</p>}
        <article className="q-ext-card"><div className="q-ext-card-head"><strong>Coordinator &amp; Development Lanes</strong><span className="q-count">{received(git, 'git')}</span></div><Sources sources={git} elapsed={elapsed} />
          <div className="q-ext-table-scroll"><table className="q-table"><thead><tr><th>Lane</th><th>HEAD</th><th>Updated</th><th>Last event</th></tr></thead><tbody><Records sources={git} kind="git" limit={20}>{(r, s, i) => r.kind === 'git' && <tr key={i}><td className="mono"><strong>{id(r.id)}</strong>{r.id === 'coord' && <span className="q-pill q-pill-ext">coord</span>}{r.detached ? <span className="q-pill q-pill-ext">detached</span> : branch(r.branch) && <div className="muted">{branch(r.branch)}</div>}<div className="muted">{machineName(s)}</div></td><td className="mono">{head(r.head)}</td><td title={timestamp(r.moved_at)}>{externalAgo(r.moved_at, now)}</td><td><span className="muted">{action(r.last_action) ?? '—'}</span><Metadata source={s} elapsed={elapsed}><dt>HEAD moved</dt><dd>{timestamp(r.moved_at)}</dd><dt>Working tree</dt><dd>Not listed · no dirty count claimed</dd></Metadata></td></tr>}</Records></tbody></table></div>
        </article>
        <div className="q-ext-grid">
          <article className="q-ext-card"><div className="q-ext-card-head"><strong>Node Job Logs &amp; Scripts</strong><span className="q-count">{received(jobs, 'job')}</span></div><Sources sources={jobs} elapsed={elapsed} />
            <div className="q-ext-table-scroll"><table className="q-table"><thead><tr><th>Job / Script</th><th>Machine</th><th>Status</th><th>Updated</th></tr></thead><tbody><Records sources={jobs} kind="job" limit={12}>{(r, s, i) => r.kind === 'job' && <tr key={i}><td className="mono">{id(r.id)}</td><td>{machineName(s)}</td><td>{statusWords[r.status] ?? 'Unknown'}<div className="muted">{basisWords[r.basis] ?? 'Basis unavailable'}</div></td><td title={timestamp(r.updated_at)}>{externalAgo(r.updated_at, now)}<Metadata source={s} elapsed={elapsed}><dt>Exit code</dt><dd>{r.exit_code != null && Number.isInteger(r.exit_code) ? r.exit_code : 'Unreported'}</dd><dt>Duration</dt><dd>{amount(r.duration_ms)}{numeric(r.duration_ms) ? ' ms' : ''}</dd><dt>Checks</dt><dd>{r.checks ? `${amount(r.checks.passed)} passed · ${amount(r.checks.failed)} failed · ${amount(r.checks.skipped)} skipped · ${amount(r.checks.errors)} errors` : 'Unreported'}</dd><dt>Diagnostic</dt><dd>{r.diagnostic ? diagnosticWords[r.diagnostic] ?? 'Unreported' : 'Unreported'}</dd></Metadata></td></tr>}</Records></tbody></table></div>
          </article>
          <article className="q-ext-card"><div className="q-ext-card-head"><strong>External CLI Sessions &amp; Releases</strong><span className="q-count">{received(cli, 'cli')} sessions</span></div><Sources sources={cli} elapsed={elapsed} />
            <div className="q-ext-table-scroll"><table className="q-table"><thead><tr><th>Session</th><th>Runtime</th><th>Reported status</th><th>Process observation</th></tr></thead><tbody><Records sources={cli} kind="cli" limit={12}>{(r, s, i) => r.kind === 'cli' && <tr key={i}><td className="mono">{id(r.id)}<div className="muted">{machineName(s)} · {externalAgo(r.updated_at, now)}</div></td><td>{runtimeWords[r.runtime] ?? 'Unreported'}{r.version && /^[0-9A-Za-z.+_-]{1,32}$/.test(r.version) && <div className="muted">{r.version}</div>}</td><td>{statusWords[r.status] ?? 'Unknown'}</td><td>{processWords[r.process] ?? 'Unavailable'}<Metadata source={s} elapsed={elapsed} /></td></tr>}</Records></tbody></table></div>
            <div className="q-kicker">Builds &amp; Releases</div><Sources sources={releases} elapsed={elapsed} />
            <div className="q-ext-table-scroll"><table className="q-table"><thead><tr><th>Release</th><th>Commit</th><th>Status</th><th>Evidence</th></tr></thead><tbody><Records sources={releases} kind="release" limit={8}>{(r, s, i) => r.kind === 'release' && <tr key={i}><td className="mono">{id(r.id)}<div className="muted">{machineName(s)} · {externalAgo(r.updated_at, now)}</div></td><td className="mono">{head(r.commit)}</td><td>{statusWords[r.status] ?? 'Unknown'}</td><td>{basisWords[r.basis] ?? 'Basis unavailable'}<Metadata source={s} elapsed={elapsed} /></td></tr>}</Records></tbody></table></div>
            <p className="muted">A build or installed manifest does not establish serving, acceptance or verification.</p>
          </article>
        </div>
      </>}
    </div>
  </section>
}
/** The Monitor's External tile: counts received per kind and the machines' standing. */
export function ExternalSummary({ external }: { external?: ExternalSnapshot | null }) {
  if (external?.format !== 1 || external.state !== 'ready') return <div className="q-empty">External activity unavailable · no snapshot received. Native Mentis Work is shown in the other tiles.</div>
  const count = (adapter: ExternalAdapter) => { const g = external.sources.filter((s) => s.report.adapter === adapter && canShow(s)); return g.length ? String(g.reduce((n, s) => n + s.report.records.length, 0)) : '—' }
  const machines = external.machines ?? []
  const reported = machines.filter((m) => m.state === 'reported')
  return <div className="q-ext-summary"><div>{count('git_v1')} lanes · {count('job_index_v1')} job records · {count('cli_index_v1')} CLI sessions · {count('release_index_v1')} releases</div>
    <div className="muted">{reported.length} of {machines.length} machines reporting{reported.some((m) => m.freshness === 'stale') ? ' · some held (stale)' : ''}</div></div>
}
