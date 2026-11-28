/* Retained collection only. Opening never activates or substitutes a live source read. */
import { CLIENT_HEADERS } from '../../api'
import { BRAIN_HEADER, brainNow, page, refusedAsOtherBrain } from '../../brainBinding'
import { fluidFetch } from '../../fluid/http'
import type { MagnetGet, MagnetResource, MagnetSnapshot, SavedMagnet } from './contract'
import { unsupportedMagnet } from './read'
import { loadShownBatch, loadWorking, saveShownBatch, saveWorking, workingKey } from './workingState'
import { clearInspections, emptyPlaces } from './places'
import { collectionRows } from './collectionRows'
import { NO_SOURCE_TO_COLLECT } from './configuration'

const obj = (v: unknown): Record<string, any> | null => v && typeof v === 'object' && !Array.isArray(v) ? v as Record<string, any> : null
const entry = (v: unknown): v is string => typeof v === 'string' && /^ent-[a-zA-Z0-9]{6,40}$/.test(v)
const batchRef = (v: unknown): v is string => typeof v === 'string' && /^adm-[a-zA-Z0-9]{6,40}$/.test(v)

/** WHAT IS NEW SINCE THIS VIEWER LAST LOOKED, beside the collection read.
 *
 *  Not snapshot state: it is a read of the record (`collection/new`), which
 *  diffs the latest batch's row identities against the batch the viewer was
 *  last shown. That baseline is device working state, held here and persisted
 *  by `workingState.ts`; the server keeps nothing per viewer. The frame takes
 *  the count when the card opens and when a new batch lands -- there is no
 *  timer and nothing polls. */
/** WHAT ONE COLLECTION PRESS ACTUALLY DID, kept apart from what it SAID.
 *
 *  `collectionMessage` is one string for both outcomes, so a surface reading it
 *  cannot tell a collection that happened from one that failed, and a surface
 *  that guesses by its wording is guessing. The Summary has to tell them apart
 *  exactly -- it reports a stage, and a failed collection reported as
 *  "completed" would be the interface claiming something untrue (owner
 *  `ent-1d2a3d8de77b` §2) -- so the outcome is recorded here as what it was.
 *
 *  `batch` is the collection in hand after the press and `before` the one
 *  before it: equal means the press read the sources and brought back no new
 *  collection, which is a success and not a failure. Nothing here is a summary:
 *  collecting never writes one. */
export interface CollectReport { ok: boolean; said: string; before: string | null; batch: string | null; items: number | null }

export interface MagnetCollectionResource extends MagnetResource {
  /** The outcome of the last collection press in this session, or `null` when
   *  none has been pressed. Never inferred from the message's wording. */
  lastCollection(): CollectReport | null
  /** The batch this viewer was last shown, or `null` when none is recorded. */
  shownBatch(): string | null
  /** Record a batch as shown. Called when the card is opened on it. */
  markShown(batch: string): void
  /** New rows in the latest batch against that baseline. `null` is UNKNOWN --
   *  no baseline, or one the record will not verify -- never "nothing new". */
  newItemCount(signal?: AbortSignal): Promise<number | null>
}

export function createMagnetResource(at: { id: string; brainKey: string; saved: SavedMagnet; get: MagnetGet }): MagnetCollectionResource {
  if (!at.brainKey.trim()) throw new Error('Which Brain this page serves is unknown. No Magnet was opened.')
  const issue = at.saved.reason ?? unsupportedMagnet(at.saved.config, at.saved.id)
  if (issue || !at.saved.config) throw new Error(issue ?? 'The saved definition is unavailable.')
  let current: MagnetSnapshot = { title: at.saved.name, loading: false, results: [], x: 32, y: 80,
    open: false, wide: false, tab: 'Summary', overlay: null, places: emptyPlaces(),
    query: '', searchType: 'All', searchTarget: null, searchListScroll: 0, lens: null,
    returnRoute: null, settingsReturn: null, context: null, contextSuppressed: false, carried: null,
    ...loadWorking(at.brainKey, at.saved.id) }
  const heard = new Set<() => void>()
  let disposed = false, generation = 0, control: AbortController | null = null, pending: Promise<void> | null = null
  /** The baseline the new-item count is taken from, recovered for this device. */
  let shown: string | null = loadShownBatch(at.brainKey, at.saved.id)
  const emit = (change: Partial<MagnetSnapshot>) => {
    if (disposed) return
    current = { ...current, ...change }; saveWorking(at.brainKey, at.saved.id, current)
    heard.forEach((fn) => fn())
  }
  const read = (): Promise<void> => {
    if (disposed) return Promise.resolve()
    if (pending) return pending
    const mine = ++generation, abort = new AbortController(); control = abort
    emit({ loading: true, error: undefined })
    pending = (async () => {
      try {
        const selection = current.batchSelection
        const query = selection ? '?' + new URLSearchParams({ batch: selection.ref, digest: selection.digest }) : ''
        const got = await at.get(`/fluid/api/magnets/${encodeURIComponent(at.saved.id)}/collection${query}`, abort.signal)
        if (disposed || generation !== mine || abort.signal.aborted) return
        const answer = obj(got.body)
        if (got.status !== 200 || !answer || answer.error) throw new Error(answer?.error ?? `The collection is unavailable (${got.status}).`)
        if (answer.magnet !== at.saved.id || unsupportedMagnet(answer.config, at.saved.id)) throw new Error('The collection read did not match this Magnet.')
        if (answer.activation == null) {
          if (answer.page != null) throw new Error('A collection page that did not say where it came from was refused.')
          at.saved.config = answer.config
          emit({ activation: null, results: [], status: undefined, summary: undefined }); return
        }
        if (!entry(answer.activation.post) || !/^adm-[a-zA-Z0-9]{6,40}$/.test(answer.activation.artifact?.ref ?? '')) throw new Error('The collection does not name the record it was captured as.')
        /* The identities are read with the batch they belong to, so a row
           carries what it can be referred to by only for the collection
           actually being shown. */
        const decoded = collectionRows(answer.page, answer.references, answer.activation.artifact.ref)
        if (selection && (answer.activation.artifact.ref !== selection.ref || answer.activation.artifact.digest !== selection.digest)) throw new Error('That read did not return the collection that was asked for. Nothing was substituted.')
        at.saved.config = answer.config
        emit({ activation: answer.activation, results: decoded.results, status: decoded.status, reason: decoded.reason, next: undefined,
          summary: { key: 'retained-sources', status: decoded.status as 'ok' | 'partial' | 'busy' | 'unavailable', summary: { posts: decoded.posts } } })
      } catch (e) {
        if (!disposed && generation === mine && !abort.signal.aborted) emit({ error: e instanceof Error ? e.message : 'The collection could not be read.' })
      } finally {
        if (!disposed && generation === mine) { control = null; pending = null; emit({ loading: false }) }
      }
    })()
    return pending
  }
  let collecting: Promise<void> | null = null
  /** What the last collection press did, recorded as it happens. */
  let collected: CollectReport | null = null
  const collect = (): Promise<void> => {
    if (disposed) return Promise.resolve()
    if (collecting) return collecting
    const was = current.activation?.artifact?.ref ?? null
    const report = (ok: boolean, said: string, items: number | null = null) => {
      collected = { ok, said, before: was, batch: current.activation?.artifact?.ref ?? null, items }
    }
    // NOTHING CONFIGURED IS NOTHING TO COLLECT, said here rather than sent.
    // Collection walks the configured sources; with none there is nothing to
    // walk, so this is a no-op and not a wider read. The server would refuse it
    // too (`no-readable-source`), but it should not have to: no request is made.
    if (!at.saved.config?.sources.length) {
      report(false, NO_SOURCE_TO_COLLECT)
      emit({ collectionMessage: NO_SOURCE_TO_COLLECT }); return Promise.resolve()
    }
    emit({ collecting: true, collectionMessage: undefined })
    collecting = (async () => {
      try {
        const bound = await brainNow(page)
        if (!bound || page.moved() || bound.split('@')[0] !== at.brainKey.split('|').at(-1)) throw new Error('Collection unavailable: confirm this page’s Brain by reloading.')
        const who = await at.get('/fluid/api/participants?limit=1'), owner = obj(who.body)?.me
        if (who.status !== 200 || !entry(owner)) throw new Error('The server did not identify the owner. Nothing was collected.')
        const attemptKey = `${workingKey(at.brainKey)}:${at.saved.id}:collect`
        let op: string | null = null
        try { op = sessionStorage.getItem(attemptKey) } catch { /* Optional storage. */ }
        op ??= `magnet-collect-${crypto.randomUUID()}`
        try { sessionStorage.setItem(attemptKey, op) } catch { /* This request remains keyed. */ }
        const r = await fluidFetch(`/fluid/api/magnets/${encodeURIComponent(at.saved.id)}/activate`, { method: 'POST', headers: { ...CLIENT_HEADERS, [BRAIN_HEADER]: bound, 'Content-Type': 'application/json' }, body: JSON.stringify({ author: owner, op }) })
        const v = await r.json().catch(() => null)
        if (refusedAsOtherBrain(r.status, v)) page.move()
        if (!r.ok || !v?.artifact?.ref || v.magnet !== at.saved.id) {
          if (v?.refused === true) try { sessionStorage.removeItem(attemptKey) } catch { /* Optional storage. */ }
          throw new Error(v?.error ?? 'Collection outcome is unknown. Retry uses the same key; nothing retries automatically.')
        }
        try { sessionStorage.removeItem(attemptKey) } catch { /* Optional storage. */ }
        if (v.conversation && at.saved.config) at.saved.config.conversation = v.conversation
        emit({ collectionMessage: `Collected ${v.page?.results ?? ''} items. Showing the latest collection; earlier ones stay in the collection history.` })
        emit({ batchSelection: undefined })
        cancel()
        await read()
        report(true, current.collectionMessage ?? '',
          Number.isInteger(v.page?.results) ? v.page.results as number : null)
      } catch (e) {
        const said = e instanceof Error ? e.message : 'Collection failed.'
        report(false, said)
        emit({ collectionMessage: said })
      }
      finally { collecting = null; emit({ collecting: false }) }
    })()
    return collecting
  }
  const cancel = () => { generation++; control?.abort(); control = null; pending = null; emit({ loading: false }) }
  return { id: at.id, brainKey: at.brainKey, saved: at.saved, snapshot: () => current,
    subscribe: (fn) => { if (!disposed) heard.add(fn); return () => { heard.delete(fn) } }, update: emit, read, collect, cancel,
    lastCollection: () => collected,
    shownBatch: () => shown,
    markShown(batch) {
      if (!batchRef(batch) || batch === shown) return
      shown = batch; saveShownBatch(at.brainKey, at.saved.id, batch)
    },
    async newItemCount(signal) {
      // NO BASELINE IS NOT AN EMPTY ONE. Without a batch this viewer has been
      // shown there is nothing to diff against, and the server would have to be
      // told to treat the whole collection as new; it refuses that, and so does
      // this -- unknown, which the badge reports as what is held instead.
      if (!shown) return null
      try {
        const got = await at.get(`/fluid/api/magnets/${encodeURIComponent(at.saved.id)}/collection/new?since=${encodeURIComponent(shown)}`, signal)
        const answer = obj(got.body)
        // A refusal (an unknown or unverifiable baseline, 400/403/404) is unknown,
        // never zero: the count stays absent rather than understating what is new.
        if (got.status !== 200 || !answer || answer.error || answer.magnet !== at.saved.id) return null
        const count = answer.new_count
        return typeof count === 'number' && Number.isInteger(count) && count >= 0 ? count : null
      } catch { return null }
    },
    async selectBatch(batch) {
      if (batch && (!/^adm-[a-zA-Z0-9]{6,40}$/.test(batch.ref) || !/^[0-9a-f]{64}$/.test(batch.digest))) throw new Error('Choose a recorded collection with a verified digest.')
      cancel(); emit({ batchSelection: batch ?? undefined, results: [], activation: null, places: clearInspections(current.places), returnRoute: null }); await read()
    },
    dispose() { if (disposed) return; saveWorking(at.brainKey, at.saved.id, current); disposed = true; generation++; control?.abort(); heard.clear() },
  }
}
