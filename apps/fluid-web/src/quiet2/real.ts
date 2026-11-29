/* REAL CONTENT, READ FROM THE BRAIN SERVING THIS PAGE.
 *
 * ONE STORE OF POSTS (round 2). A post or a reply is held once, by its id,
 * whichever presentation asked for it: the conversation's flow, a thread
 * expanded under its post, a thread entered in the reading column, or a
 * working surface. Each presentation reads the same entry; none copies it.
 * Replies are not a separate model: a reply is a post that answers another
 * (`replyTo`), and a thread is a post and the posts under it.
 *
 * Read only, except through Mentis's own posting and editing commands
 * (Fluid's `Composer`, `editPost`), which re-read what they changed.
 *
 * The adaptation is deliberately plain: a post's words are one Markdown
 * block, its pictures follow (two or more break out as a gallery), its other
 * files are its attachments, and a long post is drawn as an article. Its
 * anchors (annotations) are not part of the adaptation: the margin layer
 * (annotate/Margin.tsx) reads them live and places each one by alignment
 * against `sourceOfPost`, the post's stored words as its body draws them. */
import { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { CLIENT_HEADERS, type Conversation, type Part, type Turn } from '../api'
import { formatSize, itemOf, returnedItemOf } from '../quiet/media/view'
import { hearPulse, type Moved, type Where } from '../fluid/identity/activity'
import { sourceOf, type Source } from '../fluid/conversation/annotated'
import { blocksOf, placedRef } from '../blocks'
import { POSTS, type Block, type Id, type Post } from './sample'
import { repairText } from './text'
import { factsOf, seedStatus } from './status/status'

/* -- the store ------------------------------------------------------------ */

const posts = new Map<Id, Post>()
let version = 0
const heard = new Set<() => void>()
const changed = () => { version++; heard.forEach((fn) => fn()) }

export function putPosts(ps: Post[]) { for (const p of ps) posts.set(p.id, p); changed() }
export const postOf = (id: Id) => posts.get(id)
/** Every post held from one conversation (latest.ts weighs them). */
export const heldIn = (conversation: Id): Post[] => [...posts.values()].filter((p) => p.real && p.conversation === conversation)
/** Re-renders the caller whenever any post is added or changed. */
const subscribe = (fn: () => void) => { heard.add(fn); return () => { heard.delete(fn) } }
const snapshot = () => version
/* The third argument is the same snapshot: this store is the page's own and
   has no separate server state, and without it a view that reads posts cannot
   be rendered outside a browser at all (React requires a server snapshot). */
export const usePosts = () => useSyncExternalStore(subscribe, snapshot, snapshot)

/* The sample is held the same way, so its replies are threads like any. */
putPosts(POSTS)

const order = (a: Post, b: Post) => (a.number ?? 0) - (b.number ?? 0)

/** The posts that answer `id` directly, oldest first, as far as they are held. */
export function childrenOf(id: Id): Post[] {
  const p = posts.get(id)
  if (p?.replyIds) return p.replyIds.map((r) => posts.get(r)).filter((x): x is Post => !!x).sort(order)
  return [...posts.values()].filter((x) => x.replyTo === id)
}

/** How many posts are under `id`, whole: the record's count where it says,
 *  else those held. */
export function threadSize(id: Id): number {
  const p = posts.get(id)
  if (p?.threadCount !== undefined) return p.threadCount
  const walk = (x: Id): number => childrenOf(x).reduce((n, c) => n + 1 + walk(c.id), 0)
  return walk(id)
}

/* -- reading -------------------------------------------------------------- */

const ARTICLE_AT = 1200
const REFERENCE_PARTS = new Set(['topic', 'turn', 'conversation', 'acquired', 'object'])

const when = (at: number) => {
  const d = new Date(at * 1000)
  const today = new Date()
  const time = d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })
  return d.toDateString() === today.toDateString() ? `Today, ${time}` : `${d.toLocaleDateString([], { month: 'short', day: 'numeric' })}, ${time}`
}

/* -- the words a post's body draws, as a place in the stored text ----------
   An anchor's passage is an offset into one stored text part. The body draws
   the parts joined (text and inline references, as `raw` below), Markdown
   rendered, mis-decoded runs repaired and an opening heading lifted out as
   the title. Fluid's alignment (`surfaces/passage.ts`) walks the rendered
   words against a source string, so it is given the joined parts
   (`sourceOf`, with each text part's span) with what the body does not draw
   blanked to spaces, character for character: every offset stays the stored
   text's, and a blank is markup to the walk.
     - a repaired run: its repaired character, then spaces for the rest;
     - the lifted heading: all spaces.
   The margin (annotate/Margin.tsx) places marks with it; a selection is said
   as a passage with it (`passageOf(range, body, sourceOfPost(id))`). */
const sources = new Map<Id, Source>()

/** The post's stored words as its `.q2-body` draws them, for `drawnRange`
 *  and `passageOf`; null for a post not read from a Brain. */
export const sourceOfPost = (id: Id): Source | null => sources.get(id) ?? null

/** Each run of non-ASCII characters repaired in place, padded to its length. */
const repairInPlace = (s: string) => s.replace(/[^\u0000-\u007f]+/g, (run) => { // eslint-disable-line no-control-regex
  const fixed = repairText(run)
  return fixed.length < run.length ? fixed + ' '.repeat(run.length - fixed.length) : run
})

/* -- two recorded blocks that met with no character between them ------------
   WHAT THE OWNER READ (`ent-bce57ba67f38`). A Turn's text parts are separate
   recorded blocks, and they were joined with nothing at all, so where one
   block ended a sentence and the next began another the two fused into a
   sentence nobody wrote: "...the exact retained sources.The collection
   combines...".

   WHAT IS JOINED, AND WHAT IS NOT. The stored characters are still joined as
   they stand for EDITING (`text: raw`, which the edit box compares against and
   saves) and for placing anchors (`sourceOf`, which owns the offsets). This is
   the DRAWN text alone, and it gains a paragraph break in exactly one place:
   between two TEXT parts where the earlier ends a sentence and the later opens
   one. A part that continues mid-sentence, and an inline reference inside a
   sentence, are joined character to character as before -- a separator there
   would break the sentence the author wrote. */
const ENDS_A_SENTENCE = /[.!?]["'”’)\]]*$/
const OPENS_A_SENTENCE = /^["'“([]*(?:[\p{Lu}\p{N}]|[#>|]|[-*+]\s)/u

function drawnJoin(kept: Part[]): string {
  let out = ''
  let after = false      // the part just taken was a text part
  for (const p of kept) {
    const s = p.text ?? ''
    const isText = p.type === 'text'
    if (out && isText && after && ENDS_A_SENTENCE.test(out) && OPENS_A_SENTENCE.test(s)) out += '\n\n'
    out += s
    after = isText
  }
  return out
}

function bodySource(t: Turn, lifted: boolean): Source {
  const src = sourceOf({ parts: t.parts } as never)
  /* the body draws the text as written (renderable fences too), not the
     blanked form Fluid's card draws */
  let drawn = repairInPlace(src.text)
  if (lifted) {
    const lead = drawn.length - drawn.trimStart().length
    const m = /^#{1,2} +(.+)\n/.exec(drawn.slice(lead) + '\n')
    if (m) {
      const end = Math.min(drawn.length, lead + m[0].length)
      drawn = drawn.slice(0, lead) + ' '.repeat(end - lead) + drawn.slice(end)
    }
  }
  return { ...src, drawn }
}

/** A Turn, as Quiet draws a post. */
export function adapt(t: Turn, conversation: Id, topicName: (id: Id) => string | undefined): Post {
  /* WHAT THE AUTHOR TYPED, as the server's edit box reads it (versions.py
     `flow_text`): text parts and the characters of inline references, in
     order, joined as they stand. Kept as written for editing; the repair of
     mis-decoded characters, and the paragraph break between two blocks that
     would otherwise fuse (`drawnJoin`), are applied only to what is drawn. */
  /* A READ THAT IS MISSING AN OPTIONAL LIST IS STILL A READ. The server's own
     Turn view always carries `parts` and `topics`, but drawing a post is now
     done in more than one place (the reading column, a surface, a Magnet's
     card), and a thin or partial read must leave the post empty rather than
     throw -- a throw here takes down whatever the post is drawn inside. */
  const parts = Array.isArray(t.parts) ? t.parts : []
  const kept = parts.filter((p) => p.type === 'text' || REFERENCE_PARTS.has(p.type))
  const raw = kept.map((p) => p.text ?? '').join('')
  const text = repairText(drawnJoin(kept)).trim()
  const items = parts.filter((p) => p.type !== 'text').map((p) => itemOf(p)).filter((x) => x !== null)
  /* a post that opens with a heading has its title already */
  const head = /^#{1,2} +(.+)\n/.exec(text + '\n')
  const body = head ? text.slice(head[0].length).trim() : text
  /* AN ARTIFACT A RUN RETURNED (return_artifact), NOT WRITTEN INTO THE TURN
     as a part -- `returned_with`, read off the act that recorded the reply
     (mentis/web `__init__.py`), drawn in the same picture strip or file
     list a person's own attachments get. One already placed inline, on its
     own line as `![alt](adm-…)` or the bare id (blocks.ts `placedRef`), is
     not drawn twice: it already has its figure in the body. */
  const placedInline = new Set(
    blocksOf(body).flatMap((b) => (b.kind === 'para' ? [placedRef(b.text)?.id] : [])).filter((x): x is string => !!x))
  const returned = (t.returned_with ?? [])
    .map(returnedItemOf).filter((x): x is NonNullable<typeof x> => x !== null && !placedInline.has(x.ref))
  const allItems = [...items, ...returned]
  const pictures = allItems.filter((i) => i.kind === 'image').map((i) => ({ src: i.url, alt: i.alt, caption: i.name, item: i }))
  const files = allItems.filter((i) => i.kind !== 'image')
  const blocks: Block[] = []
  if (body) blocks.push({ kind: 'text', md: body })
  /* the words as the body draws them, for placing passages in them */
  sources.set(t.id, bodySource({ ...t, parts }, !!head))
  /* A LIGHT VIEW (the conversation window, M5) carries neither list: it says
     nothing about who was addressed, so what the status reader holds stands
     until the secondary read (`wantSecondary`) brings them */
  if (hasSecondary(t)) seedStatus(t.id, factsOf(t))
  if (pictures.length === 1) blocks.push({ kind: 'figure', image: pictures[0] })
  else if (pictures.length > 1) blocks.push({ kind: 'wide', images: pictures })
  return {
    id: t.id,
    agentWork: t.agent_work,
    /* an agent's post is written by a run (`<runtime>/<run>`); a person's is
       not, even when the request it answered named a runtime */
    by: { id: t.author, name: t.author_alias, agent: !!t.written_by && t.written_by.includes('/') },
    at: when(t.at),
    atTime: t.at,
    weight: text.length > ARTICLE_AT ? 'article' : 'brief',
    title: head?.[1],
    topics: (Array.isArray(t.topics) ? t.topics : []).map(topicName).filter((n): n is string => !!n),
    blocks,
    attachments: files.map((f) => ({ name: f.name, type: f.mediaType.split('/').pop()?.toUpperCase() || 'File', size: formatSize(f.size) ?? '', url: f.url, item: f })),
    filePartAlts: parts.filter((p) => p.type === 'file' && typeof p.alt === 'string').map((p) => p.alt!),
    replyTo: t.answering ?? undefined,
    replyNumber: t.answering_number ?? undefined,
    anchor: (parts.find((p) => p.type === 'anchor') as { ref?: string } | undefined)?.ref,
    /* who it addressed and what it asked, as read (status/status.ts
       composes its status from them, and reads them again as they move) */
    status: factsOf(t),
    number: t.number,
    conversation,
    replyIds: t.replies,
    root: t.root,
    threadCount: t.thread_replies,
    text: raw,
    real: true,
  }
}

/** Participants' names as the Brain gives them, from every conversation read. */
const names = new Map<Id, string>()
/** Topics' names by id, from every conversation read. */
const topicNames = new Map<Id, string>()

/** A participant's name as the Brain gives it (with its @), where read. */
export const nameOf = (id: Id): string | null => {
  const n = names.get(id)
  return n ? (n.startsWith('@') ? n : '@' + n) : null
}

const read = (url: string) => fetch(url, { headers: CLIENT_HEADERS })
  .then((r) => r.ok ? r.json() : Promise.reject(new Error(`${r.status} ${r.statusText}`)))
  /* a read the server refuses by name answers 200 with its reason: an error here */
  .then((j: unknown) => j && typeof j === 'object' && typeof (j as { error?: unknown }).error === 'string' ? Promise.reject(new Error((j as { error: string }).error)) : j)

/** The thread a post belongs to: the server names a reply's root when asked
 *  for the reply's thread. */
export async function threadRootOf(conversation: Id, post: Id): Promise<Id> {
  /* the window's light view names its root: one Turn read, not its thread */
  if (windowed.has(conversation)) {
    const got = await read(`${convPath(conversation)}?window=ids&ids=${encodeURIComponent(post)}&batch=0`).catch(() => null)
    if (isWindowAnswer(got)) {
      const v = (got.turns ?? []).find((t) => t?.id === post)
      if (v) { holdLight([v], conversation); return v.root ?? post }
    }
  }
  const r = await fetch(`/api/conversations/${encodeURIComponent(conversation)}/thread/${encodeURIComponent(post)}`, { headers: CLIENT_HEADERS })
  if (!r.ok) throw new Error(`${r.status} ${r.statusText}`)
  const j = await r.json().catch(() => null) as { root?: string; turn?: unknown; error?: string } | null
  /* a reply: the server names its root; a root: its own thread is answered */
  if (j?.root) return j.root
  if (j?.turn) return post
  throw new Error(j?.error ?? 'the thread could not be read')
}

interface FlowPart {
  name: string; total: number; top: Id[]; all: Id[]; topics: { id: Id; key: string; name: string; count: number }[]; participants: Conversation['participants']
  /** how many units (threads, or a topic's posts) the read stands in */
  units: number | null
  /** threads older than this batch, and where it begins (its first post's number) */
  older: number; first: number | null
  /** read through the conversation window (M5): `older` counts posts, and
   *  each post's secondary facts are read after it is drawn */
  windowed: boolean
}

/* -- THE CONVERSATION WINDOW (M5, docs/rust/M5-conversation-window.md) -----
   A conversation opens from a bounded window: its latest WINDOW drawn
   top-level posts with the first REPLIES of each one's replies, nothing
   older. The answer is light -- each post's words, author, place in its
   thread -- and everything else a post shows (who it addressed, what it
   asks, its anchors, what its run returned, ...) is SECONDARY, read for the
   posts drawn through `/api/turns?ids=` once they are on the page
   (`wantSecondary`), so nothing secondary stands between the reader and the
   posts.

   EVERY WINDOW READ ALSO SAYS ITS LEGACY BATCH. Where the server's Rust front
   declines, the request is forwarded unchanged to Python, which ignores
   `window` and answers its legacy batch read; `batch=` keeps that answer
   exactly the one this page asked for before (and `batch=0` keeps a thread
   or ids read that was declined as small as Python's read can be). An
   answer with no `window` key is read as before (`flowOf`). */
export const WINDOW = 20
export const REPLIES = 20
/** a thread or ids page after the first: the most one read gives */
const PAGE_MOST = 64

export interface WindowMeta {
  mode: 'recent' | 'before' | 'around' | 'after' | 'thread' | 'ids'
  size?: number; replies?: number
  first: number | null; last: number | null
  older: number; newer: number; turns_total: number
  /** thread mode: descendants after this page */
  more?: number
  /** a topic in force: the window pages by its posts (`older`/`newer` count them) */
  topic?: Id; unit?: 'turn'; units_total?: number
}
/** A folded root inside the window's span: never a view. */
export interface FoldedStub {
  id: Id; number: number; at: number; author: Id; author_alias: string
  agent_work: Turn['agent_work']; thread_replies: number
}
/** A root's reply page: its descendants shown (in thread order) and after them. */
export interface ReplyPage { shown: number; more: number }
export type LightView = Turn & { reply_page?: ReplyPage }
export interface WindowAnswer {
  id: Id; name: string; about?: string
  participants: Conversation['participants']; topics: Conversation['topics']
  window: WindowMeta
  turns: LightView[]
  folded?: FoldedStub[]
  pending?: Id[]
}

export const isWindowAnswer = (j: unknown): j is WindowAnswer =>
  !!j && typeof j === 'object' && !!(j as { window?: unknown }).window && typeof (j as { window?: unknown }).window === 'object'

const convPath = (c: Id) => `/api/conversations/${encodeURIComponent(c)}`

/** Conversations whose last flow read was answered by the window. */
const windowed = new Set<Id>()
/** WHETHER `conversation` is read through the window (its last flow read was). */
export const isWindowed = (conversation: Id | null | undefined): boolean => !!conversation && windowed.has(conversation)

/** The last light view of each post, and the secondary keys read for it. */
const lightViews = new Map<Id, LightView>()
const secondaryOf = new Map<Id, Partial<Turn>>()
/** the revision each post's secondary read was made at, so an edit reads again */
const secondaryAt = new Map<Id, string>()

/** WHAT THE WINDOW LEAVES OUT AND A POST DRAWS: who it addressed and what it
 *  asks (its status, status/status.ts) and what its run returned (`adapt`).
 *  Nothing else of a whole Turn view is drawn from a light post, so nothing
 *  else is read for one: the secondary read (`?window=secondary`) answers
 *  exactly these keys, and so does Python's `/api/turns?ids=&fields=`. */
export const SECONDARY_KEYS = ['addressees', 'expectations', 'returned_with'] as const

const hasSecondary = (t: unknown): boolean => {
  const x = t as { addressees?: unknown; expectations?: unknown }
  return Array.isArray(x.addressees) || Array.isArray(x.expectations)
}

const revisionKey = (t: Turn): string => JSON.stringify(t.revision ?? null)

const topicOf = (id: Id) => topicNames.get(id)

/** A light view as Quiet draws it: what the secondary read said of it
 *  already, laid over it. */
function adaptLight(v: LightView, conversation: Id): Post {
  lightViews.set(v.id, v)
  const s = secondaryOf.get(v.id)
  return adapt((s ? { ...v, ...s } : v) as Turn, conversation, topicOf)
}

/* THE REPLIES OF A ROOT AS FAR AS THEY ARE PAGED: `shown` of its
   descendants (thread order) are held, `more` follow. Never fewer than were
   paged: a newer window that carries the first page again leaves the pages
   read after it standing, and the count after them stays exact
   (`thread_replies` is the whole thread). */
const replyPages = new Map<Id, ReplyPage>()
export const replyPageOf = (root: Id): ReplyPage | undefined => replyPages.get(root)
function setReplyPage(root: Id, reached: number, moreAfterReached: number) {
  const had = replyPages.get(root)
  const shown = Math.max(had?.shown ?? 0, reached)
  replyPages.set(root, { shown, more: Math.max(0, moreAfterReached - (shown - reached)) })
}

/** PUTS WHAT A WINDOW READ: a stub never takes the place of a post held whole. */
function putRead(ps: Post[]) {
  putPosts(ps.filter((p) => !(p.stub && posts.get(p.id) && !posts.get(p.id)!.stub)).map((p) => {
    /* the flow's read knows the topics' names; keep them where it had them */
    const had = posts.get(p.id)
    return had?.topics?.length && !p.topics?.length ? { ...p, topics: had.topics } : p
  }))
}

/** Light views read some other way than a flow (one Turn, a thread page). */
function holdLight(vs: LightView[], conversation: Id) {
  putRead(vs.filter(Boolean).map((v) => adaptLight(v, conversation)))
}

function stubPost(s: FoldedStub, conversation: Id): Post {
  return {
    id: s.id, agentWork: s.agent_work ?? null,
    by: { id: s.author, name: s.author_alias, agent: false },
    at: when(s.at), atTime: s.at, weight: 'brief', blocks: [],
    number: s.number, conversation, root: s.id, threadCount: s.thread_replies,
    real: true, stub: true,
  }
}

/** FULL TURN VIEWS of `ids` (`/api/turns?ids=`, at most 64 a read), in the
 *  order asked as far as they are read; with `fields`, only those keys of
 *  each (beside its `id`), where the server has that form. */
async function readFull(ids: Id[], low = false, fields?: readonly string[]): Promise<Turn[]> {
  const out: Turn[] = []
  for (let i = 0; i < ids.length; i += PAGE_MOST) {
    const chunk = ids.slice(i, i + PAGE_MOST)
    const r = await fetch('/api/turns?ids=' + chunk.map(encodeURIComponent).join(',') + (fields ? '&fields=' + fields.join(',') : ''),
      { headers: CLIENT_HEADERS, ...(low ? { priority: 'low' as const } : {}) })
    if (!r.ok) throw new Error(`${r.status} ${r.statusText}`)
    const body = await r.json() as { turns?: { id: Id; turn?: Turn | null }[] }
    for (const row of body.turns ?? []) if (row?.turn) out.push(row.turn)
  }
  return out
}

/** A post the window could not view exactly (`pending`), read whole: placed
 *  under the post it answers where that is held. */
function adaptPending(t: Turn, conversation: Id): Post {
  const parent = t.answering ? posts.get(t.answering) : undefined
  const root = t.root ?? (t.answering ? (parent?.root ?? (parent ? t.answering : undefined)) : t.id)
  return adapt({ ...t, root } as Turn, conversation, topicOf)
}

/** A WINDOW ANSWER, held: its light views, its folded stubs and its pending
 *  posts (read whole), and the flow it stands for. */
export async function flowOfWindow(w: WindowAnswer, conversation: Id, readPending: (ids: Id[]) => Promise<Turn[]> = readFull): Promise<FlowPart> {
  windowed.add(conversation)
  for (const p of w.participants ?? []) names.set(p.participant, p.alias)
  for (const x of w.topics ?? []) topicNames.set(x.id, x.name)
  const views = (w.turns ?? []).filter(Boolean)
  const adapted = views.map((v) => adaptLight(v, conversation))
  putRead(adapted)
  const pending = w.pending?.length ? (await readPending(w.pending).catch(() => [] as Turn[])).map((t) => adaptPending(t, conversation)) : []
  const stubs = (w.folded ?? []).filter(Boolean).map((s) => stubPost(s, conversation))
  putRead([...pending, ...stubs])
  for (const v of views) if (v.reply_page) setReplyPage(v.id, v.reply_page.shown, v.reply_page.more)
  const held = new Set([...adapted, ...pending].map((p) => p.id))
  const isTop = (p: Post) => !p.replyTo || !(p.root && p.root !== p.id && held.has(p.root))
  const tops = [...adapted, ...pending].filter(isTop).map((p) => p.id)
  const byNumber = (a: Id, b: Id) => (posts.get(a)?.number ?? 0) - (posts.get(b)?.number ?? 0)
  const top = [...new Set([...tops, ...stubs.map((s) => s.id)])].sort(byNumber)
  return {
    name: repairText(w.name), total: w.window.turns_total, top, all: [...adapted, ...pending, ...stubs].map((p) => p.id),
    topics: (w.topics ?? []).map((x) => ({ id: x.id, key: x.name, name: x.name, count: x.turns })),
    participants: w.participants ?? [],
    units: w.window.units_total ?? null,
    older: w.window.older ?? 0,
    first: w.window.first ?? null,
    windowed: true,
  }
}

/** A topic in force, as a read's last parameter: the window pages by the
 *  topic's own posts, flat (nothing under them is paged with them), and the
 *  legacy batch it falls back to is the topic's, as before. */
const topicQuery = (topic?: Id) => (topic ? `&topic=${encodeURIComponent(topic)}` : '')
const repliesFor = (topic?: Id) => (topic ? 0 : REPLIES)

/** The flow of a conversation: its latest threads (or those around one
 *  number), or with a topic in force its latest posts of that topic, each
 *  post held in the store. Read through the window, and as the legacy batch
 *  where the server answers that instead. */
export async function readFlow(conversation: Id, around?: number, topic?: Id): Promise<FlowPart> {
  const j = await read(`${convPath(conversation)}?window=${around ? 6 : WINDOW}&replies=${repliesFor(topic)}&batch=${around ? 6 : 30}${around ? `&around=${around}` : ''}${topicQuery(topic)}`)
  return answerOf(j, conversation)
}

/** The batch before post number `before`: older threads (or topic posts) of the same flow. */
export async function readEarlier(conversation: Id, before: number, topic?: Id): Promise<FlowPart> {
  const j = await read(`${convPath(conversation)}?window=${WINDOW}&replies=${repliesFor(topic)}&batch=30&before=${before}${topicQuery(topic)}`)
  return answerOf(j, conversation)
}

/** Either shape of answer, as the flow it stands for. */
export function answerOf(j: unknown, conversation: Id, readPending?: (ids: Id[]) => Promise<Turn[]>): Promise<FlowPart> {
  if (isWindowAnswer(j)) return flowOfWindow(j, conversation, readPending)
  windowed.delete(conversation)
  return Promise.resolve(flowOf(j as Conversation, conversation))
}

export function flowOf(c: Conversation, conversation: Id): FlowPart {
  for (const p of c.participants ?? []) names.set(p.participant, p.alias)
  for (const x of c.topics ?? []) topicNames.set(x.id, x.name)
  const adapted = (c.turns ?? []).filter(Boolean).map((t) => adapt(t, conversation, (id) => topicNames.get(id)))
  putPosts(adapted)
  const held = new Set(adapted.map((p) => p.id))
  /* a reply whose thread is in the flow belongs under it, not beside it */
  const top = (c.turns ?? []).filter(Boolean).filter((t) => !t.answering || !(t.root && t.root !== t.id && held.has(t.root))).map((t) => t.id)
  return {
    name: repairText(c.name), total: c.turns_total, top, all: adapted.map((p) => p.id),
    topics: (c.topics ?? []).map((x) => ({ id: x.id, key: x.name, name: x.name, count: x.turns })),
    participants: c.participants ?? [],
    units: c.batch?.units_total ?? null,
    older: c.batch?.older ?? 0,
    first: c.batch?.first ?? null,
    windowed: false,
  }
}

/* -- SECONDARY, AFTER THE POSTS ARE DRAWN ---------------------------------
   Each post drawn from a light view is read for its SECONDARY_KEYS once
   (again only when it is edited), at most 64 a read, one read at a time, at
   low priority, and what it adds is laid over the post held: the post object
   is replaced in the store, its element and everything around it (the
   scroll, a draft) is React's to keep, and nothing is read again on that
   account. A failed read leaves the light post standing; it is asked again
   when it is next drawn.

   READ WHERE THE RECORD IS (M5, docs/rust/M5-conversation-window.md):
   `?window=secondary&ids=` on the post's conversation answers those keys in
   Rust for the posts it can answer exactly, and names the rest `pending`.
   The rest -- pending, left out, or all of them where the front forwards the
   read (Python answers `fields=name`, which has no `secondary`) -- are read
   from `/api/turns?ids=&fields=`, which a server without that form answers
   with whole views, from which the same keys are taken. */
const secondaryWanted = new Set<Id>()
let secondaryTimer = 0
let secondaryReading = false

/** Asks the secondary read for those of `ids` drawn from a light view and
 *  not yet read at their revision. */
export function wantSecondary(ids: Id[]) {
  for (const id of ids) {
    const v = lightViews.get(id)
    if (!v || secondaryAt.get(id) === revisionKey(v)) continue
    secondaryWanted.add(id)
  }
  if (secondaryWanted.size && !secondaryTimer && !secondaryReading) secondaryTimer = setTimeout(flushSecondary, 60) as unknown as number
}

/** What a secondary answer (or a whole Turn view) adds to the light view held. */
export function mergeSecondary(full: Turn): Post | null {
  const v = lightViews.get(full.id)
  const p = posts.get(full.id)
  if (!v || !p?.conversation) return null
  const s: Partial<Turn> = {}
  for (const k of SECONDARY_KEYS) if (k in full) (s as Record<string, unknown>)[k] = (full as unknown as Record<string, unknown>)[k]
  secondaryOf.set(full.id, s)
  secondaryAt.set(full.id, revisionKey(v))
  const next = adapt({ ...v, ...s } as Turn, p.conversation, topicOf)
  return p.topics?.length && !next.topics?.length ? { ...next, topics: p.topics } : next
}

/** `?window=secondary`'s answer: a row of SECONDARY_KEYS per post it answers. */
interface SecondaryAnswer { id: Id; secondary: (Partial<Turn> & { id: Id })[]; pending?: Id[] }
const isSecondaryAnswer = (j: unknown): j is SecondaryAnswer =>
  !!j && typeof j === 'object' && Array.isArray((j as { secondary?: unknown }).secondary)

/** THE SECONDARY KEYS OF `ids` (at most 64, one conversation's): from the
 *  conversation's secondary read where it answers, the rest from Python's
 *  Turn read of just those keys. In no particular order. */
export async function readSecondary(conversation: Id, ids: Id[]): Promise<Turn[]> {
  const got = await fetch(`${convPath(conversation)}?window=secondary&ids=${ids.map(encodeURIComponent).join(',')}&fields=name`,
    { headers: CLIENT_HEADERS, priority: 'low' as const })
    .then((r) => r.ok ? r.json() : null).catch(() => null) as unknown
  const out: Turn[] = []
  const answered = new Set<Id>()
  if (isSecondaryAnswer(got)) {
    for (const row of got.secondary) {
      if (!row || typeof row.id !== 'string' || !ids.includes(row.id)) continue
      answered.add(row.id)
      out.push(row as Turn)
    }
  }
  const rest = ids.filter((id) => !answered.has(id))
  if (rest.length) out.push(...await readFull(rest, true, SECONDARY_KEYS))
  return out
}

async function flushSecondary() {
  secondaryTimer = 0
  if (secondaryReading) return
  /* one conversation's posts a read: the read is that conversation's */
  const first = [...secondaryWanted][0]
  const conversation = first ? posts.get(first)?.conversation : undefined
  const batch = [...secondaryWanted].filter((id) => posts.get(id)?.conversation === conversation).slice(0, PAGE_MOST)
  batch.forEach((id) => secondaryWanted.delete(id))
  if (!batch.length) return
  secondaryReading = true
  try {
    const got = conversation ? await readSecondary(conversation, batch) : await readFull(batch, true, SECONDARY_KEYS)
    const merged = got.map(mergeSecondary).filter((p): p is Post => !!p)
    if (merged.length) putPosts(merged)
  } catch { /* the light posts stand; drawn again, they are asked again */ } finally {
    secondaryReading = false
    if (secondaryWanted.size) secondaryTimer = setTimeout(flushSecondary, 60) as unknown as number
  }
}

/* -- FOLDED ROOTS, SHOWN ------------------------------------------------- */
const stubsReading = new Set<Id>()

/** THE VIEWS OF FOLDED ROOTS the reader asked to see (`window=ids`, at most
 *  64 a read); where the server answers no window, their whole views. */
export async function readStubs(conversation: Id, ids: Id[]): Promise<void> {
  const want = ids.filter((id) => posts.get(id)?.stub && !stubsReading.has(id))
  if (!want.length) return
  want.forEach((id) => stubsReading.add(id))
  try {
    for (let i = 0; i < want.length; i += PAGE_MOST) {
      const chunk = want.slice(i, i + PAGE_MOST)
      const j = await read(`${convPath(conversation)}?window=ids&ids=${chunk.map(encodeURIComponent).join(',')}&batch=0`).catch(() => null)
      if (isWindowAnswer(j)) {
        holdLight(j.turns ?? [], conversation)
        for (const v of j.turns ?? []) if (v?.reply_page) setReplyPage(v.id, v.reply_page.shown, v.reply_page.more)
        const left = [...new Set([...(j.pending ?? []), ...chunk.filter((id) => posts.get(id)?.stub && !(j.pending ?? []).includes(id))])]
        if (left.length) putRead((await readFull(left)).map((t) => adaptPending(t, conversation)))
      } else {
        putRead((await readFull(chunk)).map((t) => adaptPending(t, conversation)))
      }
    }
  } finally { want.forEach((id) => stubsReading.delete(id)) }
}

interface ThreadRead { conversation: Id; root: Id; turn: Turn; replies_total: number; replies: Turn[] }

/** HOW A THREAD IS READ AGAIN: from its start through what is held (an edit,
 *  a post, an open), its newest held page and after (the pulse: `tail`),
 *  and as far as one post in it (`to`: a search result, a referenced post). */
export interface ThreadAsk { to?: Id; tail?: boolean }

/** A thread, every post in it held in the store: through the window, one
 *  page of replies at a time (`replyPageOf` says how many more), or whole
 *  through the thread route where the conversation is not read by window. */
export async function readThread(conversation: Id, root: Id, ask: ThreadAsk = {}): Promise<void> {
  if (windowed.has(conversation) && await readThreadWindow(conversation, root, ask)) return
  const t = await read(`${convPath(conversation)}/thread/${encodeURIComponent(root)}`) as ThreadRead
  putRead([t.turn, ...(t.replies ?? [])].filter(Boolean).map((x) => adapt(x, conversation, topicOf)))
}

/** THE NEXT PAGE OF A ROOT'S REPLIES ("N more replies"). */
export async function readMoreReplies(conversation: Id, root: Id): Promise<void> {
  const page = replyPages.get(root)
  if (!page) { await readThread(conversation, root); return }
  await readThreadWindow(conversation, root, {}, page.shown)
}

/** Pages of `window=thread`; false where the server answered no window. */
async function readThreadWindow(conversation: Id, root: Id, ask: ThreadAsk, moreFrom?: number): Promise<boolean> {
  const held = replyPages.get(root)?.shown ?? 0
  let skip = moreFrom ?? (ask.tail ? Math.max(0, held - REPLIES) : 0)
  let size = moreFrom !== undefined || ask.tail || held > REPLIES || ask.to ? PAGE_MOST : REPLIES
  for (let page = 0; page < 200; page++) {
    const j = await read(`${convPath(conversation)}?window=thread&root=${encodeURIComponent(root)}&skip=${skip}&replies=${size}&batch=0`)
    if (!isWindowAnswer(j)) return false
    const views = (j.turns ?? []).filter(Boolean)
    holdLight(views, conversation)
    const pend = j.pending ?? []
    if (pend.length) putRead((await readFull(pend).catch(() => [] as Turn[])).map((t) => adaptPending(t, conversation)))
    const reached = skip + views.filter((v) => v.id !== root).length + pend.filter((id) => id !== root).length
    const more = j.window.more ?? 0
    setReplyPage(root, reached, more)
    putPosts([])                       // the count moved: drawn again
    if (more <= 0 || reached <= skip) break
    skip = reached
    if (moreFrom !== undefined) break
    if ((!ask.to || posts.has(ask.to)) && reached >= held) break
    size = PAGE_MOST
  }
  return true
}

/* -- THE THREAD BEING READ FOLLOWS THE RECORD TOO -------------------------
   A thread entered in the reading column (or opened in a fold) is read by
   `readThread`, by its root, and was read exactly once: when its root
   changed. The flow's reread (below) carries every post of the LATEST batch
   of threads with it, so a reply inside a recent thread arrives with the
   flow -- but a thread whose root is older than that batch is in no batch
   the flow reads, and an agent's reply inside it was not drawn until the
   reader left the thread and came back (ent-4964f2340ef8).

   So the thread hears the same beat, on the same terms as the flow: the one
   pulse the page already runs (`hearPulse`), `flowMoved` for whether the
   move can have touched this conversation at all, and `FLOW_SPACING`
   between reads of it -- trailing, at most one read per thread on screen per
   window, nothing for a move that names other conversations or for live
   execution alone. No new poll and nothing that wakes on its own.

   The read is the same read, by root, so an older root is covered exactly as
   a recent one is, and the store holds each post once, by its id: a reply
   already read is not drawn twice and the thread's own composer and draft
   (Quiet2.tsx `Dock`) are untouched. */

/** WHETHER A READ IS A REREAD of the thread already shown, rather than the
 *  first read of this root: the pulse asked for it (`advance` moved) and the
 *  root has not changed. A first read says it is reading and owns its
 *  failure; a reread leaves what is already read standing -- nothing
 *  flickers out and back, and a reread that fails does not take the thread
 *  off the page. */
export const readingAgain = (was: { root: Id; advance: number } | null, root: Id, advance: number): boolean =>
  !!was && was.root === root && was.advance !== advance

/** Reads `root`'s thread once it is wanted (real posts only), and again when
 *  the pulse says this conversation's material moved. */
export function useThread(root: Id | null): { loading: boolean; error: string | null } {
  const [state, setState] = useState<{ loading: boolean; error: string | null }>({ loading: false, error: null })
  const p = root ? posts.get(root) : undefined
  const conversation = p?.real ? p.conversation : undefined
  /* THE RECORD MOVED HERE: one more read of this same thread. Counted, so a
     move while a read is in flight is not swallowed by it. */
  const [advance, setAdvance] = useState(0)
  /** when the last read of this thread began, for `FLOW_SPACING` */
  const began = useRef(0)
  /** what was last read here, so a reread is told from arriving */
  const was = useRef<{ root: Id; advance: number } | null>(null)
  useEffect(() => {
    if (!conversation || !root) return
    let owed: number | null = null
    const stop = hearPulse((m, where) => {
      if (!flowMoved(m, where, conversation) || owed !== null) return
      owed = window.setTimeout(() => { owed = null; setAdvance((n) => n + 1) }, spacedAfter(began.current))
    })
    /* the thread closed, another root entered, or the page left: the beat is
       let go and an owed read never runs */
    return () => { stop(); if (owed !== null) clearTimeout(owed) }
  }, [conversation, root])
  useEffect(() => {
    if (!conversation || !root) { was.current = null; return }
    let live = true
    const again = readingAgain(was.current, root, advance)
    was.current = { root, advance }
    /* ITS FIRST PAGE OF REPLIES CAME WITH THE WINDOW: nothing to read until
       the record moves (then the newest held page and after, `tail`) */
    if (!again && windowed.has(conversation) && replyPages.has(root)) { setState({ loading: false, error: null }); return }
    if (!again) setState({ loading: true, error: null })
    began.current = Date.now()
    readThread(conversation, root, again ? { tail: true } : {}).then(() => { if (live) setState({ loading: false, error: null }) })
      /* a reread that fails changes nothing: what was read is still true */
      .catch((e: unknown) => { if (live && !again) setState({ loading: false, error: String(e) }) })
    return () => { live = false }
  }, [conversation, root, advance])
  return state
}

/* -- what a page shows ---------------------------------------------------- */

export interface FlowRead {
  name: string
  total: number
  /** the top-level posts, in order; their replies are reached through them */
  top: Id[]
  topics: { id?: Id; key: string; name: string; count: number }[]
  participants: { id: Id; name: string }[]
  /** a topic's read: how many posts it has in all */
  units: number | null
  /** the topic this read is focused on, if any */
  topic: Id | null
  /** the conversation a composer writes to, where there is one */
  conversation: Id | null
  /** threads older than those read, and the number to read before */
  older: number
  first: number | null
  /** read through the conversation window (M5): `older` counts posts */
  windowed?: boolean
}

/* THE LONG-FORM REEL: real posts chosen from the dev Brain for what they hold
   (found by scanning it, 2026-11-09). Each is read in place (`around` its
   number) with its neighbours, so its replies come with it. */
export const LONG_REEL: { conversation: string; number: number; why: string }[] = [
  { conversation: 'ent-cd0ddc9713a5', number: 702, why: 'a long technical post with ten substantial, nested agent replies' },
  { conversation: 'ent-98c0a097dbd9', number: 5, why: 'headings and fenced code' },
  { conversation: 'ent-cd0ddc9713a5', number: 916, why: 'a wide table' },
  { conversation: 'ent-cd0ddc9713a5', number: 792, why: 'twelve short replies' },
  { conversation: 'ent-aae5fb2dd737', number: 15, why: 'annotations' },
  { conversation: 'ent-0a1a163beb3a', number: 569, why: 'a table and fourteen pictures' },
  { conversation: 'ent-dca5ea664adf', number: 102, why: 'text the record holds mis-encoded' },
]

/* -- THE FLOW FOLLOWS THE RECORD ------------------------------------------
   An agent finishes a run and posts, and the conversation being read showed
   nothing of it until something else made the page read again -- another
   post by the reader, a rename, a switch, a reload (owner, 2026-11-17).
   The flow was read when it was opened and on `reread` alone; every other
   reader in the interface hears the record move on the pulse and reads its
   own path again.

   So it hears the same pulse, through the one beat Fluid already runs
   (identity/activity.ts `hearPulse`, `/api/pulse` every 1.2 s while
   something listens, nothing while the tab is hidden). No new poll, no
   stream, no second model of the record: the flow reads exactly what it
   always read, when the pulse says this conversation's material moved.

   WHAT IS NOT DONE HERE. Nothing wakes to look for work (AGENTS.md): the
   beat is the one the page already has, it runs only while a flow is on
   screen, and a move that names other conversations is not read at all. */

/** NO SOONER THAN THIS after the last read of this flow began. The pulse's
 *  durable half moves on every act of a working agent, and a conversation's
 *  read is not cheap; moves inside the window become exactly one read at its
 *  end -- trailing, so nothing is dropped. (`status.ts` spaces its own post
 *  reads the same way, and `api.ts`'s `rereadPlan` is the same decision for
 *  `useApi`'s readers.) */
export const FLOW_SPACING = 1500

/** WHEN A READ THE PULSE ASKED FOR RUNS: no sooner than `FLOW_SPACING` after
 *  the last read of that same path began, and at once where that is already
 *  past. The flow and the thread being read space themselves this way, each
 *  for its own path. */
export const spacedAfter = (began: number, now: number = Date.now()): number => Math.max(0, began + FLOW_SPACING - now)

/** WHETHER A PULSE MOVE CAN HAVE CHANGED THIS FLOW.
 *
 *  Only the record moving writes a post: the live half moving is execution
 *  the record has not heard about yet, and a run that merely ended wrote
 *  nothing here -- its final post is a durable move of its own, which is the
 *  owner's case ("after an agent finishes a run and posts").
 *
 *  Where the record moved only ever narrows what is certain (`mentis/web/
 *  moved.py`): no answer, or a `loose` one, is a yes, exactly as before. */
export function flowMoved(moved: Moved, where: Where | null, conversation: Id | null): boolean {
  if (moved !== 'durable' || !conversation) return false
  if (!where || where.loose) return true
  return where.conversations.includes(conversation)
}

/** WHAT A REREAD SHOWS: the batch just read, with whatever was already on
 *  screen above it kept in front.
 *
 *  A flow is the conversation's LATEST batch of threads. Reading it again
 *  answers the latest batch again -- which, once a post has been added, is
 *  not the same batch: its oldest thread has dropped off the end, and every
 *  expansion the reader asked for with Earlier posts is gone from it.
 *  Replacing what is shown with that would take words away from above where
 *  somebody is reading and move the page under them. So the ids already
 *  shown that the new batch does not name are kept, in their order, ahead of
 *  it -- being absent from the latest batch, they are older than it -- and
 *  how much is still older (`older`, `first`) stays as the earlier read left
 *  it. A kept post that has since become a reply under a root in the new
 *  batch goes under it rather than beside it, as reading earlier posts does. */
export function keepingEarlier(shown: FlowRead | null, got: FlowRead, held: (id: Id) => Post | undefined = postOf): FlowRead {
  if (!shown || shown.conversation !== got.conversation || shown.topic !== got.topic) return got
  const now = new Set(got.top)
  const front = shown.top.filter((x) => !now.has(x))
  const back = shown.first !== null && got.first !== null && shown.first < got.first
  if (!front.length) {
    return back ? { ...got, older: shown.older, first: shown.first } : got
  }
  const top = [...front, ...got.top]
  const tops = new Set(top)
  const under = (x: Id) => { const p = held(x); return !!(p?.replyTo && p.root && p.root !== x && tops.has(p.root)) }
  return {
    ...got,
    top: top.filter((x) => !under(x)),
    older: back ? shown.older : got.older,
    first: back ? shown.first : got.first,
    participants: [...new Map([...shown.participants, ...got.participants].map((p) => [p.id, p])).values()],
  }
}

/** WHAT READING EARLIER SHOWS: the earlier page's top-level posts ahead of
 *  what is shown, each once, in order, and how much is older still as the
 *  earlier page says. A reply shown alone (its root not read yet) goes under
 *  its root once that arrives. */
export function withEarlier(g: FlowRead, f: Pick<FlowPart, 'top' | 'older' | 'first' | 'participants'>, held: (id: Id) => Post | undefined = postOf): FlowRead {
  const known = new Set(g.top)
  const top = [...f.top.filter((x) => !known.has(x)), ...g.top]
  const tops = new Set(top)
  const under = (x: Id) => { const p = held(x); return !!(p?.replyTo && p.root && p.root !== x && tops.has(p.root)) }
  return {
    ...g, top: top.filter((x) => !under(x)), older: f.older, first: f.first,
    participants: [...new Map([...g.participants, ...f.participants.map((p) => ({ id: p.participant, name: p.alias }))].map((p) => [p.id, p])).values()],
  }
}

/** A real conversation's latest posts (`conversation`), or the reel. A new
 *  `reread` reads it again (after a post), keeping what is shown meanwhile;
 *  it also reads again, by itself, when the pulse says this conversation's
 *  material moved (`flowMoved`), which is how an agent's post arrives. */
export function useRealFlow(mode: 'real' | 'long' | null, conversation: Id | null, reread = 0, around?: number, topic?: Id): { read: FlowRead | null; error: string | null; earlier: (() => Promise<void>) | null } {
  const [got, setGot] = useState<FlowRead | null>(null)
  /* a new conversation starts blank; a topic in force or lifted keeps the
     conversation shown while its read comes */
  const was = useRef<Id | null>(null)
  const [more, setMore] = useState(false)
  const [error, setError] = useState<string | null>(null)
  /* THE RECORD MOVED HERE: one more read of this same flow. Counted, so a
     move while a read is in flight is not swallowed by it -- the read in
     flight is let go (`live`) and the flow is read again. */
  const [advance, setAdvance] = useState(0)
  /** when the last read of this flow began, for `FLOW_SPACING` */
  const began = useRef(0)
  /** what the flow shown was read as: a merge is only ever within one */
  const shape = useRef<string | null>(null)
  const asRead = `${mode ?? ''}|${conversation ?? ''}|${topic ?? ''}|${around ?? ''}`
  useEffect(() => {
    if (mode !== 'real' || !conversation) return
    let owed: number | null = null
    const stop = hearPulse((m, where) => {
      if (!flowMoved(m, where, conversation) || owed !== null) return
      owed = window.setTimeout(() => { owed = null; setAdvance((n) => n + 1) }, spacedAfter(began.current))
    })
    return () => { stop(); if (owed !== null) clearTimeout(owed) }
  }, [mode, conversation])
  useEffect(() => {
    if (!mode || (mode === 'real' && !conversation)) return
    let live = true
    if (was.current !== conversation) setGot(null)
    was.current = conversation
    began.current = Date.now()
    /* a read of the same conversation, topic and place keeps what is above it
       (`keepingEarlier`); any other read is its own flow and replaces it */
    const keep = mode === 'real' && shape.current === asRead
    shape.current = asRead
    setError(null)
    const people = (ps: Conversation['participants']) => ps.map((p) => ({ id: p.participant, name: p.alias }))
    const job: Promise<FlowRead> = mode === 'real'
      ? readFlow(conversation!, topic ? undefined : around, topic).then((f) => ({ ...f, participants: people(f.participants), conversation, topic: topic ?? null }))
      /* one entry that cannot be read leaves the others standing */
      : Promise.allSettled(LONG_REEL.map((r) => readFlow(r.conversation, r.number).then((f) => {
          /* found among everything read, not only the top: a reel entry may itself be a reply */
          const id = f.all.find((x) => postOf(x)?.number === r.number) ?? null
          if (id) putPosts([{ ...postOf(id)!, topics: [f.name] }])
          return { id, f }
        }))).then((settled) => settled.flatMap((x) => x.status === 'fulfilled' ? [x.value] : [])).then((all) => ({
          name: 'Long-form reel', total: all.filter((x) => x.id).length,
          top: all.map((x) => x.id).filter((x): x is Id => !!x),
          topics: [],
          participants: [...new Map(all.flatMap((x) => people(x.f.participants)).map((p) => [p.id, p])).values()],
          conversation: null, older: 0, first: null, units: null, topic: null, windowed: false,
        }))
    job.then((r) => { if (live) setGot((g) => (keep ? keepingEarlier(g, r) : r)) })
      .catch((e: unknown) => { if (live) setError(String(e)) })
    return () => { live = false }
  }, [mode, conversation, reread, around, topic, advance]) // eslint-disable-line react-hooks/exhaustive-deps
  /* SECONDARY, ONCE THE POSTS ARE DRAWN (effects run after the paint): the
     top-level posts read from a light view are read whole, at low priority;
     replies are asked for as their fold draws them (Thread.tsx `ReplyTree`) */
  useEffect(() => { if (got?.windowed) wantSecondary(got.top) }, [got])
  /* EARLIER POSTS: the batch before the first read, put ahead of it */
  const earlier = mode === 'real' && conversation && got && got.topic === (topic ?? null) && got.older > 0 && got.first !== null && !more
    ? async () => {
        setMore(true)
        try {
          const f = await readEarlier(conversation, got.first!, got.topic ?? undefined)
          setGot((g) => {
            if (!g || g.conversation !== conversation || g.topic !== got.topic) return g
            return withEarlier(g, f)
          })
        } catch (e) { setError(`Could not read earlier posts: ${String(e)}`) } finally { setMore(false) }
      }
    : null
  return { read: got, error, earlier }
}
