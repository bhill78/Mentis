/** The Operations refresh cycle, free of React so it can be driven and tested directly.
 * Port of Antigravity app.js fetchBoard/scheduleNext/visibility handling:
 * - one read at a time; a refresh while a read is in flight is not a second request;
 * - the next read is scheduled after the last one ends, at the chosen cadence;
 * - a hidden tab does not read; a due read waits and happens when the tab returns;
 * - a failed read keeps the last snapshot and says so, with the server's own words;
 * - a Busy (503) or timed-out read pauses auto-refresh, as the original's guard does,
 *   until the owner resumes (which reads at once);
 * - dispose aborts the read in flight, clears the timer and ignores any late answer. */
import type { OpsSnapshot } from './contract'

export class OpsReadError extends Error {
  constructor(message: string, readonly status: number | null, readonly kind: string | null) { super(message) }
}

export interface PollerDeps {
  load: (signal: AbortSignal) => Promise<OpsSnapshot>
  now?: () => number
  setTimer?: (fn: () => void, ms: number) => unknown
  clearTimer?: (timer: unknown) => void
  hidden?: () => boolean
  timeoutMs?: number
  /** Server-side guard reason from a snapshot (load_test_guard), or null. */
  guardOf?: (snapshot: OpsSnapshot) => string | null
}

export interface PollerState {
  snapshot: OpsSnapshot | null
  /** The last read's failure, with the server's words; the snapshot above is kept. */
  error: string | null
  /** When the last failure happened (ms), and when the kept snapshot was read (ms). */
  failedAt: number | null
  readAt: number | null
  /** Auto-pause: the server's guard or a Busy/timed-out read. */
  guardReason: string | null
  manualPause: boolean
  refreshSec: number
  hidden: boolean
  /** A scheduled read waiting for the tab to be visible again. */
  due: boolean
  loading: boolean
  nextRefreshAt: number | null
  reads: number
  /** No snapshot yet and the last read failed: the next automatic attempt (bounded backoff). */
  retryAt: number | null
  retries: number
  /** When the read in flight started (ms), so a slow first read can be said. */
  readStartedAt: number | null
}

export function initialPollerState(refreshSec = 30, hidden = false): PollerState {
  return { snapshot: null, error: null, failedAt: null, readAt: null, guardReason: null, manualPause: false, refreshSec, hidden, due: false, loading: false, nextRefreshAt: null, reads: 0, retryAt: null, retries: 0, readStartedAt: null }
}

/** Backoff before the n-th automatic retry of a first read (n from 0): 2, 4, 8, 16, then 30 s. */
export function firstReadBackoffMs(n: number): number {
  return Math.min(30_000, 2_000 * 2 ** Math.max(0, n))
}

export class OpsPoller {
  private state: PollerState
  private timer: unknown = null
  private deadline: unknown = null
  private controller: AbortController | null = null
  private disposed = false
  private readonly now: () => number
  private readonly setTimer: (fn: () => void, ms: number) => unknown
  private readonly clearTimer: (timer: unknown) => void
  constructor(private deps: PollerDeps, public onChange: (state: PollerState) => void = () => {}, refreshSec = 30) {
    this.now = deps.now ?? Date.now
    this.setTimer = deps.setTimer ?? ((fn, ms) => globalThis.setTimeout(fn, ms))
    this.clearTimer = deps.clearTimer ?? ((t) => globalThis.clearTimeout(t as ReturnType<typeof setTimeout>))
    this.state = initialPollerState(refreshSec, deps.hidden?.() ?? false)
  }
  get current(): PollerState { return this.state }
  get paused(): boolean { return this.state.manualPause || !!this.state.guardReason || this.state.refreshSec === 0 }
  private set(change: Partial<PollerState>) {
    if (this.disposed) return
    this.state = { ...this.state, ...change }
    this.onChange(this.state)
  }
  private cancelTimer() { if (this.timer !== null) { this.clearTimer(this.timer); this.timer = null } }
  private scheduleRetry() {
    this.cancelTimer()
    const ms = firstReadBackoffMs(this.state.retries)
    this.set({ retryAt: this.now() + ms, retries: this.state.retries + 1, nextRefreshAt: null })
    this.timer = this.setTimer(() => {
      this.timer = null
      if (this.state.hidden) this.set({ due: true, retryAt: null })
      else void this.read()
    }, ms)
  }
  private schedule() {
    this.cancelTimer()
    if (this.disposed || this.paused) { this.set({ nextRefreshAt: null }); return }
    const ms = this.state.refreshSec * 1000
    this.set({ nextRefreshAt: this.now() + ms })
    this.timer = this.setTimer(() => {
      this.timer = null
      if (this.state.hidden) this.set({ due: true, nextRefreshAt: null })
      else void this.read()
    }, ms)
  }
  /** Change what is read (e.g. the window) and read it now, replacing a read in flight. */
  setLoader(load: PollerDeps['load']) {
    this.deps = { ...this.deps, load }
    this.reload()
  }
  /** Read now, replacing a read in flight (its late answer is ignored). */
  reload() {
    this.controller?.abort(); this.controller = null
    void this.read()
  }
  start() { void this.read() }
  /** Read now unless a read is already in flight. */
  refresh() { if (!this.controller) void this.read() }
  async read(): Promise<void> {
    if (this.disposed || this.controller) return
    this.cancelTimer()
    const controller = new AbortController()
    this.controller = controller
    let timedOut = false
    let firstFailure = false
    const timeout = this.deadline = this.setTimer(() => { timedOut = true; controller.abort() }, this.deps.timeoutMs ?? 20_000)
    this.set({ loading: true, due: false, nextRefreshAt: null, retryAt: null, readStartedAt: this.now() })
    try {
      // An abort (timeout, reload, unmount) ends the read even if the loader ignores its signal.
      const aborted = new Promise<never>((_, reject) => controller.signal.addEventListener('abort', () => reject(new Error('aborted')), { once: true }))
      const snapshot = await Promise.race([this.deps.load(controller.signal), aborted])
      if (this.disposed || this.controller !== controller) return
      const guard = this.deps.guardOf?.(snapshot) ?? null
      this.set({ snapshot, error: null, failedAt: null, readAt: this.now(), guardReason: this.state.manualPause ? this.state.guardReason : guard, reads: this.state.reads + 1, retries: 0 })
    } catch (err: unknown) {
      if (this.disposed || this.controller !== controller) return
      const busy = timedOut || (err instanceof OpsReadError && (err.status === 503 || err.kind === 'Busy'))
      const message = timedOut ? 'Operations read timed out.' : err instanceof Error ? err.message : String(err)
      if (!this.state.snapshot) {
        // Nothing to show yet: never sit empty and paused. Retry by itself, with bounded backoff.
        this.set({ error: message, failedAt: this.now(), reads: this.state.reads + 1 })
        firstFailure = true
      } else {
        this.set({ error: message, failedAt: this.now(), reads: this.state.reads + 1, guardReason: busy ? 'the server was busy or slow to answer; Resume reads again' : this.state.guardReason })
      }
    } finally {
      this.clearTimer(timeout)
      if (this.deadline === timeout) this.deadline = null
      if (this.controller === controller) {
        this.controller = null
        if (!this.disposed) {
          this.set({ loading: false, readStartedAt: null })
          if (firstFailure && !this.state.manualPause) this.scheduleRetry()
          else this.schedule()
        }
      }
    }
  }
  setHidden(hidden: boolean) {
    const wasHidden = this.state.hidden
    this.set({ hidden })
    // Refresh on return: a read that came due while hidden, or one already overdue, happens now.
    if (wasHidden && !hidden && !this.paused && !this.controller) {
      const overdue = this.state.nextRefreshAt !== null && this.now() >= this.state.nextRefreshAt
      if (this.state.due || overdue) void this.read()
    }
  }
  /** Pause, or resume and read at once (clearing an automatic pause too). */
  togglePause() {
    if (this.paused) {
      this.set({ manualPause: false, guardReason: null, refreshSec: this.state.refreshSec === 0 ? 30 : this.state.refreshSec })
      this.controller?.abort(); this.controller = null
      void this.read()
    } else {
      this.set({ manualPause: true, retryAt: null })
      this.schedule()
    }
  }
  setRefreshSec(seconds: number) { this.set({ refreshSec: seconds }); if (!this.controller) this.schedule() }
  dispose() {
    this.disposed = true
    this.cancelTimer()
    if (this.deadline !== null) { this.clearTimer(this.deadline); this.deadline = null }
    this.controller?.abort(); this.controller = null
  }
}
