/* WHAT THIS WORK IS DONE UNDER: the one reading of a choice in the dedicated
 * Workflow selector (`WorkflowSelector.tsx`). Pure, so it is
 * testable without a DOM.
 *
 * NOTHING NEW TRAVELS. Every choice lands in `draft.use.governed`, which
 * `bodyOf` already sends as `governed` and the server already records on the
 * request, composes into the run and judges under the request's authority.
 * `use.workflows` only remembers WHICH of those ids are Workflows, so the
 * composer can show the chosen Workflow as such and keep it to one.
 *
 * ONE WORKFLOW AT A TIME, with three meanings. `automatic` says nothing and
 * leaves the server's placed/default Workflow logic alone. `explicit` names
 * one Workflow. There is deliberately no `none`: the server always composes
 * placed and Whole-Brain Workflows, even when `governed: []` is present, so
 * presenting that as "No Workflow" would be false. The choice marker is
 * draft-only and is never sent.
 *
 * WHICH ROWS ARE WORKFLOWS is read by declaration, never by name: a Kind whose
 * authoring form declares an `activities` input (`carriesActivities`), the
 * same test the server's `workflows_of` makes. */

import type { Id } from '../../api'
import type { Use } from '../../composer/draft'

export interface Row { entry: Id; kind: string; summary: string; governs?: boolean }
export type WorkflowChoice = 'automatic' | 'explicit'

/** The selector's two groups, in the order the register listed them. */
export function grouped(rows: Row[], procedural: Set<string>): { workflows: Row[]; other: Row[] } {
  return {
    workflows: rows.filter((r) => procedural.has(r.kind)),
    other: rows.filter((r) => !procedural.has(r.kind)),
  }
}

/** The rows to show for what is typed: the register's own answer once it
 *  has answered for these words, else the rows held, narrowed to those whose
 *  words or Kind contain them (any case). */
export function narrowed(rows: Row[], typed: string, answeredFor: string | null): Row[] {
  if (answeredFor === typed) return rows
  const q = typed.toLowerCase()
  return q ? rows.filter((r) => r.summary.toLowerCase().includes(q) || r.kind.toLowerCase().includes(q)) : rows
}

/** The Workflow chosen for this work, if any (the last one remembered). */
export function chosenWorkflow(use: Use | undefined): Id | null {
  const ids = (use?.workflows ?? []).filter((w) => use?.governed.includes(w))
  return ids.length ? ids[ids.length - 1] : null
}

/** The use with `w` as its one Workflow, or with no Workflow when `w` is null.
 *  Absent comes back when nothing at all is left ("nothing said"). */
export function withWorkflow(
  use: Use | undefined,
  choice: { entry: Id; name: string } | 'automatic',
): Use | undefined {
  const before = new Set(use?.workflows ?? [])
  const workflow = typeof choice === 'object' ? choice : null
  const kept = (use?.governed ?? []).filter((g) => !before.has(g) || g === workflow?.entry)
  const governed = workflow && !kept.includes(workflow.entry) ? [...kept, workflow.entry] : kept
  if (choice === 'automatic' && !governed.length) return undefined
  return {
    ...use,
    governed,
    said: workflow ? { ...use?.said, [workflow.entry]: workflow.name } : { ...use?.said },
    workflows: workflow ? [workflow.entry] : [],
    workflowChoice: workflow ? 'explicit' : 'automatic',
  }
}

/** Other material toggled on or off beside the Workflow, as Use… always did. */
export function toggled(use: Use | undefined, r: { entry: Id; summary: string }): Use | undefined {
  const governed = use?.governed ?? []
  const on = governed.includes(r.entry)
  const next = on ? governed.filter((g) => g !== r.entry) : [...governed, r.entry]
  if (!next.length) return undefined
  return { ...use, governed: next, said: { ...use?.said, [r.entry]: r.summary } }
}

/** Without one id (a chip's ×). */
export function without(use: Use | undefined, id: Id): Use | undefined {
  const governed = (use?.governed ?? []).filter((g) => g !== id)
  if (!governed.length) return undefined
  return { ...use!, governed, ...(use?.workflows ? { workflows: use.workflows.filter((w) => w !== id) } : {}) }
}

/** The canonical plural command. `/workflow` matches it as a prefix alias. */
export const WORKFLOW_COMMAND = 'workflows'
