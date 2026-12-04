/* TRACK C owns this module (package F's directory): WHAT AN ATTACHMENT IS,
   decided once, so MediaPart, the in-app viewer and the margin all agree.

   PURE. No React, no fetch, no DOM: a `Part` in, a reading out. That is what
   lets `quiet_media_unit.mjs` check the classification without a browser.

   THE SERVER'S OWN WORD DECIDES WHERE IT IS GIVEN. `treatment.view`
   (`mentis/artifacts.py` `treatment`) is read from the bytes themselves and
   is one of image | pdf | html | markdown | text | download. Where it is
   there, it is the answer.

   BUT A TURN READ DOES NOT CARRY IT, and that is worth knowing before
   reading the fallbacks below as laziness: `artifacts.part_state` describes a
   part's artifact with `verify="cached"`, and `describe` attaches `treatment`
   only when it actually read the bytes. So a part in a conversation read
   carries `state`, `size`, `name` and `claimed_media_type` and NO treatment;
   the verified word is on `/api/artifacts/<ref>?describe=1`, which is a
   second read per attachment. Fluid's own cards are in the same position and
   answer it the same way (`experimental/objectkinds.ts` reads the media type
   and the name).

   WHAT THAT MEANS FOR AN IMAGE, WHICH IS THE ONE THAT MATTERS. The server
   already decided image-ness FROM THE BYTES when the Turn was posted and
   wrote it into the part's own type (`artifacts.part`: `image` when the bytes
   are an image, `file` otherwise, "so a claim cannot make a part an image").
   So a claim never promotes a part the server called a file to an image --
   `mislabelled.txt`, claimed `image/png`, is not drawn as a picture -- and
   `isImage` is unchanged by any of this. The claim and the name decide only
   HOW A NON-IMAGE IS READ: whether a file row opens a frame, its words, or
   an offer of the bytes. Being wrong there costs a reading, not a lie: the
   frame refuses everything by policy and the download is beside it. */
import type { Part } from '../../api'

/** How the viewer draws it. `file` is "offer the bytes, draw nothing". */
export type ViewKind = 'image' | 'video' | 'audio' | 'html' | 'markdown' | 'text' | 'file'

/** One thing the in-app viewer can show. Built from a `Part` (`itemOf`) or
 *  read back off a row's own `data-qc-*` attributes, so a part that sees only
 *  itself can still hand the viewer its post's other attachments. */
export interface ViewerItem {
  url: string
  name: string
  alt: string
  kind: ViewKind
  /** the Admission behind it, for the bounded document read; '' when unknown */
  ref: string
  /** what the sender claimed, for the row's own meta line */
  mediaType: string
  /** its size in bytes, where the record says; null where it does not */
  size: number | null
  /** THE SERVER'S OWN VERIFIED WORD for what the bytes are, where it read
   *  them (`treatment.view`: image | pdf | html | markdown | text | download);
   *  absent where nothing verified it -- which is every conversation read, so
   *  absence is the ordinary case and never means "not a document".
   *
   *  `kind` above is how this viewer DRAWS it, and the two are deliberately
   *  not the same: a PDF's treatment is `pdf` and its kind is `file`, because
   *  a PDF viewer is a program. Whoever chooses the renderer needs the
   *  server's word rather than the drawing (`quiet2/viewer/viewableOfItem.ts`),
   *  so it is carried here instead of being re-derived from the file name. */
  treatment?: string | null
}

/** What the sender claimed these bytes are, lowercased and without parameters. */
const claimOf = (part: Part): string =>
  (part.artifact?.claimed_media_type || part.media_type || '').split(';')[0].trim().toLowerCase()

const BY_TREATMENT: Record<string, ViewKind> = {
  image: 'image', html: 'html', markdown: 'markdown', text: 'text',
  /* A PDF viewer is a program, and the server serves one as an attachment. */
  pdf: 'file',
}

/** Film and sound are never in `treatment.view` -- no signature is read for
 *  them -- so a claim is the only thing that can say so. */
function playable(claimed: string): ViewKind | undefined {
  if (claimed.startsWith('video/')) return 'video'
  if (claimed.startsWith('audio/')) return 'audio'
  return undefined
}

const TEXTUAL = new Set(['application/json', 'application/xml', 'application/x-yaml', 'application/javascript'])

/** What a claimed media type says it is. */
function claimKind(claimed: string): ViewKind | undefined {
  if (!claimed) return undefined
  if (claimed === 'text/html' || claimed === 'application/xhtml+xml') return 'html'
  if (claimed === 'text/markdown' || claimed === 'text/x-markdown') return 'markdown'
  if (claimed.startsWith('image/')) return 'image'
  if (claimed.startsWith('text/') || TEXTUAL.has(claimed)) return 'text'
  return playable(claimed)
}

const BY_EXTENSION: Record<string, ViewKind> = {
  html: 'html', htm: 'html', md: 'markdown', markdown: 'markdown',
  txt: 'text', log: 'text', json: 'text', csv: 'text', tsv: 'text',
  yml: 'text', yaml: 'text', toml: 'text', ini: 'text', diff: 'text', patch: 'text',
}

/** What the author's own filename says it is. */
function nameKind(name: string): ViewKind | undefined {
  const ext = /\.([A-Za-z0-9]{1,9})$/.exec(name)?.[1]?.toLowerCase()
  return ext ? BY_EXTENSION[ext] : undefined
}

/** Claims that say nothing against a `.svg` name. */
const SVG_LOOSE = new Set(['', 'application/octet-stream', 'text/xml', 'application/xml'])

/** AN SVG IS A PICTURE (`artifacts.pictured`). `treatment.view` reads it as
 *  the text it also is; `/api/artifacts/<ref>` serves it to the owner as an
 *  image, sandboxed, where its root element is `<svg` and it was claimed as
 *  one, or named `.svg` under no telling claim. Drawn only through an
 *  `<img>`, which runs and fetches nothing. */
export function saidSvg(claimed: string | null | undefined, name: string | null | undefined): boolean {
  const claim = (claimed || '').split(';')[0].trim().toLowerCase()
  return claim === 'image/svg+xml' || (SVG_LOOSE.has(claim) && /\.svg$/i.test(name || ''))
}

/** How this part is drawn. */
export function viewKindOf(part: Part): ViewKind {
  const view = part.artifact?.treatment?.view
  const claimed = claimOf(part)
  if (view === 'text' && saidSvg(claimed, part.artifact?.name || part.alt)) return 'image'
  if (view !== undefined) {
    const known = BY_TREATMENT[view]
    if (known) return known
    /* `download`, or a word this build does not know: the bytes carry no
       signature, so film and sound are all a claim may still decide. */
    return playable(claimed) ?? 'file'
  }
  if (part.type === 'image') return 'image'
  const guess = claimKind(claimed) ?? nameKind(part.alt || part.artifact?.name || '')
  /* A part the server called a file is never drawn as a picture on a claim:
     image-ness was decided from the bytes when the Turn was posted. */
  if (guess === 'image') return part.type === 'file' ? 'file' : 'image'
  return guess ?? 'file'
}

/** `treatment.view` is the server's own verified word for what the bytes
 *  are; a claimed media type is a fallback only when neither treatment nor
 *  part type classifies it. */
export const isImage = (part: Part): boolean => viewKindOf(part) === 'image'

/** A kind the viewer draws in place, rather than only offering. */
export const isDrawn = (kind: ViewKind): boolean => kind !== 'file'

export function formatSize(bytes: number | null | undefined): string | null {
  if (bytes == null) return null
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

/** The viewer's reading of one part. Null where there are no bytes to show. */
export function itemOf(part: Part): ViewerItem | null {
  const a = part.artifact
  if (!a?.url) return null
  const name = part.alt || a.name || part.ref || 'file'
  return {
    url: a.url,
    name,
    alt: part.alt || a.name || 'attachment',
    kind: viewKindOf(part),
    ref: a.ref || part.ref || '',
    mediaType: a.claimed_media_type || part.media_type || '',
    size: a.size ?? null,
    treatment: a.treatment?.view ?? null,
  }
}

/** EXACTLY WHAT `returnedItemOf` READS of held bytes, and nothing more. A
 *  `HeldState` is one of these; so is what `/api/artifacts/<ref>?describe=1`
 *  answers a reader that asked about an Admission directly (`useHeld`), which
 *  states the same facts without the delivery's own fields. Named so that the
 *  one classification serves both rather than being written twice. */
export interface HeldBytes {
  ref: string
  state: string
  url?: string
  name?: string | null
  size?: number | null
  claimed_media_type?: string | null
  treatment?: { view?: string | null } | null
}

/** The viewer's reading of one artifact a run RETURNED -- handed over with
 *  `return_artifact`, not written into the Turn as a part. Held but no
 *  bytes to show (or not held) answers null. There is no server-verified
 *  image/file split for these the way a Turn part gets at write time
 *  (quiet2/real.ts `adapt`'s comment), so classification falls back to the
 *  same claim-or-name reading `viewKindOf` uses when a part carries no
 *  verified treatment either. */
export function returnedItemOf(a: HeldBytes): ViewerItem | null {
  if (a.state !== 'held' || !a.url) return null
  const claimed = (a.claimed_media_type || '').split(';')[0].trim().toLowerCase()
  const name = a.name || a.ref
  const view = a.treatment?.view ?? undefined
  const kind: ViewKind = (view === undefined || view === 'text') && saidSvg(claimed, a.name) ? 'image' : view !== undefined
    ? (BY_TREATMENT[view] ?? playable(claimed) ?? 'file')
    : (claimKind(claimed) ?? nameKind(name) ?? 'file')
  return {
    url: a.url, name, alt: a.name || 'attachment', kind,
    ref: a.ref, mediaType: a.claimed_media_type || '', size: a.size ?? null,
    treatment: view ?? null,
  }
}

/* -- what is drawn of a long file, and what the frame refuses ---------------
   THE READER IS TOLD WHAT THEY ARE LOOKING AT (navigation review NB2). A
   document read in the viewer is the FIRST 256 KB of it (`doc.ts`:
   `/fluid/api/document` sends that much and says whether there was more), and
   a preview frame runs nothing. Both were partly unsaid: a truncated document
   said only that it was "longer than Quiet draws", with no size and no limit,
   and an HTML preview said scripts and forms do not run without saying that
   nested frames and the network are refused too. Said exactly, beside the
   download of the whole file. */

/** How much of a file the viewer draws (`mentis/fluid/objects.py`
 *  `document_text`). Not a policy of this round: it is stated, not changed. */
export const DRAWN_BYTES = 256 * 1024

/** What a truncated reading says: how much is drawn, and how big it is. */
export function cutWords(size: number | null | undefined): string {
  const whole = formatSize(size ?? null)
  const limit = formatSize(DRAWN_BYTES)
  return `Only the first ${limit} is drawn here${whole ? `, of ${whole}` : ''}. Download it for the whole file.`
}

/** What the preview frame refuses, said beside it. The frame's own policy
 *  (`prose.tsx` `HtmlFrame`: `sandbox=""`, no network) is unchanged by this
 *  work -- this only stops it being a surprise. */
export const FRAME_REFUSES = 'A preview only: scripts, forms, network requests and nested frames do not run in it. Following a link can still leave the preview.'

/** What a row says about itself under its kind: a short, plain word. */
export const kindWords: Record<ViewKind, string> = {
  image: 'image', video: 'film', audio: 'sound', html: 'html mockup',
  markdown: 'document', text: 'document', file: 'file',
}
