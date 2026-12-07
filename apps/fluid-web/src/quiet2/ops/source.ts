/** One authenticated reader for every Operations surface in this Brain. */
import { useCallback, useEffect, useRef, useState } from 'react'
import { CLIENT_HEADERS } from '../../api'
import { fluidFetch } from '../../fluid/http'
import type { OpsSnapshot, OpsWindow, OpsWorkItem } from './contract'
import { object, type Detail } from './filter'

export async function loadOpsSnapshot(window: OpsWindow, signal: AbortSignal): Promise<OpsSnapshot> {
  const response = await fluidFetch(`/fluid/api/operations/board?${new URLSearchParams({ window, limit: '60', enrich: '1' })}`, { headers: CLIENT_HEADERS, signal, cache: 'no-store' })
  if (!response.ok) throw new Error(`Operations read failed (HTTP ${response.status}).`)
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
  const [snapshot, setSnapshot] = useState<OpsSnapshot | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [manualPause, setManualPause] = useState(false)
  const [guardReason, setGuardReason] = useState<string | null>(null)
  const [refreshSec, setRefreshSec] = useState(30)
  const [hidden, setHidden] = useState(document.hidden)
  const [nextRefreshAt, setNextRefreshAt] = useState<number | null>(null)
  const [now, setNow] = useState(Date.now)
  const [attempt, setAttempt] = useState(0)
  const active = useRef<AbortController | null>(null)
  const cadence = useRef(refreshSec); cadence.current = refreshSec
  const paused = manualPause || !!guardReason || refreshSec === 0
  const refresh = useCallback(() => setAttempt((v) => v + 1), [])
  useEffect(() => {
    const tick = () => setNow(Date.now())
    const visibility = () => setHidden(document.hidden)
    const timer = globalThis.setInterval(tick, 1000)
    document.addEventListener('visibilitychange', visibility)
    return () => { clearInterval(timer); document.removeEventListener('visibilitychange', visibility) }
  }, [])
  useEffect(() => {
    const controller = new AbortController()
    active.current = controller
    let live = true
    setNextRefreshAt(null)
    const timeout = setTimeout(() => controller.abort(), 20_000)
    loadOpsSnapshot(window, controller.signal).then((value) => {
      if (live) { setSnapshot(value); setError(null); setGuardReason(opsGuardReason(value)) }
    }).catch((err: unknown) => {
      if (live) setError(controller.signal.aborted ? 'Operations read timed out.' : err instanceof Error ? err.message : String(err))
    }).finally(() => {
      clearTimeout(timeout)
      if (live) { active.current = null; setNextRefreshAt(Date.now() + cadence.current * 1000) }
    })
    return () => { live = false; clearTimeout(timeout); controller.abort(); active.current = null }
    // The cadence changes without restarting a read; only window/explicit refresh do so.
  }, [window, attempt]) // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (!paused && !hidden && !active.current && nextRefreshAt !== null && now >= nextRefreshAt) refresh()
  }, [now, nextRefreshAt, hidden, paused, refresh])
  const onPause = () => {
    if (paused) { setManualPause(false); setGuardReason(null); if (refreshSec === 0) setRefreshSec(30); refresh() }
    else setManualPause(true)
  }
  const onRefreshSec = (seconds: number) => { setRefreshSec(seconds); setNextRefreshAt(Date.now() + seconds * 1000) }
  return { snapshot, error, paused, guardReason, refresh, onPause, refreshSec, onRefreshSec,
    nextRefreshAt: paused || hidden ? null : nextRefreshAt,
    countdown: hidden ? 'Tab hidden' : nextRefreshAt === null ? 'Refreshing…' : `Refresh ${Math.max(0, Math.ceil((nextRefreshAt - now) / 1000))}s` }
}
