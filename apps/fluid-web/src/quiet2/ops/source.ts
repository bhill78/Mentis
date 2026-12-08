/** One authenticated reader for every Operations surface in this Brain. */
import { useCallback, useEffect, useRef, useState } from 'react'
import { CLIENT_HEADERS } from '../../api'
import { fluidFetch } from '../../fluid/http'
import type { OpsSnapshot, OpsWindow, OpsWorkItem } from './contract'
import { object, type Detail } from './filter'
import { OpsPoller, OpsReadError, initialPollerState, type PollerState } from './poller'

export async function loadOpsSnapshot(window: OpsWindow, signal: AbortSignal): Promise<OpsSnapshot> {
  const response = await fluidFetch(`/fluid/api/operations/board?${new URLSearchParams({ window, limit: '60', enrich: '1' })}`, { headers: CLIENT_HEADERS, signal, cache: 'no-store' })
  if (!response.ok) {
    // The server explains itself (e.g. 503 {"kind":"Busy","error":"Mentis is busy…"}): say so.
    let said: { error?: unknown; kind?: unknown } = {}
    try { said = object(await response.json()) } catch { /* no JSON body */ }
    const words = typeof said.error === 'string' && said.error.trim() ? ` ${said.error.trim()}` : ''
    throw new OpsReadError(`Operations read failed (HTTP ${response.status}).${words}`, response.status, typeof said.kind === 'string' ? said.kind : null)
  }
  const value = await response.json()
  if (!value || typeof value !== 'object' || value.error || !value.meta || !value.mentis || !Array.isArray(value.mentis.items) || !Array.isArray(value.mentis.conversations) || !Array.isArray(value.meta.limitations)) throw new Error('Invalid Operations snapshot.')
  return value as OpsSnapshot
}

export function enrichOpsItems(items: OpsWorkItem[], details: ReadonlyMap<string, Detail>): OpsWorkItem[] {
  return items.map((item) => details.has(item.expectation) ? { ...item, detail: { ...item.detail, ...details.get(item.expectation) } } : item)
}

export function opsGuardReason(snapshot: OpsSnapshot): string | null {
  const guard = object(snapshot.meta.load_test_guard)
  if (guard.should_pause !== true && guard.paused !== true && snapshot.mentis.guard?.paused !== true) return null
  const reasons = Array.isArray(guard.reasons) ? guard.reasons.filter((r): r is string => typeof r === 'string') : []
  return reasons.join(' · ') || (typeof guard.reason === 'string' ? guard.reason : snapshot.mentis.guard?.reason) || 'Server resource guard'
}

export function useOpsSource(window: OpsWindow) {
  const [state, setState] = useState<PollerState>(() => initialPollerState(30, typeof document !== 'undefined' && document.hidden))
  const [now, setNow] = useState(Date.now)
  const poller = useRef<OpsPoller | null>(null)
  const windowRef = useRef(window); windowRef.current = window
  const readWindow = useRef<OpsWindow | null>(null)
  useEffect(() => {
    const p = new OpsPoller({ load: (signal) => loadOpsSnapshot(windowRef.current, signal), hidden: () => document.hidden, guardOf: opsGuardReason }, setState)
    poller.current = p
    readWindow.current = windowRef.current
    p.start()
    const visibility = () => p.setHidden(document.hidden)
    const timer = globalThis.setInterval(() => setNow(Date.now()), 1000)
    document.addEventListener('visibilitychange', visibility)
    return () => { clearInterval(timer); document.removeEventListener('visibilitychange', visibility); p.dispose(); if (poller.current === p) poller.current = null }
  }, [])
  useEffect(() => {
    // One read per mount and one per window change: never a duplicate request (D9).
    if (!poller.current || readWindow.current === window) return
    readWindow.current = window
    poller.current.reload()
  }, [window])
  const s = state
  const paused = s.manualPause || !!s.guardReason || s.refreshSec === 0
  const refresh = useCallback(() => poller.current?.refresh(), [])
  const view = { snapshot: s.snapshot, error: s.error, paused, manualPause: s.manualPause, guardReason: s.guardReason, retryAt: s.retryAt, loading: s.loading, readStartedAt: s.readStartedAt, readAt: s.readAt, now }
  // Resume when paused; otherwise (retrying, failed) read now.
  const act = () => { if (paused) poller.current?.togglePause(); else poller.current?.refresh() }
  return { view, act, retryAt: s.retryAt, snapshot: s.snapshot, error: s.error, failedAt: s.failedAt, readAt: s.readAt, paused, guardReason: s.guardReason, refresh,
    onPause: () => poller.current?.togglePause(), refreshSec: s.refreshSec, onRefreshSec: (seconds: number) => poller.current?.setRefreshSec(seconds),
    nextRefreshAt: paused || s.hidden ? null : s.nextRefreshAt, now,
    countdown: s.hidden ? 'Tab hidden' : s.retryAt !== null ? `Retrying in ${Math.max(0, Math.ceil((s.retryAt - now) / 1000))}s` : s.nextRefreshAt === null ? (s.loading ? 'Refreshing…' : 'Refresh not scheduled') : `Refresh ${Math.max(0, Math.ceil((s.nextRefreshAt - now) / 1000))}s` }
}
