/* WHAT A WORK MAY DO BEYOND ORGANISING, WHERE IT RUNS, AND IN WHICH DIRECTORY
 * (batch E: E-1, E-16, E-2). Kept free of React so the unit check runs it
 * without a browser (tests/quiet_work_grants_unit.ts).
 *
 * GOVERNED OPERATIONS (E-1). Some operations are held only when the owner
 * names them in the Work's authority -- running jobs on linked machines,
 * deploying a release to TEST. The server says which they are and what each
 * allows (`GET /api/authority`); the page offers exactly those and never
 * names an operation itself, so one added on the server appears here with its
 * words. Granting one sends the Work's whole `authority`: the organising set
 * when it may coordinate, then the governed operations chosen. An explicit
 * authority REPLACES what the work had, so on a reply what it already holds
 * is carried into the choice (`heldGoverned`) and only what the owner changes
 * changes -- unticking one is how a grant is revoked.
 *
 * WHERE IT RUNS (E-16). `node` names this machine (`local`) or a linked
 * execution node by its id; the server places the run there or refuses,
 * never elsewhere. Unset is Mentis placing it.
 *
 * THE WORK'S REPOSITORY (E-2). An absolute directory: the run works there, is
 * placed only on a machine that holds it, and Permission Mode's approved
 * workspaces always include it -- so routine operations in it are not asked
 * one by one. */

import { grantedAuthority, type Addressee } from '../../composer/draft'
import { useApi } from '../../api'

export { grantedAuthority }

export interface GovernedOp {
  operation: string
  /** a few words, for the option's name */
  name: string
  /** what it allows, in the owner's words */
  allows: string
}

export interface AuthorityCatalogue {
  /** what "May coordinate this work" grants */
  organising: string[]
  governed: GovernedOp[]
}

export const AUTHORITY_PATH = '/api/authority'

export const useAuthorityCatalogue = (want = true) =>
  useApi<AuthorityCatalogue>(want ? AUTHORITY_PATH : null, { live: false })

/** The governed operations an authority list holds, in the catalogue's order. */
export function heldGoverned(authority: string[] | undefined, catalogue: AuthorityCatalogue | null): string[] {
  if (!authority || !catalogue) return []
  return catalogue.governed.map((g) => g.operation).filter((op) => authority.includes(op))
}

/** Tick or untick one governed operation. `inherited` is what the work a reply
 *  continues holds now (its governed operations and whether it coordinates);
 *  absent for new Work. Returns the addressee as the owner left it. */
export function toggleGrant(
  who: Addressee,
  op: string,
  catalogue: AuthorityCatalogue,
  inherited?: { governed: string[]; coordinate: boolean; coordinateDecided: boolean } | null,
): Addressee {
  const base = who.grants ?? inherited?.governed ?? []
  const next = base.includes(op) ? base.filter((x) => x !== op) : [...base, op]
  const ordered = catalogue.governed.map((g) => g.operation).filter((x) => next.includes(x))
  /* New Work with nothing granted says nothing: an explicit empty authority
     would be a different request from ordinary work. */
  if (!inherited && ordered.length === 0) return { ...who, grants: undefined, organising: undefined }
  const out: Addressee = { ...who, grants: ordered, organising: [...catalogue.organising] }
  /* An explicit authority replaces the work's: whether it coordinates is
     carried as it is now unless the owner chose otherwise here. */
  if (inherited && !inherited.coordinateDecided) {
    out.coordinate = inherited.coordinate
    out.decided = [...new Set([...(who.decided ?? []), 'coordinate' as const])]
  }
  return out
}

/** Choosing whether a reply's work coordinates must not drop the governed
 *  operations it holds: an explicit authority replaces the work's. Carries
 *  them into the choice where nothing was said about them yet. */
export function keepGrants(next: Addressee, catalogue: AuthorityCatalogue | null, inheritedGoverned: string[]): Addressee {
  if (next.grants !== undefined || !catalogue || inheritedGoverned.length === 0) return next
  return { ...next, grants: [...inheritedGoverned], organising: [...catalogue.organising] }
}

/** The row's value: the names of what is granted. */
export function grantsWords(ops: string[], catalogue: AuthorityCatalogue | null): string {
  if (ops.length === 0) return 'None'
  return ops.map((op) => catalogue?.governed.find((g) => g.operation === op)?.name ?? op).join(' · ')
}

/* -- where it runs -------------------------------------------------------- */

export const LOCAL_NODE = 'local'

/** One linked execution node as the owner's security read lists it. */
export interface NodeChoice {
  node: string | null
  label: string
  status?: 'linked' | 'not linked' | 'unknown'
  build_differs?: string | null
}

/** What the node row offers beside a node: whether work can be placed there now. */
export function nodeNote(n: NodeChoice): { note: string; off: boolean } {
  if (n.status === 'not linked') return { note: 'not linked now', off: true }
  if (n.build_differs) return { note: 'runs another release: offered no work', off: true }
  if (n.status === 'unknown') return { note: 'link not known', off: false }
  return { note: 'linked', off: false }
}

export function nodeWords(node: string | undefined, nodes: NodeChoice[]): string {
  if (!node) return 'Where Mentis places it'
  if (node === LOCAL_NODE) return 'This machine'
  return nodes.find((n) => n.node === node)?.label || node
}

/* -- the work's repository ------------------------------------------------ */

/** An absolute directory as typed, trimmed; null when it is not one. Windows
 *  (`C:\x`, `C:/x`, `\\server\share`) and POSIX (`/x`) alike: the server
 *  checks it again on its own platform. */
export function repositoryOf(typed: string): string | null {
  const t = typed.trim()
  if (!t) return null
  return /^([A-Za-z]:[\\/]|\\\\|\/)/.test(t) ? t : null
}
