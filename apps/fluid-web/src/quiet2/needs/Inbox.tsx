/* NEEDS YOU AS AN INBOX (owner direction 2026-12-04): what needs the owner,
 * understood at a glance, answered in place.
 *
 *   - ONE COMPACT ROW PER DECISION: its one-line summary, the recommended
 *     answer, and a mark where a draft or a deferral is kept. Grouped by the
 *     author's group; a group never makes its decisions one answer.
 *   - ONE DECISION OPENS AT A TIME, on demand: the question, why it is asked,
 *     the answers to choose from with what each does, the recommendation and
 *     why, and the answer controls the decision needs (a choice, or words).
 *     What supports it -- scope, steps, evidence, who asked, where and when --
 *     stays folded under Details.
 *   - ANSWERED ONE BY ONE, IN ANY ORDER, PARTLY: each answer is the owner's
 *     own reply closing that one question (experimental/decisions.ts `send`,
 *     the forms' own path). Defer sets one aside for later; Ask for
 *     clarification closes it unanswered with the owner's question to whoever
 *     asked (the record's withdrawal, said as what it does).
 *   - SEVERAL AT ONCE where that is meaningful: select decisions, then approve
 *     their recommendations, defer, discuss or copy them together. "Review
 *     recommended answers" lists every recommendation to approve in one press.
 *   - DISCUSS WITH AN AGENT: one decision, a group, the selection or the whole
 *     queue opens a Conversation holding all of it as context (queue.ts
 *     `queueText`), with the composer ready to ask an agent; the same
 *     Conversation is continued next time.
 *   - COPY: one press, the selection or the whole queue, as clean text.
 *   - PROGRESS IS KEPT BESIDE THE BRAIN (queue.ts `keep`), so leaving and
 *     coming back -- here, in another tab, another browser -- finds every
 *     draft, deferral and selection as it was.
 * Never on a read-only page: there it lists and copies, and answers nothing. */
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import * as D from '../../experimental/decisions'
import type { NeedsItem } from '../../needsItems'
import { store } from '../../fluid/store'
import { emptyDraft } from '../../composer/draft'
import { saveDraft } from '../../fluid/composer/drafts'
import { repairText } from '../text'
import { announceAdvance, post, CLIENT_HEADERS } from '../../api'
import { fluidFetch } from '../../fluid/http'
import { buildAdoptPayload } from '../../fluid/governance/ladderTypes'
import {
  approvable, countWords, decisionsOf, discussAsk, grouped, keep, queueText, readKept, staleOf,
  EMPTY_KEPT, type AdoptionCard, type Decision, type Kept, type Progress,
} from './queue'
import './inbox.css'

type Go = (conversation: string, post?: string, number?: number) => void

const keyOfItem = (it: NeedsItem) => (it.post ? D.keyOf({ post: it.post }) : D.keyOf({ ids: it.asks }))

/** Every decision item's forms, read (and kept current) by the decisions store. */
function useForms(items: NeedsItem[]): { formsOf: (it: NeedsItem) => D.Group[] | null; youOf: (it: NeedsItem) => string | null; reading: boolean; failed: string | null; version: number } {
  const keys = useMemo(() => [...new Set(items.filter((it) => it.kind === 'decision').map(keyOfItem))], [items])
  const joined = keys.join('|')
  const version = useSyncExternalStore(
    useCallback((f: () => void) => { const offs = keys.map((k) => D.onHeld(k, f)); return () => offs.forEach((o) => o()) }, [joined]), // eslint-disable-line react-hooks/exhaustive-deps
    () => keys.map((k) => D.heldOf(k)?.at ?? 0).join(','),
  )
  useEffect(() => { for (const k of keys) void D.load(k) }, [joined]) // eslint-disable-line react-hooks/exhaustive-deps
  const formsOf = useCallback((it: NeedsItem) => {
    const read = D.heldOf(keyOfItem(it))?.read
    return read ? D.groupsOf(read, it.asks) : null
  }, [version]) // eslint-disable-line react-hooks/exhaustive-deps
  const youOf = useCallback((it: NeedsItem) => D.heldOf(keyOfItem(it))?.read?.you ?? null, [version]) // eslint-disable-line react-hooks/exhaustive-deps
  const reading = keys.some((k) => !D.heldOf(k)?.read && !D.heldOf(k)?.error)
  const failed = keys.map((k) => D.heldOf(k)?.error).find(Boolean) ?? null
  return { formsOf, youOf, reading, failed, version: version.length }
}

/** THE OPEN ADOPTION REQUESTS' CARDS (`/api/ladder/adoption`, the Brain's own For adoption
 *  read): an adoption request is an owner decision, listed beside the forms' questions and
 *  answered by Adopt or Decline exactly as the Brain's record page answers it. Read again
 *  whenever what is listed moves. */
function useAdoptions(items: NeedsItem[]): { adoptionOf: (ask: string) => AdoptionCard | null; reading: boolean } {
  const listed = items.filter((it) => it.kind === 'decision').map((it) => it.asks.join(',')).join('|')
  const [cards, setCards] = useState<AdoptionCard[] | null>(null)
  useEffect(() => {
    if (!listed) { setCards([]); return }
    let live = true
    fluidFetch('/api/ladder/adoption', { headers: CLIENT_HEADERS })
      .then((r) => r.json().catch(() => null).then((got) => (r.ok && got && Array.isArray(got.requests) ? got.requests as AdoptionCard[] : [])))
      .catch(() => [] as AdoptionCard[])
      .then((got) => { if (live) setCards(got) })
    return () => { live = false }
  }, [listed])
  const adoptionOf = useCallback((ask: string) => cards?.find((c) => c.ask === ask) ?? null, [cards])
  return { adoptionOf, reading: cards === null }
}

/** Adopt or decline an adoption request, as the Brain's record page does (BrainDecision). */
async function decideAdoption(card: AdoptionCard, adopt: boolean, because: string): Promise<string> {
  const me = await store.loadMe()
  if (adopt) {
    await post(`/api/entries/${encodeURIComponent(card.entry)}/adopt`, buildAdoptPayload(card, {
      me, because: because.trim() || card.because || 'Adopted from Needs You.',
    }))
  } else {
    if (!because.trim()) throw new Error('Say why first: a decline is recorded with its reason.')
    await post(`/api/entries/${encodeURIComponent(card.entry)}/decline`, { attributed_to: me, because: because.trim(), request: card.request })
  }
  announceAdvance()
  return adopt ? `Adopted. The ${card.kind} is in effect.` : `Declined. The ${card.kind} stays recorded as experience.`
}

/** The owner's kept progress: read once, changed here, written beside the Brain. */
function useKept(readOnly: boolean) {
  const [kept, setKept] = useState<Kept | null>(null)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => { readKept().then(setKept, (e: unknown) => { setKept(EMPTY_KEPT); setError(String((e as Error)?.message ?? e)) }) }, [])
  const timers = useRef(new Map<string, number>())
  const change = useCallback((id: string, p: Progress | null, soon = false) => {
    setKept((k) => {
      const base = k ?? EMPTY_KEPT
      const decisions = { ...base.decisions }
      if (p === null) delete decisions[id]
      else decisions[id] = { ...(decisions[id] ?? {}), ...p }
      return { ...base, decisions }
    })
    if (readOnly) return
    const send = () => {
      timers.current.delete(id)
      setKept((k) => {
        const now = k?.decisions[id] ?? null
        void keep({ decisions: { [id]: now } }).then(() => setError(null), (e: unknown) => setError(String((e as Error)?.message ?? e)))
        return k
      })
    }
    const had = timers.current.get(id)
    if (had) window.clearTimeout(had)
    if (soon) timers.current.set(id, window.setTimeout(send, 600))
    else send()
  }, [readOnly])
  const discussed = useCallback((key: string, conversation: string) => {
    setKept((k) => ({ ...(k ?? EMPTY_KEPT), discussions: { ...(k ?? EMPTY_KEPT).discussions, [key]: { conversation, at: Date.now() / 1000 } } }))
    if (!readOnly) void keep({ discussions: { [key]: conversation } }).catch(() => {})
  }, [readOnly])
  const forget = useCallback((ids: string[]) => {
    if (!ids.length || readOnly) return
    setKept((k) => {
      const decisions = { ...(k ?? EMPTY_KEPT).decisions }
      for (const id of ids) delete decisions[id]
      return { ...(k ?? EMPTY_KEPT), decisions }
    })
    void keep({ decisions: Object.fromEntries(ids.map((id) => [id, null])) }).catch(() => {})
  }, [readOnly])
  return { kept: kept ?? EMPTY_KEPT, loaded: kept !== null, error, change, discussed, forget }
}

async function copyText(text: string): Promise<boolean> {
  try { await navigator.clipboard.writeText(text); return true } catch { /* fall through */ }
  try {
    const t = document.createElement('textarea')
    t.value = text; t.setAttribute('readonly', ''); t.style.position = 'fixed'; t.style.opacity = '0'
    document.body.appendChild(t); t.select()
    const ok = document.execCommand('copy'); t.remove(); return ok
  } catch { return false }
}

const optionLetter = (i: number) => String.fromCharCode(65 + i)

/** Where a discussion of exactly these decisions is kept: one decision by its id, several by a
 *  short fingerprint of their ids (so the same selection continues the same Conversation). */
function selectionKey(ds: Decision[]): string {
  if (ds.length === 1) return ds[0].id
  let h = 0
  for (const c of ds.map((d) => d.id).sort().join(',')) h = (Math.imul(h, 31) + c.charCodeAt(0)) | 0
  return `group:selection ${ds.length} ${(h >>> 0).toString(16)}`
}

/* -------------------------------------------------------------- the inbox */

export default function Inbox({ items, listed = true, go, readOnly, stale }: {
  items: NeedsItem[]; go: Go; readOnly: boolean
  /** whether `items` is the list as read, not the empty list before the first read */
  listed?: boolean
  /** the server now serves another Brain: list only */
  stale?: boolean
}) {
  const { formsOf, youOf, reading: readingForms, failed, version } = useForms(items)
  const { adoptionOf, reading: readingAdoptions } = useAdoptions(items)
  const reading = readingForms || readingAdoptions
  const all = useMemo(() => decisionsOf(items, formsOf, adoptionOf), [items, formsOf, adoptionOf, version]) // eslint-disable-line react-hooks/exhaustive-deps
  const { kept, loaded, error: keptError, change, discussed, forget } = useKept(readOnly || !!stale)
  const [open, setOpen] = useState<string | null>(null)
  const [reviewing, setReviewing] = useState(false)
  const [showDeferred, setShowDeferred] = useState(false)
  const [said, setSaid] = useState<string | null>(null)
  /* busy: answers are being written (approving); discussing: a discussion is being opened. Apart, so a slow
     approval (each adoption is written in turn) never stops the owner discussing or copying meanwhile */
  const [busy, setBusy] = useState(false)
  const [discussing, setDiscussing] = useState(false)
  const [approving, setApproving] = useState<{ done: number; total: number } | null>(null)
  const answering = !readOnly && !stale

  /* WHAT IS KEPT FOR A DECISION NO LONGER ASKED is dropped: once the list itself has been read
     (before that it is empty, and everything would look gone), and by what the list says is
     asked, never by what this view has finished reading about it */
  const openIds = useMemo(() => new Set(items.flatMap((it) => it.asks)), [items])
  useEffect(() => {
    if (!listed || !loaded || reading || failed || !answering) return
    const gone = staleOf(kept, openIds)
    if (gone.length) forget(gone)
  }, [listed, loaded, reading, failed, openIds, kept, forget, answering])

  const active = all.filter((d) => !kept.decisions[d.id]?.deferred)
  const deferred = all.filter((d) => kept.decisions[d.id]?.deferred)
  const selected = all.filter((d) => kept.decisions[d.id]?.selected)
  const recommendable = all.filter(approvable)
  const sel = (d: Decision, on: boolean) => change(d.id, { selected: on })
  const clearSel = () => selected.forEach((d) => change(d.id, { selected: false }))

  const tell = (words: string) => { setSaid(words); window.setTimeout(() => setSaid((s) => (s === words ? null : s)), 6000) }

  const copy = async (ds: Decision[], what: string) => {
    const ok = await copyText(queueText(ds, kept, what))
    tell(ok ? `Copied ${countWords(ds)} as text.` : 'The browser did not allow copying here.')
  }

  /* DISCUSS: the same Conversation each time for the same scope */
  const discuss = async (ds: Decision[], key: string, title: string) => {
    const had = kept.discussions[key]?.conversation
    if (had && store.conversations.get(had)?.state !== 'deleted') { go(had); return }
    if (discussing) return
    setDiscussing(true)
    try {
      const me = await store.loadMe()
      const made = await store.createConversation(me, undefined, title.slice(0, 120))
      const conv = made.conversation
      /* the ask waits in the composer, wherever this Conversation opens it: on the Conversation
         (kept before anything can show it, so its composer starts with it), or (as Quiet opens
         a Conversation of one post) in that post's thread */
      const ask = { ...emptyDraft(), text: discussAsk(ds) }
      saveDraft(`conversation:${conv}`, ask)
      const context = queueText(ds, kept, title)
      const got = await D.postAsOwner(conv, {
        author: me, text: context, parts: [{ type: 'text', text: context }], addressed_to: [], topics: [],
        because: 'the decisions to discuss, from Needs You', action: 'record-only', dispatch: [], replies_to: null,
        op: typeof crypto !== 'undefined' && 'randomUUID' in crypto ? crypto.randomUUID() : `needs-discuss-${conv}-${Date.now()}`,
      })
      if (got.status >= 400) throw new Error(String(got.body?.error ?? got.status))
      const posted = typeof got.body?.turn === 'string' ? got.body.turn : null
      if (posted) saveDraft(`thread:${conv}:${posted}`, ask)
      discussed(key, conv)
      /* the page opens only Conversations its list holds: read it with this one in first */
      await store.loadList().catch(() => {})
      go(conv)
    } catch (e) {
      tell(`Could not open a discussion: ${String((e as Error)?.message ?? e)}`)
    } finally { setDiscussing(false) }
  }

  /* APPROVE RECOMMENDATIONS: each decision answered on its own, as its form would */
  const approve = async (ds: Decision[]) => {
    const can = ds.filter(approvable)
    if (!can.length || busy) return
    setBusy(true)
    setApproving({ done: 0, total: can.length })
    let done = 0
    let why: string | null = null
    for (const d of can) {
      const r = d.recommended!
      if (d.adoption) {
        try { await decideAdoption(d.adoption, true, r.because ?? ''); done += 1; change(d.id, null) } catch (e) { why = String((e as Error)?.message ?? e); break }
        setApproving({ done, total: can.length })
        continue
      }
      const pick: D.Pick = r.option !== null ? { kind: 'option', option: r.option } : { kind: 'own' }
      const text = r.option !== null ? (kept.decisions[d.id]?.text ?? '') : r.answer
      try {
        const got = await D.send(d.form, [{ ask: d.ask, pick, text }], youOf(d.item))
        if (got.sent.includes(d.id)) { done += 1; change(d.id, null) } else { why = got.refused?.why ?? 'its outcome is not known yet'; break }
      } catch (e) { why = String((e as Error)?.message ?? e); break }
      setApproving({ done, total: can.length })
    }
    setApproving(null)
    setBusy(false)
    setReviewing(false)
    void store.loadNeedsItems().catch(() => {})
    tell(why ? `Approved ${done} of ${can.length}; stopped: ${why}` : `Approved ${done} recommendation${done === 1 ? '' : 's'}.`)
  }

  const head = countWords(active, deferred.length)
  if (!all.length) {
    if (reading) return <li className="q2-nyi-note">Reading the decisions…</li>
    if (failed) return <li className="q2-nyi-note" role="alert">Could not read the decisions: {failed}</li>
    return null
  }
  return (
    <li className="q2-nyi-inbox" data-needs-inbox>
      <div className="q2-nyi-bar">
        <span className="q2-nyi-count" data-unresolved={all.length}>{head}</span>
        <span className="q2-nyi-acts">
          {answering && recommendable.length > 0 && (
            <button type="button" className="q2-nyi-act" aria-pressed={reviewing} onClick={() => setReviewing(!reviewing)} data-review-recommended>
              Review recommended answers ({recommendable.length})
            </button>
          )}
          {answering && <button type="button" className="q2-nyi-act" disabled={discussing} onClick={() => void discuss(all, 'queue', 'Needs You: the whole queue')} data-discuss="queue">
            {kept.discussions.queue ? 'Continue discussing the queue' : 'Discuss all with an agent'}
          </button>}
          <button type="button" className="q2-nyi-act" onClick={() => void copy(all, 'Decisions waiting for the owner')} data-copy="queue">Copy all</button>
        </span>
      </div>
      {approving && <p className="q2-nyi-said" role="status" data-approving>Approving {approving.done + 1 < approving.total ? `${approving.done + 1} of ${approving.total}` : approving.total === 1 ? 'one recommendation' : `the last of ${approving.total}`}… each is written in turn and can take a while; you can keep reading, copying or discussing meanwhile.</p>}
      {said && <p className="q2-nyi-said" role="status">{said}</p>}
      {keptError && <p className="q2-nyi-said" role="alert">Progress is not being kept beside the Brain just now ({keptError}); it stays on this page.</p>}

      {reviewing && <Review ds={recommendable} initial={selected.filter(approvable).map((d) => d.id)} busy={busy} onApprove={(ds) => void approve(ds)} onClose={() => setReviewing(false)} />}

      {selected.length > 0 && (
        <div className="q2-nyi-selbar" data-selection>
          <span>{selected.length} selected</span>
          {answering && selected.some(approvable) && <button type="button" className="q2-nyi-act" disabled={busy} onClick={() => void approve(selected)}>Approve recommended ({selected.filter(approvable).length})</button>}
          {answering && <button type="button" className="q2-nyi-act" onClick={() => selected.forEach((d) => change(d.id, { deferred: true, selected: false }))}>Defer</button>}
          {answering && <button type="button" className="q2-nyi-act" disabled={discussing} onClick={() => void discuss(selected, selectionKey(selected), `Needs You: ${selected.length} decisions`)}>Discuss</button>}
          <button type="button" className="q2-nyi-act" onClick={() => void copy(selected, `${selected.length} selected decisions`)} data-copy="selected">Copy</button>
          <button type="button" className="q2-link-quiet" onClick={clearSel}>Clear</button>
        </div>
      )}

      {grouped(active).map((g) => (
        <section key={g.name} className="q2-nyi-group" data-group={g.name}>
          <header className="q2-nyi-group-head">
            <h3>{repairText(g.name)} <span className="q2-nyi-n">{g.decisions.length}</span></h3>
            <span className="q2-nyi-group-acts">
              {answering && <button type="button" className="q2-link-quiet" disabled={discussing} onClick={() => void discuss(g.decisions, `group:${g.name}`, `Needs You: ${g.name}`)}>Discuss</button>}
              <button type="button" className="q2-link-quiet" onClick={() => void copy(g.decisions, g.name)}>Copy</button>
            </span>
          </header>
          <ul className="q2-nyi-rows">
            {g.decisions.map((d) => (
              <Row key={d.id} d={d} kept={kept.decisions[d.id]} open={open === d.id} answering={answering}
                onToggle={() => setOpen(open === d.id ? null : d.id)} onSelect={(on) => sel(d, on)}
                change={(p, soon) => change(d.id, p, soon)} you={youOf(d.item)} go={go} busy={busy}
                onDiscuss={() => void discuss([d], d.id, `Needs You: ${d.summary}`)}
                onCopy={() => void copy([d], d.summary)} tell={tell} />
            ))}
          </ul>
        </section>
      ))}

      {deferred.length > 0 && (
        <section className="q2-nyi-group q2-nyi-deferred" data-group="deferred">
          <header className="q2-nyi-group-head">
            <h3><button type="button" className="q2-link-quiet" aria-expanded={showDeferred} onClick={() => setShowDeferred(!showDeferred)}>
              {showDeferred ? '▾' : '▸'} Deferred</button> <span className="q2-nyi-n">{deferred.length}</span></h3>
          </header>
          {showDeferred && <ul className="q2-nyi-rows">
            {deferred.map((d) => (
              <Row key={d.id} d={d} kept={kept.decisions[d.id]} open={open === d.id} answering={answering}
                onToggle={() => setOpen(open === d.id ? null : d.id)} onSelect={(on) => sel(d, on)}
                change={(p, soon) => change(d.id, p, soon)} you={youOf(d.item)} go={go} busy={busy}
                onDiscuss={() => void discuss([d], d.id, `Needs You: ${d.summary}`)}
                onCopy={() => void copy([d], d.summary)} tell={tell} />
            ))}
          </ul>}
        </section>
      )}
    </li>
  )
}

/* ------------------------------------------------------- one decision row */

function Row({ d, kept, open, answering, onToggle, onSelect, change, you, go, onDiscuss, onCopy, tell, busy }: {
  d: Decision; kept: Progress | undefined; open: boolean; answering: boolean
  onToggle: () => void; onSelect: (on: boolean) => void
  change: (p: Progress | null, soon?: boolean) => void
  you: string | null; go: Go; onDiscuss: () => void; onCopy: () => void; tell: (w: string) => void; busy: boolean
}) {
  const drafted = kept && (kept.option != null || !!kept.text)
  const rec = d.recommended
  return (
    <li className="q2-nyi-row" data-decision={d.id} data-open={open || undefined} data-deferred={kept?.deferred || undefined}>
      <div className="q2-nyi-line">
        <input type="checkbox" className="q2-nyi-check" checked={!!kept?.selected} onChange={(e) => onSelect(e.target.checked)}
          aria-label={`Select: ${d.summary}`} />
        <button type="button" className="q2-nyi-summary" aria-expanded={open} onClick={onToggle}>
          <span className="q2-nyi-title">{repairText(d.summary)}</span>
          {rec && <span className="q2-nyi-rec" title={rec.because ?? undefined}>Recommended: {rec.answer}</span>}
          {drafted && <span className="q2-nyi-tag" data-tag="draft">draft</span>}
          {kept?.deferred && <span className="q2-nyi-tag" data-tag="deferred">deferred</span>}
        </button>
      </div>
      {open && <Detail d={d} kept={kept} answering={answering} change={change} you={you} go={go}
        onDiscuss={onDiscuss} onCopy={onCopy} tell={tell} busy={busy} />}
    </li>
  )
}

function Detail({ d, kept, answering, change, you, go, onDiscuss, onCopy, tell, busy }: {
  d: Decision; kept: Progress | undefined; answering: boolean
  change: (p: Progress | null, soon?: boolean) => void
  you: string | null; go: Go; onDiscuss: () => void; onCopy: () => void; tell: (w: string) => void; busy: boolean
}) {
  const opts = d.ask.options ?? []
  const p = (d.ask.presentation ?? {}) as Record<string, unknown>
  const [clarifying, setClarifying] = useState(false)
  const [question, setQuestion] = useState('')
  const [sending, setSending] = useState(false)
  const [why, setWhy] = useState<string | null>(null)
  const chosen = kept?.option ?? null
  const words = kept?.text ?? ''
  const findings = opts.some((o) => !!o.per_finding || !!o.selections)

  const send = async (pick: D.Pick, text: string) => {
    setSending(true); setWhy(null)
    /* AN ADOPTION REQUEST is decided by Adopt or Decline; asking for clarification declines it
       with the question as the reason (it stays recorded, and can be asked again) */
    if (d.adoption) {
      try {
        const adopt = pick.kind === 'option' && pick.option === 0
        if (pick.kind === 'own') throw new Error('Choose Adopt or Decline.')
        tell(await decideAdoption(d.adoption, adopt, text)); change(null); void store.loadNeedsItems().catch(() => {})
      } catch (e) { setWhy(String((e as Error)?.message ?? e)) } finally { setSending(false) }
      return
    }
    try {
      const got = await D.send(d.form, [{ ask: d.ask, pick, text }], you)
      if (got.sent.includes(d.id)) { change(null); tell('Recorded.'); void store.loadNeedsItems().catch(() => {}) }
      else setWhy(got.refused?.why ?? 'Sent; its outcome is not known yet. It will show here once the record holds it.')
    } catch (e) { setWhy(String((e as Error)?.message ?? e)) } finally { setSending(false) }
  }
  const answer = () => {
    if (d.control === 'choice' && chosen === null && !words.trim()) { setWhy('Choose one of the answers, or write your own.'); return }
    void send(chosen !== null ? { kind: 'option', option: chosen } : { kind: 'own' }, words)
  }
  const refs = [p.primary, ...((p.supporting as unknown[]) ?? [])].filter((r): r is Record<string, unknown> => !!r && typeof r === 'object')
  return (
    <div className="q2-nyi-detail">
      <p className="q2-nyi-q">{repairText(d.ask.question ?? d.summary)}</p>
      {d.ask.because && <p className="q2-nyi-why">{repairText(d.ask.because)}</p>}
      {d.recommended && (
        <p className="q2-nyi-recwhy"><strong>Recommended: {d.recommended.answer}.</strong>{d.recommended.because ? ` ${d.recommended.because}` : ''}</p>
      )}
      {d.adoption?.expects_falsifier && <p className="q2-nyi-why">Adopting this {d.adoption.kind} needs a falsifier (what would show it wrong): adopt it from its record in the Brain.</p>}
      {findings ? (
        <p className="q2-nyi-why">This decision chooses what happens to each finding: answer it on its post.{' '}
          {d.item.conversation && <button type="button" className="q2-link-quiet" onClick={() => go(d.item.conversation!, d.item.post ?? undefined, d.item.post_number ?? undefined)}>Go to the asking post</button>}</p>
      ) : answering && (
        <div className="q2-nyi-answer" role="group" aria-label="Your answer">
          {opts.length >= 2 && (
            <div className="q2-nyi-options" role="radiogroup" aria-label="Answers">
              {opts.map((o, i) => (
                <label key={i} className="q2-nyi-option" data-recommended={d.recommended?.option === i || undefined} data-chosen={chosen === i || undefined}>
                  <input type="radio" name={`ny-${d.id}`} checked={chosen === i} onChange={() => change({ option: i })} />
                  <span><span className="q2-nyi-opt-label">{optionLetter(i)}. {o.label}</span>
                    {d.recommended?.option === i && <span className="q2-nyi-tag" data-tag="recommended">recommended</span>}
                    {o.consequence && <span className="q2-nyi-opt-then">{o.consequence}</span>}</span>
                </label>
              ))}
            </div>
          )}
          <textarea className="q2-nyi-words" rows={opts.length >= 2 ? 2 : 3} value={words}
            placeholder={d.adoption ? 'Why (kept with your decision; needed to decline)' : opts.length >= 2 ? 'Anything to add (optional), or your own answer instead' : 'Your answer'}
            onChange={(e) => change({ text: e.target.value }, true)} aria-label="Your words" />
          <div className="q2-nyi-buttons">
            <button type="button" className="q2-nyi-primary" disabled={sending || busy} onClick={answer} data-answer>
              {sending ? 'Sending…' : 'Answer'}
            </button>
            {d.recommended && d.recommended.option !== null && chosen !== d.recommended.option && (
              <button type="button" className="q2-nyi-act" disabled={sending || busy} onClick={() => void send({ kind: 'option', option: d.recommended!.option! }, words)}>Approve recommended</button>
            )}
            <button type="button" className="q2-nyi-act" onClick={() => change({ deferred: !kept?.deferred })}>{kept?.deferred ? 'Bring back' : 'Defer'}</button>
            <button type="button" className="q2-nyi-act" aria-expanded={clarifying} onClick={() => setClarifying(!clarifying)}>Ask for clarification</button>
            <button type="button" className="q2-nyi-act" onClick={onDiscuss}>Discuss with an agent</button>
            <button type="button" className="q2-link-quiet" onClick={onCopy}>Copy</button>
          </div>
          {clarifying && (
            <div className="q2-nyi-clarify">
              <textarea rows={2} value={question} onChange={(e) => setQuestion(e.target.value)} placeholder="What needs to be clearer?" aria-label="What needs to be clearer" />
              <p className="q2-nyi-note-small">{d.adoption
                ? 'This declines the request for now with your question as the reason; the record stays, and it can be asked again more clearly.'
                : 'This closes the question unanswered and gives your question to whoever asked it, who asks again more clearly.'}</p>
              <button type="button" className="q2-nyi-act" disabled={sending || !question.trim()}
                onClick={() => void send({ kind: 'withdraw' }, `Clarification needed: ${question.trim()}`)}>Send for clarification</button>
            </div>
          )}
          {why && <p className="q2-nyi-said" role="alert">{why}</p>}
        </div>
      )}
      <details className="q2-nyi-more">
        <summary>Details</summary>
        <dl>
          {typeof p.scope === 'string' && <><dt>What it decides</dt><dd>{repairText(p.scope)}</dd></>}
          {typeof p.applies_when === 'string' && <><dt>Applies when</dt><dd>{repairText(p.applies_when)}</dd></>}
          {Array.isArray(p.steps) && <><dt>Steps</dt><dd><ol>{(p.steps as string[]).map((s, i) => <li key={i}>{s}</li>)}</ol></dd></>}
          {refs.length > 0 && <><dt>Evidence</dt><dd><ul>{refs.map((r, i) => <li key={i}>{String(r.label ?? '')} <code>{String(r.id ?? r.sha ?? r.url ?? '')}</code></li>)}</ul></dd></>}
          <dt>Asked</dt>
          <dd>{[d.item.asked_by_name ? d.item.asked_by_name.replace(/^@?/, '@') : null, d.item.conversation_name ? `in “${d.item.conversation_name}”` : null,
            d.item.post_number != null ? `#${d.item.post_number}` : null, d.item.at ? new Date(d.item.at * 1000).toLocaleString() : null].filter(Boolean).join(' · ')}
            {d.item.conversation && <> · <button type="button" className="q2-link-quiet" onClick={() => go(d.item.conversation!, d.item.post ?? undefined, d.item.post_number ?? undefined)}>Go to the asking post</button></>}</dd>
          <dt>Decision</dt><dd><code>{d.id}</code></dd>
        </dl>
      </details>
    </div>
  )
}

/* ------------------------------------------- review recommended answers */

/** What the owner selected starts ticked; nothing else is approved unless ticked here. */
function Review({ ds, initial, busy, onApprove, onClose }: { ds: Decision[]; initial: string[]; busy: boolean; onApprove: (ds: Decision[]) => void; onClose: () => void }) {
  const [ticked, setTicked] = useState<Set<string>>(() => new Set(initial))
  const chosen = ds.filter((d) => ticked.has(d.id))
  const flip = (id: string) => setTicked((t) => { const n = new Set(t); if (n.has(id)) n.delete(id); else n.add(id); return n })
  return (
    <div className="q2-nyi-review" data-review>
      <p className="q2-nyi-review-head">Tick the recommendations to approve. Each is recorded as your answer to that one decision.</p>
      <ul>
        {ds.map((d) => (
          <li key={d.id}>
            <label className="q2-nyi-review-row">
              <input type="checkbox" checked={ticked.has(d.id)} onChange={() => flip(d.id)} />
              <span><span className="q2-nyi-title">{repairText(d.summary)}</span>
                <span className="q2-nyi-rec">{d.recommended!.answer}</span>
                {d.recommended!.because && <span className="q2-nyi-opt-then">{d.recommended!.because}</span>}</span>
            </label>
          </li>
        ))}
      </ul>
      <div className="q2-nyi-buttons">
        <button type="button" className="q2-nyi-primary" disabled={busy || !chosen.length} onClick={() => onApprove(chosen)} data-approve-selected>
          Approve {chosen.length || ''} selected
        </button>
        <button type="button" className="q2-link-quiet" onClick={() => setTicked(new Set(ds.map((d) => d.id)))}>Tick all</button>
        <button type="button" className="q2-link-quiet" onClick={onClose}>Close</button>
      </div>
    </div>
  )
}
