/* A DECISION NAMED BY ITS ID, READ AS ITS QUESTION (C4, D-intervention 2026-11-28).
 *
 * Agents write "answer `opr-8888f56bbfd0`" and "the go-live decisions …
 * including opr-07ff86b2cd56", and the owner saw a chip that said "operational
 * record". Where an `opr-` id in words is an ask expecting a decision, the
 * question it asks is drawn beside it. It is read from the decisions read the
 * page already uses (`GET /fluid/api/decisions?ids=`, `mentis.web.decisions_read`),
 * in batches, once per id per page; an id that is not a decision, or whose
 * question the read does not carry, gets nothing added -- never a guess.
 *
 * Presentation only: nothing is recorded and nothing is answered from here. */
import { useEffect, useSyncExternalStore } from 'react'
import { fluidFetch } from './fluid/http'

const API = '/fluid/api/decisions?ids='
/** At most this many ids per read (the server takes 64). */
export const BATCH = 24
/** How long ids are gathered before one read is made for all of them. */
const GATHER_MS = 30

/** What the decisions read answers, as much of it as this reads. */
export interface DecisionsAnswer {
  expectations?: { id?: unknown; expects?: unknown; question?: unknown }[] | null
}

/** THE QUESTION THIS EXACT ID ASKS, where the read says it is a decision and
 *  carries its words; null otherwise. Matched by that id and nothing else. */
export function questionOf(got: DecisionsAnswer | null | undefined, id: string): string | null {
  const e = (got?.expectations ?? []).find((x) => x && x.id === id)
  if (!e || e.expects !== 'decision' || typeof e.question !== 'string') return null
  const q = e.question.replace(/\s+/g, ' ').trim()
  return q || null
}

/** The question as drawn beside its id: whole, or cut at a word. */
export function besideWords(question: string, max = 160): string {
  if (question.length <= max) return `“${question}”`
  const cut = question.slice(0, max)
  const at = cut.lastIndexOf(' ')
  return `“${(at > max / 2 ? cut.slice(0, at) : cut).trimEnd()}…”`
}

/* ------------------------------------------------------------------ store */

const known = new Map<string, string | null>()
const asked = new Set<string>()
const subs = new Set<() => void>()
let waiting: string[] = []
let timer: ReturnType<typeof setTimeout> | null = null
let version = 0

function flush() {
  timer = null
  const ids = waiting
  waiting = []
  for (let i = 0; i < ids.length; i += BATCH) {
    const chunk = ids.slice(i, i + BATCH)
    void fluidFetch(API + encodeURIComponent(chunk.join(',')), { headers: { 'X-Mentis-Client': '1' } })
      .then(async (r) => (r.ok ? ((await r.json().catch(() => null)) as DecisionsAnswer | null) : null))
      .catch(() => null)
      .then((got) => {
        for (const id of chunk) known.set(id, got ? questionOf(got, id) : null)
        version++
        subs.forEach((f) => f())
      })
  }
}

function want(id: string) {
  if (asked.has(id)) return
  asked.add(id)
  waiting.push(id)
  if (!timer) timer = setTimeout(flush, GATHER_MS)
}

/** The question this `opr-` id asks, once read; null until then and for
 *  anything that is not a decision. */
export function useDecisionQuestion(id: string | null | undefined): string | null {
  const isOpr = !!id && id.startsWith('opr-')
  useSyncExternalStore((f) => { subs.add(f); return () => { subs.delete(f) } }, () => version, () => version)
  useEffect(() => { if (isOpr) want(id!) }, [id, isOpr])
  return isOpr ? known.get(id!) ?? null : null
}
