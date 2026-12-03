/* WORKFLOW DRAFT HELPERS. The main `/` palette contains one Workflows
 * category; the dedicated surface (`WorkflowSelector.tsx`) owns the catalogue
 * and the choice, which `selection.withWorkflow` writes into `draft.use`. */

import type { Trigger } from '../../composer/trigger'

/** One established Workflow, as the governed register lists it. */
export interface WorkflowRow {
  entry: string
  name: string
  description?: string
  steps?: string[]
  kind?: string
}

/** Rows of `/fluid/api/governed?state=standing&kind=workflow`: `summary` is
 *  the Workflow's first declared field, its name. Rows without one are left
 *  out, since there is nothing to type to find them. */
export function workflowsOf(got: { groups?: Record<string, { entry: string; kind?: string; summary?: string; governs?: boolean }[]> } | null): WorkflowRow[] {
  return (got?.groups?.standing ?? [])
    .filter((r) => r.governs !== false && !!r.summary?.trim())
    .map((r) => ({ entry: r.entry, name: r.summary!.trim() }))
}

/** The text without the `/…` token, and where the caret goes. One space is
 *  kept where the token sat between two words. */
export function dropToken(text: string, t: Pick<Trigger, 'start' | 'end'>): { text: string; caret: number } {
  const before = text.slice(0, t.start)
  let after = text.slice(t.end)
  if ((before === '' || /\s$/.test(before)) && after.startsWith(' ')) after = after.slice(1)
  return { text: before + after, caret: before.length }
}
