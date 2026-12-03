/* WHAT THIS WORK IS DONE UNDER: the one reading of a choice in the selector
 * that "Use…" and `/workflow` both open (`UseSelector.tsx`). Pure, so it is
 * testable without a DOM.
 *
 * NOTHING NEW TRAVELS. Every choice lands in `draft.use.governed`, which
 * `bodyOf` already sends as `governed` and the server already records on the
 * request, composes into the run and judges under the request's authority.
 * `use.workflows` only remembers WHICH of those ids are Workflows, so the
 * composer can show the chosen Workflow as such and keep it to one.
 *
 * ONE WORKFLOW AT A TIME. A request is done under a Workflow; choosing another
 * replaces it and choosing it again (or "Default") clears it. Other material
 * that directs work -- a Discipline, a Kind added later -- is still toggled
 * freely beside it, exactly as Use… always did.
 *
 * WHICH ROWS ARE WORKFLOWS is read by declaration, never by name: a Kind whose
 * authoring form declares an `activities` input (`carriesActivities`), the
 * same test the server's `workflows_of` makes. */

import type { Id } from '../../api'
import type { Use } from '../../composer/draft'

export interface Row { entry: Id; kind: string; summary: string; governs?: boolean }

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
export function withWorkflow(use: Use | undefined, w: { entry: Id; name: string } | null): Use | undefined {
  const before = new Set(use?.workflows ?? [])
  const kept = (use?.governed ?? []).filter((g) => !before.has(g) || g === w?.entry)
  const governed = w && !kept.includes(w.entry) ? [...kept, w.entry] : kept
  if (!governed.length) return undefined
  return {
    ...use,
    governed,
    said: w ? { ...use?.said, [w.entry]: w.name } : { ...use?.said },
    workflows: w ? [w.entry] : [],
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

/** The `/workflow` command: what follows the `/` opens the selector when it
 *  is this command typed out (or begun: `/wor`). */
export const WORKFLOW_COMMAND = 'workflow'
