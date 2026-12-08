/* OPERATIONS' OWN APPEARANCE OVERRIDES (owner feedback 2026-12-07).
 *
 * The general look is shared with Quiet and is not kept here: the Brain's
 * background, the theme, the reading surface (solid or glass, its opacity and
 * blur) and the header bar are Quiet's own stores (Look.tsx, prefs.ts §1), so
 * a change made in either workspace is the same change in both.
 *
 * What Operations adds is a workspace override: how strongly the background
 * picture is dimmed behind the boards. A board is dense, so the default keeps
 * the picture faint and the current Operations look as it was; the owner can
 * let more of it through. Browser-local and global, like every other "how
 * things look" preference (prefs.ts). */
import { useSyncExternalStore } from 'react'

export interface OpsLook {
  /** 0 shows the background as Quiet does; 100 hides it behind a solid canvas */
  dim: number
}
export const OPS_LOOK_KEY = 'q2:ops-look'
export const OPS_LOOK_DEFAULT: OpsLook = { dim: 70 }

const bounded = (v: unknown, d: number) => typeof v === 'number' && Number.isFinite(v) ? Math.max(0, Math.min(100, Math.round(v))) : d

export function readOpsLook(raw: string | null): OpsLook {
  try {
    const v: unknown = raw === null ? null : JSON.parse(raw)
    const o = v && typeof v === 'object' && !Array.isArray(v) ? v as Record<string, unknown> : {}
    return { dim: bounded(o.dim, OPS_LOOK_DEFAULT.dim) }
  } catch { return { ...OPS_LOOK_DEFAULT } }
}

let look: OpsLook = (() => { try { return readOpsLook(localStorage.getItem(OPS_LOOK_KEY)) } catch { return { ...OPS_LOOK_DEFAULT } } })()
const heard = new Set<() => void>()
export function setOpsLook(change: Partial<OpsLook>) {
  look = { dim: bounded(change.dim, look.dim) }
  try { localStorage.setItem(OPS_LOOK_KEY, JSON.stringify(look)) } catch { /* this page only */ }
  heard.forEach((f) => f())
}
export const useOpsLook = () => useSyncExternalStore((f) => { heard.add(f); return () => { heard.delete(f) } }, () => look, () => look)
