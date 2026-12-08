/* LOCATING A WORK ON THE BOARD (review F2, owner feedback 2026-12-07).
 *
 * A Quiet post's Operations mark asks for one Work. Inspecting it is not enough: its card is
 * brought into view on the board, beside the inspector, and marked a moment. What stands
 * between the Work and its card is removed in this order, each step said by `locateStep`:
 *
 *   window   the snapshot read for the current window does not hold it: the window is widened
 *            to All and read again
 *   filters  the snapshot holds it but the strip's search, owner or wait filter (or the
 *            load-harness hide) leaves it out: those filters are cleared
 *   board    no board shown holds its card: the default board, which holds every Work, is shown
 *   scroll   its card is drawn: scrolled into view and highlighted
 *   absent   none of these can show it (not in the All snapshot's page): the inspector says so
 *
 * Read-only: nothing here asks the server for anything but the board read it already makes. */
import type { OpsFilters, OpsSnapshot, OpsWorkItem } from './contract'

export type LocateStep = 'wait' | 'window' | 'filters' | 'board' | 'scroll' | 'absent'

export function locateStep(work: string, snapshot: OpsSnapshot | null, filters: OpsFilters, shown: readonly OpsWorkItem[], cardDrawn: boolean, boardTried: boolean): LocateStep {
  if (!snapshot || snapshot.meta.window !== filters.window) return 'wait'
  const held = snapshot.mentis.items.find((i) => i.expectation === work)
  if (!held) return filters.window === 'all' ? 'absent' : 'window'
  if (!shown.some((i) => i.expectation === work)) return 'filters'
  if (cardDrawn) return 'scroll'
  return boardTried ? 'absent' : 'board'
}

/** The strip's filters with nothing that hides this Work. */
export function filtersShowing(filters: OpsFilters, item: OpsWorkItem | undefined): OpsFilters {
  return { ...filters, search: '', participant: '', waitFilter: '', hideLoadHarness: item?.is_load_harness ? false : filters.hideLoadHarness }
}

/** The card (or compact row) of a Work on a shown board pane. */
export function cardOf(work: string): HTMLElement | null {
  const all = document.querySelectorAll<HTMLElement>('.q-shell .q-pane [data-inspect]')
  for (const el of all) if (el.dataset.inspect === work) return el
  return null
}

/** Bring the card into view clear of the inspector (on the right), and mark it a moment. */
export function bringIntoView(el: HTMLElement, inspectorWidth: number) {
  el.scrollIntoView({ block: 'center', inline: 'center' })
  const wrap = el.closest<HTMLElement>('.q-kanban-wrap, .q-swim-cols, .q-swim-scroll')
  const room = window.innerWidth - inspectorWidth - 16
  const r = el.getBoundingClientRect()
  if (wrap && room > r.width && r.right > room) wrap.scrollLeft += r.right - room
  el.classList.remove('q-card-located'); void el.offsetWidth; el.classList.add('q-card-located')
  window.setTimeout(() => el.classList.remove('q-card-located'), 2600)
}
