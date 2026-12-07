/* ------------------------------------------------------------------------ *
 * THE OPERATIONS HOST (integration). One centre column holding the completed
 * read-only Ops surfaces — the Work board (Part A), the Needs You triage
 * (Part C) and the Machines fleet view (Part D, owner-authenticated reads
 * only) — with Part B's card inspector beside the board. The
 * page (Quiet2) owns WHERE this sits (the centre, an entry of the browser's
 * history, address.ts `ops`); this owns only what is inside.
 *
 * BOTH SURFACES STAY MOUNTED while either is shown (`hidden` on the other),
 * so the board's selection, column scrolls and an open inspector survive
 * switching to Needs You and back — and the host itself stays mounted while
 * a conversation or record takes the centre (Quiet2 keeps it, hidden), so
 * they survive navigating away and back too (owner: preserve the board's
 * selection, filters and scroll position while navigating between surfaces).
 *
 * Read-only throughout: nothing here moves, answers or changes Work.
 * ------------------------------------------------------------------------ */
import { useMe } from '../identity'
import type { OpsView } from '../quiet2/address'
import type { NeedsItem } from '../needsItems'
import Inspector, { useInspector } from './Inspector'
import { Machines } from './Machines'
import NeedsYou from './NeedsYou'
import OpsSurface from './OpsSurface'
import './host.css'

export default function OpsHost({ view, onView, onLeave, onOpenConversation }: {
  /** which surface is shown; the page's history entry says (address.ts) */
  view: OpsView
  /** switch surfaces: the page makes it an entry, so Back returns */
  onView: (view: OpsView) => void
  /** out of Operations, back to the conversation */
  onLeave: () => void
  /** a Needs You item's or an inspected card's conversation, opened the way
   *  the dock opens one (post and number where the item carries them) */
  onOpenConversation: (conversation: string, post?: string, number?: number) => void
}) {
  const { me } = useMe()
  const inspector = useInspector()
  const openItem = (item: NeedsItem) => {
    if (!item.conversation) return
    onOpenConversation(item.conversation, item.post ?? undefined, item.post_number ?? undefined)
  }
  const tab = (v: OpsView, words: string) => (
    <button type="button" className={'ops-host-tab' + (view === v ? ' on' : '')}
      aria-pressed={view === v} onClick={() => { if (view !== v) onView(v) }}>{words}</button>
  )
  return (
    <section className="ops-host" aria-label="Operations">
      <header className="ops-host-head">
        <button type="button" className="q2-back-btn ops-host-back" onClick={onLeave}>‹ Back</button>
        <h2 className="ops-host-name">Operations</h2>
        <nav className="ops-host-tabs" aria-label="Operations surfaces">
          {tab('board', 'Work board')}
          {tab('needs', 'Needs You')}
          {tab('machines', 'Machines')}
        </nav>
      </header>
      <div className="ops-host-body" hidden={view !== 'board'}>
        <OpsSurface onInspect={inspector.open} />
        <Inspector expectation={inspector.expectation} origin={inspector.origin}
          viewer={me ?? null} onClose={inspector.close} sheet />
      </div>
      <div className="ops-host-body" hidden={view !== 'needs'}>
        <NeedsYou onOpen={openItem} />
      </div>
      <div className="ops-host-body" hidden={view !== 'machines'}>
        <Machines />
      </div>
    </section>
  )
}
