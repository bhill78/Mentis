/* OPERATIONS: ONE SETTINGS LIST, AND ONE KIND OF PULL-OUT (Quiet Chat Mark 2,
 * round 3; apps/fluid-web/mockups/quiet-mk2, owner-approved).
 *
 * THE SAME CONTROLS AS Settings.tsx, A DIFFERENT CHROME. Every setting the
 * shared Settings panel offers is here, with the same option sets, the same
 * words and the same transformation of the addressee on each pick: changing
 * the runtime drops a model chosen under another one (and fits the Execution
 * Mode, saying what it cleared), the model drops an effort from another
 * model's vocabulary, Permission Mode carries the typed workspaces, and
 * Unrestricted Host is only ever set through the server's notice. What is new
 * is only how they are laid out: one single-line row per setting -- label,
 * current value, chevron -- and every row opens the same kind of pull-out
 * beside the list, its options in a column, the current one ticked, one click
 * to choose. The list stays visible the whole time.
 *
 * WHERE THE PULL-OUT GOES. 310px wide, to the LEFT of the 380px list, its
 * right edge 10px inside the list's left edge (over the list's own padding),
 * opening at its row's top and shifted up only as far as it must to keep its
 * bottom on the list's bottom edge. Where the window leaves no room to the
 * left it is drawn over the list instead, so it is never off-screen. */

import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { OPTIONAL, executionSpec, type Addressee, type PermissionField } from '../../composer/draft'
import { EXECUTION_MODES, capacityMeters, capacityWords, modelFacts, modelSays, partialNotice, runnable,
  type ExecutionInfo, type ExecutionMode, type RuntimeCapacity } from '../../composer/execution'
import { useApi, type Id } from '../../api'
import { LOCAL_NODE, authorityHeld, grantsWords, keepGrants, nodeNote, nodeWords, repositoryOf, toggleGrant,
  useAuthorityCatalogue, type Continuation, type NodeChoice } from './grants'
import { whereOf, type Declared } from './words'
import { GRAVITY_TIP, followUpOf, gravityWords } from '../runs/gravity'
import { APPROVE_ALL_RISK, CONSENT_MODES, CONSENT_TIP, notAbsolute, workspacesOf } from '../runs/consent'
import { EXECUTION_SHORT, EXECUTION_TIP, EXECUTION_WORDS, acceptUnrestricted, ackIsCurrent, availability, chooseExecution,
  effectiveExecution, fitExecution, modesFor, permissionShort } from './execmode'
import { designatedName, personaOptions } from './designation'
import { rereadDesignation, useDesignations, usePersonaChoices } from './Settings'
import { DEFAULT_LIMITS, DEFAULT_SCOPE_WHY, decidedOn, withDecision } from './permissionDefault'
import './operations.css'

const AUTHORITY_TIP = 'Grants this request authority to coordinate: summon, open places, propose, answer. It does not carry over to their next request.'
const GOVERNED_TIP = 'Operations this Work holds only when you grant them by name. Each says what it allows. On a reply, the work keeps what it holds unless you change it here: untick one to take it back.'
const NODE_TIP = 'Where this run is placed: this machine or one of your linked execution nodes. Mentis places it there or says why it cannot; it never moves it elsewhere.'
const REPOSITORY_TIP = "The Work's directory. The run works there, is placed only on a machine that holds it, and Permission Mode always approves it, so routine operations in it are not asked one by one."
/* ASK MENTIS'S AUTHORITY IS THREE-VALUED, and each value is said as what it
   is: what Ask Mentis has always done (Mentis organises the work it assigns),
   that said explicitly, and the owner narrowing it to the work alone. */
const ASK_AUTHORITY_TIP = 'Ask Mentis records what is owed and assigns it, and work it assigns may organise itself: summon, open places, propose, answer. '
  + 'Say nothing and that is what happens; say "does this work only" and it does not.'

/* -- what each addressee's pill says beside its name ----------------------- */

/** THE WARNINGS ON AN ADDRESSEE'S PILL. The pill is the way into Operations
 *  (Composer.tsx); it names the participant and, in the attention colour,
 *  only what differs from the defaults and widens what the work may do:
 *  Authority ("coordinates"), Permission Mode (`permissionShort`) and a chosen
 *  Execution Mode (`EXECUTION_SHORT`). Runtime, model, Persona and effort are
 *  read in Operations and in the pill's title, not on it -- the composer
 *  stays a place to write. Only a mode the dispatch will carry is said: an
 *  unaccepted Unrestricted Host is not one. Nothing for an addressee only
 *  addressed: nothing runs. */
export function pillWarnings(a: Addressee): string[] {
  if (!a.dispatch) return []
  const out: string[] = []
  if (a.coordinate) out.push('coordinates')
  if (a.grants?.length) out.push(a.grants.length === 1 ? '1 governed operation' : `${a.grants.length} governed operations`)
  if (a.consent) out.push(permissionShort(a.consent.mode))
  const chosen = executionSpec(a).execution_mode
  if (chosen) out.push(EXECUTION_SHORT[chosen])
  return out
}

/* -- the list ------------------------------------------------------------- */

type RowKey = 'dispatch' | 'persona' | 'runtime' | 'model' | 'effort' | 'instance' | 'authority'
  | 'governed' | 'node' | 'repository' | 'consent' | 'within' | 'also' | 'gravity' | 'execution' | 'default'

/** THE SAVED PERMISSION DEFAULT, as the composer offers it here: what is
 *  saved now, whether it is what is chosen in this panel, and the two acts.
 *  Absent where there is nowhere to save one -- a page that cannot yet say
 *  which Brain it is on, or binds to none -- and then no row is drawn.
 *  Saving and clearing report whether they happened (`why`). */
export interface Preference {
  state: 'none' | 'saved' | 'unreadable'
  /** why a save failed, or why what is saved cannot be read */
  why?: string | null
  /** what is saved is exactly what this panel has chosen */
  matches: boolean
  save: () => void
  clear: () => void
}

interface Opt {
  key: string
  name: string
  note?: string
  title?: string
  /** the heading this option sits under, where the catalogue groups them */
  group?: string
  on: boolean
  /** dimmed, not refused: a reading beside it (no capacity left, not available) */
  off?: boolean
  /** refused: not choosable now (the fly's `why` says why); drawn disabled */
  refused?: boolean
  /** the note on its own line under the name, so a long id never squeezes it away */
  stack?: boolean
  warn?: boolean
  pick: () => void
}

interface Fly {
  title: string
  of?: string
  /** a long option set gets a filter box over a capped, scrolling list */
  filter?: { placeholder: string; label: string; match: (o: Opt, q: string) => boolean }
  opts: Opt[]
  /** why there is nothing to choose (still reading, could not read, none) */
  why?: string | null
  /** one line over the options: what is known to be missing from them (`why`: the whole reason, for the tooltip) */
  notice?: { text: string; why: string } | null
  /** the one place a second step is drawn: the notice, the risk, the field */
  extra?: ReactNode
}

interface Row {
  key: RowKey
  label: string
  value: ReactNode
  /** said whole where the value is ellipsised */
  title?: string
  changed?: 'yes' | 'warn'
  /** a rule above it: the groups are what sending does, who and where, and how */
  sep?: boolean
  fly: () => Fly
}

const FLY_WIDTH = 310
const FLY_OVERLAP = 10

/** WHAT THE WORK A REPLY CONTINUES CARRIES NOW, as the server enforces it
 *  (`GET /api/continuation`). Shown in place of the blank defaults, so a
 *  choice made here reads as a change from what the work has. */
export interface Inherited {
  number: number
  coordinate: boolean
  consentMode: 'ask' | 'task' | 'deny' | 'all'
  followUp: number | 'unrestricted' | undefined
  live: boolean
  /** what the work may do now, by operation: governed ones among it are shown and kept (E-1) */
  authority?: string[]
}

/** The value a row shows: what the owner chose here, else what is inherited,
 *  said with where it came from or what it was. */
export function shownAs<T>(mine: boolean, chosen: T, inherited: T | undefined, words: (v: T) => string, from?: number): { value: T; says: string } {
  if (inherited === undefined || from === undefined) return { value: chosen, says: words(chosen) }
  if (!mine) return { value: inherited, says: `${words(inherited)} · as #${from} has it` }
  return { value: chosen, says: chosen === inherited ? words(chosen) : `${words(chosen)} · was ${words(inherited)}` }
}

export default function Operations({ who, declared, execution, capacity, onChange, onClose, ask, preference, inherited, continuation, onReread }: {
  who: Addressee
  declared: Declared[]
  onChange: (next: Addressee) => void
  onClose: () => void
  execution: { data: ExecutionInfo | null; loading: boolean; error?: string | null }
  capacity: { data: { capacity: Record<string, RuntimeCapacity> } | null; loading: boolean; error?: string | null }
  /** ORDINARY ASK MENTIS, which names nobody: the SAME permission rows, over
   *  the draft's own `askMentis` selections carried in `who` as a subject.
   *  There is no runtime, model, effort, Persona, instance or Execution Mode
   *  to choose -- Mentis assigns the work -- so those rows are not drawn, and
   *  nothing is read about a participant. Authority is three-valued here. */
  ask?: boolean
  /** The saved permission default, where there is one to offer; see `Preference`. */
  preference?: Preference
  /** What the work this reply continues carries now; see `Inherited`. */
  inherited?: Inherited | null
  /** WHAT IS KNOWN OF THE WORK THIS SEND CONTINUES (rev3): an authority
   *  choice replaces the work's, so it is taken only once this has settled.
   *  Absent is not known -- authority choices are then refused, never
   *  treated as new Work. */
  continuation?: Continuation
  /** read the continued work again, after its read failed */
  onReread?: () => void
}) {
  const { personas, why: personasWhy } = usePersonaChoices(!ask)
  const designationOf = useDesignations(ask ? [] : [who.participant])
  useEffect(() => { if (!ask) void rereadDesignation(who.participant) }, [ask, who.participant])
  const designated = designationOf(who.participant)
  const personaName = (id: Id) => personas?.find((p) => p.persona === id)?.name ?? null
  const info = execution.data
  const runtimes = runnable(info)
  const rt = runtimes.find((r) => r.kind === who.runtime)
  const model = rt?.models.find((m) => m.slug === who.model)
  const w = whereOf(who, declared)
  const caps = capacity.data?.capacity ?? {}

  /* Settings' own local state, kept here for the same reasons: what the
     runtime change cleared, the typed workspaces (a half-typed line is never
     lost), and the Unrestricted Host notice being asked. */
  const [cleared, setCleared] = useState<string | null>(null)
  const c = who.consent
  const [typed, setTyped] = useState(() => (c?.workspaces ?? []).join('\n'))
  const modes = modesFor(info, w.runtime)
  const notice = info?.unrestricted_host_notice ?? null
  const stale = who.executionMode === 'unrestricted-host' && !!notice && !ackIsCurrent(who, info)
  const [asking, setAsking] = useState(stale)
  const [execWhy, setExecWhy] = useState<string | null>(null)
  const [open, setOpen] = useState<RowKey | null>(stale ? 'execution' : null)
  const [q, setQ] = useState('')
  /* WHAT A WORK MAY BE GRANTED, WHERE IT RUNS (E-1, E-16): read only for
     somebody this send starts work for. */
  const named = who.dispatch && !ask
  const catalogue = useAuthorityCatalogue(named)
  const cat = catalogue.data
  const security = useApi<{ nodes: NodeChoice[] }>(named ? '/api/owner/security' : null, { live: false })
  const nodes = (security.data?.nodes ?? []).filter((n) => n.node)
  /* What an authority choice is made against (rev3): new Work, what the one
     continued Work holds, or unsettled -- then it is refused and says why. */
  const held = authorityHeld(continuation ?? { kind: 'unknown' }, cat, decidedOn(who, 'coordinate'))
  const inheritedGoverned = held.kind === 'held' ? held.governed : []
  const unsettled = held.kind === 'unsettled' ? held.why : null
  const reread = unsettled ? <div className="fc-ops-pad">
    <p className="fc-ops-why" role="status">{unsettled}</p>
    {continuation?.kind === 'failed' && onReread && <button type="button" className="fc-ops-accept" onClick={onReread}>Read it again</button>}
  </div> : null
  const [repoTyped, setRepoTyped] = useState(who.repository ?? '')

  const list = useRef<HTMLUListElement>(null)
  const flyBox = useRef<HTMLElement>(null)
  const rowsAt = useRef<Partial<Record<RowKey, HTMLButtonElement | null>>>({})
  const [place, setPlace] = useState<{ top: number; beside: boolean } | null>(null)

  /* THE OWNER DECIDED THIS ONE HERE, BY HAND, whatever value it leaves
     behind. Two of the three permission selections say what they say by being
     ABSENT -- "Ask for permission" is no consent, "Asks before pursuing side
     work" is no depth -- so without this, a saved default arriving after the
     choice (the Brain and the owner are both answered after the composer
     mounts) read the choice as "nothing chosen" and filled it in, turning an
     explicit Ask into Allow All (review adm-232c2d36269e, B4). Recorded on
     the subject, never sent (draft.ts, `PermissionField`). */
  const decided = (next: Addressee, field: PermissionField) => withDecision(next, field)

  const close = (key: RowKey | null = open) => {
    setOpen(null); setQ(''); setPlace(null)
    if (key) rowsAt.current[key]?.focus()
  }
  const toggle = (key: RowKey) => { if (open === key) close(key); else { setOpen(key); setQ(''); setPlace(null) } }
  /* One click chooses, closes the pull-out and updates the row. */
  const choose = (next: Addressee) => { onChange(next); close() }

  /* -- each row, from the same option sets Settings offers ----------------- */
  const rows: Row[] = []
  if (!ask) {
    rows.push({
      key: 'dispatch', label: 'Sending this', value: who.dispatch ? 'Starts work' : 'Only addresses them',
      fly: () => ({
        title: 'Sending this', opts: [
          { key: 'work', name: 'Sending this starts work', on: who.dispatch, pick: () => choose({ ...who, dispatch: true }) },
          { key: 'address', name: 'Sending this only addresses them', on: !who.dispatch, pick: () => choose({ ...who, dispatch: false }) },
        ],
      }),
    })
  }
  if (ask) {
    /* AUTHORITY, THREE-VALUED: nothing said is what Ask Mentis has always
       done, and the other two are the owner saying so either way. */
    rows.push({
      key: 'authority', label: 'Authority', title: ASK_AUTHORITY_TIP,
      changed: who.coordinate === true ? 'warn' : who.coordinate === false ? 'yes' : undefined,
      value: who.coordinate === undefined ? 'As Mentis organises it' : who.coordinate ? 'May coordinate this work' : 'Does this work only',
      fly: () => ({
        title: 'Authority', opts: [
          { key: '', name: 'As Mentis organises it', note: 'nothing said', title: ASK_AUTHORITY_TIP, on: who.coordinate === undefined,
            pick: () => choose(decided({ ...who, coordinate: undefined }, 'coordinate')) },
          { key: 'coordinate', name: 'May coordinate this work', note: 'this request only', title: ASK_AUTHORITY_TIP, on: who.coordinate === true,
            pick: () => choose(decided({ ...who, coordinate: true }, 'coordinate')) },
          { key: 'only', name: 'Does this work only', note: 'no organising', title: ASK_AUTHORITY_TIP, on: who.coordinate === false,
            pick: () => choose(decided({ ...who, coordinate: false }, 'coordinate')) },
        ],
      }),
    })
  }
  if (who.dispatch && !ask) {
    const dName = designatedName(designated, personaName)
    const personaOpts = personaOptions(designated, personas ?? [], who.persona)
    const personaChosen = who.persona ? personaOpts.find((o) => o.key === who.persona)?.label ?? personaName(who.persona) ?? who.persona : null
    rows.push({
      key: 'persona', label: 'As', sep: true, changed: who.persona ? 'yes' : undefined,
      value: personaChosen ?? (dName ? `${dName} (designated)` : 'as themselves'),
      fly: () => ({
        title: 'As',
        why: personasWhy ? 'could not read the Personas: ' + personasWhy : personas === null ? 'looking for Personas'
          : personas.length === 0 ? 'no Persona has been defined yet' : null,
        opts: [
          { key: '', name: dName ? `as ${dName} (designated)` : 'as themselves', note: 'nothing chosen', on: !who.persona,
            pick: () => choose({ ...who, persona: undefined }) },
          ...personaOpts.map((o) => ({ key: o.key, name: o.label, note: o.key === 'none' ? 'explicitly no Persona' : undefined, title: o.note,
            on: who.persona === o.key, pick: () => choose({ ...who, persona: o.key }) })),
        ],
      }),
    })

    const runtimeWhy = execution.loading ? 'looking for runtimes on this machine' : execution.error ? 'could not ask this machine: ' + execution.error
      : runtimes.length === 0 ? 'no runtime is installed on this machine' : null
    const unsetRuntime = w.said === 'default' ? `their default (${w.runtime})` : 'let Mentis decide'
    const effective = who.runtime ?? w.runtime
    const capOf = (kind: string) => capacityWords(caps[kind])?.short ?? null
    const firstCap = (kind: string | null) => (kind ? capOf(kind)?.split(' · ')[0] ?? null : null)
    const out = (kind: string) => { const m = capacityMeters(caps[kind]); return m.length > 0 && m.every((x) => x.left === 0) }
    rows.push({
      key: 'runtime', label: 'Runtime', changed: who.runtime ? 'yes' : undefined,
      value: <>{who.runtime ?? unsetRuntime}{firstCap(effective) && <span className="fc-ops-cap"> · {firstCap(effective)}</span>}</>,
      title: [who.runtime ?? unsetRuntime, effective ? capOf(effective) : null].filter(Boolean).join(' · '),
      fly: () => ({
        title: 'Runtime', of: 'this machine', why: runtimeWhy,
        filter: runtimes.length > 7 ? { placeholder: 'Filter runtimes…', label: 'filter runtimes', match: (o, s) => o.key.toLowerCase().includes(s) } : undefined,
        opts: [
          { key: '', name: unsetRuntime, note: 'nothing chosen', on: !who.runtime, pick: () => pickRuntime(undefined) },
          ...runtimes.map((r) => ({ key: r.kind, name: r.kind, note: capOf(r.kind) ?? r.version ?? undefined, title: r.version ?? undefined,
            off: out(r.kind), on: who.runtime === r.kind, pick: () => pickRuntime(r.kind) })),
        ],
      }),
    })
    if (rt) {
      const modelWhy = rt.models.length === 0 ? rt.models_why_not ?? 'no models reported' : null
      /* GROUPED BY WHO SERVES THE MODEL, where the catalogue says so. Round
         3's mockup grouped a SAMPLE by model family; a family read off a slug
         would be this interface inventing a grouping and mis-filing anything
         whose name does not parse (`gpt-oss-120b`, `qwen3.5:9b`). `provider`
         is the grouping the server actually reports, and the picking-relevant
         one -- it is the distinction an owner already lost twenty minutes to
         (execution.ts `modelSays`). A catalogue where no model declares a
         provider stays one flat list. */
      const grouped = rt.models.some((m) => m.provider)
      rows.push({
        key: 'model', label: 'Model', changed: who.model ? 'yes' : undefined,
        value: modelWhy ?? who.model ?? "the runtime's default", title: modelWhy ?? who.model ?? undefined,
        fly: () => ({
          title: 'Model', of: rt.kind, why: modelWhy, notice: partialNotice(rt),
          filter: { placeholder: 'Filter models…', label: 'filter models',
            match: (o, s) => !o.key || [o.key, o.note ?? '', ...(rt.models.find((m) => m.slug === o.key)?.aliases ?? [])].some((x) => x.toLowerCase().includes(s)) },
          opts: [
            { key: '', name: "the runtime's default", note: 'nothing chosen', on: !who.model, pick: () => choose({ ...who, model: undefined, effort: undefined }) },
            /* THE SLUG IS THE NAME -- it is what is sent, and the pull-out is
               where the whole of it is read. The note beside it is a real
               field: the aliases that also reach this model, else the
               catalogue's own display name where it differs from the slug --
               then what local discovery reported of it (`modelFacts`):
               loaded/installed, can't use tools, refused and why. No model is
               hidden for any of these, and none is called suitable. */
            ...rt.models.map((m) => {
              const facts = modelFacts(m)
              const said = [m.aliases?.length ? `alias ${m.aliases.join(', ')}` : m.name !== m.slug ? m.name : null, ...facts.notes].filter(Boolean)
              return { key: m.slug, name: m.slug, group: grouped ? modelSays(m, rt.kind) : undefined,
                note: said.length ? said.join(' · ') : undefined, off: facts.dim,
                stack: facts.notes.length > 0 || (said.length > 0 && m.slug.length > 24),
                title: [m.name, modelSays(m, rt.kind), ...facts.notes].join(' · '),
                on: who.model === m.slug, pick: () => choose({ ...who, model: m.slug, effort: undefined }) }
            }),
          ],
        }),
      })
    }
    if (model && model.efforts.length > 0) {
      rows.push({
        key: 'effort', label: 'Effort', changed: who.effort ? 'yes' : undefined, value: who.effort ?? "the model's default",
        fly: () => ({
          title: 'Effort', of: model.slug, opts: [
            { key: '', name: "the model's default", on: !who.effort, pick: () => choose({ ...who, effort: undefined }) },
            ...model.efforts.map((e) => ({ key: e, name: e, note: e === model.default_effort ? 'default' : undefined,
              on: who.effort === e, pick: () => choose({ ...who, effort: e }) })),
          ],
        }),
      })
    }
    rows.push({
      key: 'instance', label: 'Instance', changed: who.newInstance ? 'yes' : undefined,
      value: who.newInstance ? 'A fresh instance' : 'Reuse the one running',
      fly: () => ({
        title: 'Instance', opts: [
          { key: 'reuse', name: 'Reuse the instance already running', note: 'if there is one', on: !who.newInstance, pick: () => choose({ ...who, newInstance: false }) },
          { key: 'fresh', name: 'A fresh instance, with no history', on: !!who.newInstance, pick: () => choose({ ...who, newInstance: true }) },
        ],
      }),
    })
    const auth = shownAs(decidedOn(who, 'coordinate'), !!who.coordinate, inherited?.coordinate,
      (v) => (v ? 'May coordinate this work' : 'Does this work only'), inherited?.number)
    rows.push({
      key: 'authority', label: 'Authority', sep: true, changed: auth.value ? 'warn' : undefined,
      value: auth.says, title: AUTHORITY_TIP,
      fly: () => ({
        title: 'Authority', opts: [
          { key: 'only', name: 'Does this work only', on: !auth.value, refused: !!unsettled,
            pick: () => { const next = keepGrants(decided({ ...who, coordinate: false }, 'coordinate'), cat, held); if (next) choose(next) } },
          { key: 'coordinate', name: 'May coordinate this work', note: inherited ? 'this work from now on' : 'this request only', title: AUTHORITY_TIP, on: auth.value,
            refused: !!unsettled,
            pick: () => { const next = keepGrants(decided({ ...who, coordinate: true }, 'coordinate'), cat, held); if (next) choose(next) } },
        ],
        extra: reread,
      }),
    })
    /* GOVERNED OPERATIONS (E-1): each one the server offers, with what it
       allows; ticking grants it to this Work, unticking takes it back. */
    const granted = who.grants ?? inheritedGoverned
    const grantsSaid = who.grants === undefined && unsettled
      ? continuation?.kind === 'reading' ? 'Reading what the work holds…' : 'Not known: cannot be changed here'
      : who.grants === undefined && inherited ? `${grantsWords(granted, cat)} · as #${inherited.number} has it` : grantsWords(granted, cat)
    rows.push({
      key: 'governed', label: 'Governed', title: GOVERNED_TIP, changed: granted.length ? 'warn' : undefined,
      value: grantsSaid,
      fly: () => ({
        title: 'Governed operations',
        why: catalogue.loading && !cat ? 'asking the server what may be granted' : catalogue.error && !cat ? 'could not ask the server: ' + catalogue.error
          : cat && cat.governed.length === 0 ? 'this server offers no governed operations' : null,
        /* NOT CHOOSABLE UNTIL WHAT THE WORK HOLDS IS SETTLED (rev3): the
           catalogue usually answers first, and a tick then would send an
           authority without what the work already holds. */
        opts: (cat?.governed ?? []).map((g) => ({ key: g.operation, name: g.name, note: g.allows, stack: true, title: g.allows,
          on: granted.includes(g.operation), warn: true, refused: !!unsettled,
          pick: () => { const next = toggleGrant(who, g.operation, cat!, held); if (next) onChange(next) } })),
        extra: <>{reread}<p className="fc-ops-why fc-ops-pad">{GOVERNED_TIP}</p></>,
      }),
    })
    /* WHERE IT RUNS (E-16). */
    rows.push({
      key: 'node', label: 'Runs on', title: NODE_TIP, changed: who.node ? 'yes' : undefined,
      value: nodeWords(who.node, nodes),
      fly: () => ({
        title: 'Runs on',
        notice: security.error ? { text: 'Linked nodes could not be read', why: security.error } : null,
        opts: [
          { key: '', name: 'Where Mentis places it', note: 'nothing chosen', on: !who.node, pick: () => choose({ ...who, node: undefined }) },
          { key: LOCAL_NODE, name: 'This machine', note: "the server's own", on: who.node === LOCAL_NODE, pick: () => choose({ ...who, node: LOCAL_NODE }) },
          ...nodes.map((n) => {
            const said = nodeNote(n)
            return { key: n.node!, name: n.label || n.node!, note: said.note, off: said.off, title: [`${n.label} (${n.node})`, n.build_differs].filter(Boolean).join(': '),
              on: who.node === n.node, pick: () => choose({ ...who, node: n.node! }) }
          }),
        ],
        extra: <p className="fc-ops-why fc-ops-pad">{NODE_TIP}</p>,
      }),
    })
    /* THE WORK'S REPOSITORY (E-2). */
    const repoBad = repoTyped.trim() !== '' && repositoryOf(repoTyped) === null
    rows.push({
      key: 'repository', label: 'Repository', title: who.repository ?? REPOSITORY_TIP, changed: who.repository ? 'yes' : undefined,
      value: who.repository ?? 'Not said',
      fly: () => ({
        title: 'Repository', opts: [],
        extra: <div className="fc-ops-within">
          <input type="text" className="fc-sarea" value={repoTyped} aria-label="the Work's repository, an absolute directory" autoFocus spellCheck={false}
            placeholder="An absolute directory, e.g. C:\Work\project"
            onChange={(ev) => { setRepoTyped(ev.target.value); onChange({ ...who, repository: repositoryOf(ev.target.value) ?? undefined }) }} />
          {repoBad && <p className="fc-ops-why">Not an absolute directory: nothing is sent until it is one.</p>}
          <p className="fc-ops-why">{REPOSITORY_TIP}</p>
        </div>,
      }),
    })
  }
  /* -- THE PERMISSION ROWS, THE SAME ONES EITHER WAY ----------------------
     Named work and ordinary Ask Mentis choose Permission Mode, the task's
     workspaces, the optional categories and the side-work permission from
     this one piece of code. Two readings of "what this work may do" is
     exactly how the one shown and the one sent come to disagree. */
  if (ask || who.dispatch) {
    const modeWords = (m: string) => (CONSENT_MODES.find((x) => x.mode === m)?.words ?? 'Ask for permission').replace(/ \(.*\)$/, '')
    const shownMode = shownAs<string>(decidedOn(who, 'consent'), c?.mode ?? 'ask', inherited?.consentMode, modeWords, inherited?.number)
    const consentMode = shownMode.value
    rows.push({
      key: 'consent', label: 'Permission Mode', title: CONSENT_TIP, changed: consentMode !== 'ask' ? 'warn' : undefined,
      value: shownMode.says,
      fly: () => ({
        title: 'Permission Mode',
        opts: CONSENT_MODES.map((m) => {
          const [, name, note] = /^(.*?)(?: \((.*)\))?$/.exec(m.words) ?? [m.words, m.words, undefined]
          return { key: m.mode, name, note: note ?? (m.mode === 'ask' ? 'the default' : m.mode === 'all' ? 'nothing is asked' : undefined),
            title: m.mode === 'all' ? APPROVE_ALL_RISK : CONSENT_TIP, warn: m.mode === 'all', on: consentMode === m.mode,
            pick: () => {
              const next = decided({ ...who, consent: m.mode === 'ask' ? undefined : { mode: m.mode as 'task' | 'deny' | 'all', workspaces: workspacesOf(typed), extra: c?.extra } }, 'consent')
              /* Approve All stays open on its risk, which is said wherever it is chosen. */
              if (m.mode === 'all') onChange(next); else choose(next)
            } }
        }),
        extra: c?.mode === 'all' ? <p className="fc-ops-risk" role="alert">{APPROVE_ALL_RISK}</p> : null,
      }),
    })
    if (c) {
      const dirs = c.workspaces.length
      const bad = notAbsolute(c.workspaces)
      rows.push({
        key: 'within', label: 'Within', changed: dirs ? 'yes' : undefined,
        value: dirs ? `${dirs} director${dirs === 1 ? 'y' : 'ies'}` : ask ? "the request's repository" : who.repository ? 'the repository only' : 'no directory yet',
        title: c.workspaces.join('\n') || (!ask && !who.repository ? 'No directory is approved: set the Repository, or add directories here, or every operation in one is asked.' : undefined),
        fly: () => ({
          title: 'Within', opts: [],
          extra: <div className="fc-ops-within">
            <textarea className="fc-sarea" rows={4} value={typed} aria-label="the task's workspaces, absolute directories" autoFocus
              placeholder="Absolute directories, one per line. The request's repository is always included."
              onChange={(ev) => { setTyped(ev.target.value); onChange(decided({ ...who, consent: { ...c, workspaces: workspacesOf(ev.target.value) } }, 'consent')) }} />
            {bad.length > 0 && <p className="fc-ops-why">Not an absolute directory: {bad.join(', ')}</p>}
          </div>,
        }),
      })
    }
    if (c?.mode === 'task') {
      rows.push({
        key: 'also', label: 'Also', changed: c.extra?.length ? 'yes' : undefined, value: c.extra?.length ? c.extra.join(', ') : 'nothing more',
        fly: () => ({
          title: 'Also',
          opts: OPTIONAL.map((x) => {
            const on = !!c.extra?.includes(x)
            return { key: x, name: x, on, title: `Count ${x} as routine for this task; read, edit, test, build, run and git always are`,
              pick: () => {
                const extra = on ? c.extra!.filter((y) => y !== x) : [...(c.extra ?? []), x]
                onChange(decided({ ...who, consent: { ...c, extra: extra.length ? extra : undefined } }, 'consent'))
              } }
          }),
        }),
      })
    }
    const depth = (v: number | 'unrestricted' | undefined) => gravityWords(followUpOf(v))
    const side = inherited
      ? shownAs<number | 'unrestricted' | 'ask'>(decidedOn(who, 'followUp'), who.followUp ?? 'ask', inherited.followUp ?? 'ask',
        (v) => depth(v === 'ask' ? undefined : v), inherited.number)
      : { value: who.followUp ?? 'ask', says: depth(who.followUp) }
    rows.push({
      key: 'gravity', label: 'Side work', title: GRAVITY_TIP, changed: side.value !== 'ask' ? 'yes' : undefined, value: side.says,
      fly: () => ({
        title: 'Side work',
        opts: ([undefined, 1, 2, 'unrestricted'] as const).map((v) => ({ key: String(v), name: depth(v), title: GRAVITY_TIP,
          on: side.value === (v ?? 'ask'), pick: () => choose(decided({ ...who, followUp: v }, 'followUp')) })),
      }),
    })
  }
  if (who.dispatch && !ask && modes) {
    const eff = effectiveExecution(who, w.runtime, info)
    const shown: ExecutionMode | undefined = asking ? 'unrestricted-host' : eff?.mode
    const pickMode = (m: ExecutionMode) => {
      const can = availability(modes, m)
      if (!can.ok) { setExecWhy(`${EXECUTION_WORDS[m]}: ${can.why}`); return }
      setExecWhy(null)
      if (m === 'unrestricted-host') { if (!(eff?.mode === m && ackIsCurrent(who, info))) setAsking(true); else close(); return }
      setAsking(false)
      choose(chooseExecution(who, m, modes))
    }
    rows.push({
      key: 'execution', label: 'Execution Mode', title: EXECUTION_TIP,
      changed: eff?.source === 'selected' ? (eff.mode === 'unrestricted-host' ? 'warn' : 'yes') : undefined,
      value: eff ? EXECUTION_WORDS[eff.mode] : '',
      fly: () => ({
        title: 'Execution Mode', of: w.runtime ?? undefined,
        opts: EXECUTION_MODES.map((m) => {
          const can = availability(modes, m)
          const st = modes.modes[m]
          return { key: m, name: EXECUTION_WORDS[m], on: shown === m, off: !can.ok, warn: m === 'unrestricted-host' && can.ok,
            note: m === modes.default ? 'default' : can.ok ? st?.mechanism ?? undefined : can.why ?? undefined,
            title: can.ok ? [EXECUTION_WORDS[m], st?.mechanism, st?.permission_enforcement].filter(Boolean).join(' — ') : `${EXECUTION_WORDS[m]}: ${can.why}`,
            pick: () => pickMode(m) }
        }),
        extra: <>
          {asking && (
            <div className="fc-ops-notice" role="alertdialog" aria-label="Unrestricted Host">
              <p>{notice ? notice.text : 'This server gave no notice to accept, so Unrestricted Host cannot be chosen here.'}</p>
              {stale && <p className="fc-ops-why">The notice changed since you accepted it.</p>}
              <div className="fc-ops-acts">
                <button type="button" className="fc-ops-accept" disabled={!notice}
                  onClick={() => { setAsking(false); if (notice) choose(acceptUnrestricted(who, notice.id)) }}>Accept</button>
                <button type="button" className="fc-ops-cancel"
                  onClick={() => { setAsking(false); if (stale) onChange(chooseExecution(who, modes.default, modes)) }}>Cancel</button>
              </div>
            </div>
          )}
          {(execWhy || cleared) && <p className="fc-ops-why" role="status">{execWhy ?? cleared}</p>}
          {!asking && eff?.state?.permission_enforcement && <p className="fc-ops-enforce">{eff.state.permission_enforcement}</p>}
        </>,
      }),
    })
  }
  /* -- WHAT NEW WORK STARTS AT ---------------------------------------------
     One saved configuration, in this browser, for this Brain and this owner
     (permissionDefault.ts). Saving does not change this message; it changes
     what the next fresh one is filled in with. Clearing it is offered only
     where there is something to clear, and what the browser would not keep
     is said here rather than swallowed. */
  if (preference && (ask || who.dispatch)) {
    const p = preference
    rows.push({
      key: 'default', label: 'Default', sep: true, title: DEFAULT_LIMITS,
      changed: p.state === 'unreadable' ? 'warn' : undefined,
      value: p.state === 'saved' ? (p.matches ? 'These, for new Work' : 'Other selections saved')
        : p.state === 'unreadable' ? 'Saved, unreadable' : 'Nothing saved',
      fly: () => ({
        title: 'Default for new Work',
        opts: [
          { key: 'save', name: p.state === 'saved' ? 'Save these instead' : 'Save these for new Work',
            note: 'permissions only', title: DEFAULT_SCOPE_WHY, on: p.state === 'saved' && p.matches, pick: p.save },
          ...(p.state === 'none' ? [] : [{ key: 'clear', name: 'Save nothing: ask me each time', note: 'clears what is saved', on: false, pick: p.clear }]),
        ],
        extra: <>
          <p className="fc-ops-why fc-ops-pad">{DEFAULT_SCOPE_WHY}</p>
          <p className="fc-ops-why fc-ops-pad">{DEFAULT_LIMITS}</p>
          {p.why && <p className="fc-ops-risk" role="alert">{p.why}</p>}
        </>,
      }),
    })
  }

  function pickRuntime(runtime: string | undefined) {
    const next = { ...who, runtime, model: undefined, effort: undefined }
    const fit = fitExecution(next, whereOf(next, declared).runtime, info)
    setCleared(fit.cleared)
    choose(fit.who)
  }

  const shownRow = rows.find((r) => r.key === open)
  const fly = shownRow?.fly() ?? null
  const needle = q.trim().toLowerCase()
  const opts = fly ? (fly.filter && needle ? fly.opts.filter((o) => o.key !== '' && fly.filter!.match(o, needle)) : fly.opts) : []
  const counted = fly?.opts.filter((o) => o.key !== '').length ?? 0
  const matched = opts.filter((o) => o.key !== '').length

  /* A row that is no longer offered (the runtime was cleared, so no model)
     takes its pull-out with it. */
  useEffect(() => { if (open && !shownRow) close(null) })

  /* PLACING THE PULL-OUT: at its row's top, clamped to the list's bottom,
     beside the list where the window has room, over it where it has not. */
  useLayoutEffect(() => {
    const el = flyBox.current
    const row = open ? rowsAt.current[open] : null
    const panel = el?.offsetParent as HTMLElement | null
    if (!el || !row || !panel) return
    const measure = () => {
      const p = panel.getBoundingClientRect(), r = row.getBoundingClientRect()
      const h = el.offsetHeight
      const top = Math.round(Math.max(8 - p.top, Math.min(r.top - p.top, p.height - h)))
      const beside = p.left >= FLY_WIDTH - FLY_OVERLAP + 8
      setPlace((was) => (was && was.top === top && was.beside === beside ? was : { top, beside }))
    }
    measure()
    const watch = new ResizeObserver(measure)
    watch.observe(el)
    window.addEventListener('resize', measure)
    return () => { watch.disconnect(); window.removeEventListener('resize', measure) }
  }, [open, opts.length])

  /* Focus: the first row on opening; the filter, else the ticked option, on a pull-out. */
  useEffect(() => { rowsAt.current[open ?? rows[0].key]?.focus() }, []) // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (!open || !flyBox.current) return
    const box = flyBox.current
    const target = box.querySelector<HTMLElement>('input, textarea') ?? box.querySelector<HTMLElement>('[aria-checked="true"]') ?? box.querySelector<HTMLElement>('[role="menuitemradio"], [role="menuitemcheckbox"], [role="menuitem"]')
    target?.focus()
  }, [open])

  /* ESC CLOSES THE PULL-OUT FIRST. Float closes the whole panel on Escape from
     a document capture listener; this one is on the window, which hears the
     key before the document does, so it can take it while a pull-out is open. */
  useEffect(() => {
    if (!open) return
    const key = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return
      e.preventDefault(); e.stopPropagation()
      if (asking) { setAsking(false); return }
      close()
    }
    window.addEventListener('keydown', key, true)
    return () => window.removeEventListener('keydown', key, true)
  })

  const rowKeys = (e: React.KeyboardEvent<HTMLUListElement>) => {
    /* THE ROW AND ITS BUTTON TRAVEL TOGETHER. A row no longer offered (no
       model, because the runtime was cleared) leaves a null ref behind, so
       indexing `rows` by a position in the button list opened the wrong
       setting; the pair is carried instead. */
    const all = rows.flatMap((r) => { const b = rowsAt.current[r.key]; return b ? [[r, b] as const] : [] })
    const at = all.findIndex(([, b]) => b === document.activeElement)
    if (at < 0) return
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault()
      all[(at + (e.key === 'ArrowDown' ? 1 : -1) + all.length) % all.length][1].focus()
    } else if (e.key === 'ArrowRight') {
      e.preventDefault()
      const k = all[at][0].key
      if (open !== k) toggle(k)
    }
  }
  const optKeys = (e: React.KeyboardEvent<HTMLElement>) => {
    const box = e.currentTarget
    const all = [...box.querySelectorAll<HTMLElement>('[role="menuitemradio"], [role="menuitemcheckbox"], [role="menuitem"]')]
    const field = box.querySelector<HTMLInputElement>('input')
    const at = all.indexOf(document.activeElement as HTMLElement)
    if (e.key === 'ArrowLeft' && document.activeElement?.tagName !== 'INPUT' && document.activeElement?.tagName !== 'TEXTAREA') { e.preventDefault(); close(); return }
    if (e.key === 'Enter' && document.activeElement === field) { e.preventDefault(); all[0]?.click(); return }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return
    if (document.activeElement?.tagName === 'TEXTAREA') return
    if (!all.length) return
    e.preventDefault()
    const next = e.key === 'ArrowDown' ? (at < 0 ? 0 : Math.min(all.length - 1, at + 1)) : at <= 0 ? -1 : at - 1
    if (next < 0) (field ?? all[0]).focus()
    else all[next].focus()
  }

  const footSaid = !modes && cleared ? cleared : null
  /* THE PULL-OUT IS A SIBLING OF THE LIST, NOT A CHILD OF IT. The list clips
     its own box (`.fc-ops { overflow: hidden }`) to keep its rows inside its
     rounded corners -- and a pull-out drawn BESIDE the list lies almost
     entirely outside that box, so as a child it was clipped away to its 10px
     overlap. Found in the browser at a window wide enough for the pull-out to
     fit beside the list, which is the ordinary case; the narrow fallback,
     drawn over the list, was inside the box and looked right. Both are
     positioned against the Float, which is the positioned ancestor either
     way, so the measured geometry is unchanged. */
  return (
    <>
    <div className="fc-ops" data-rows={rows.length} data-ask={ask || undefined}>
      <header className="fc-ops-head">
        <h2>{ask ? 'Permissions' : 'Operations'} <span>· {who.alias}</span></h2>
        <button type="button" className="fc-ops-close" aria-label={ask ? 'Close Permissions' : 'Close Operations'} onClick={onClose}>×</button>
      </header>
      <ul ref={list} className="fc-ops-set" aria-label={ask ? `Permissions for ${who.alias}` : `Operations for ${who.alias}`} onKeyDown={rowKeys}>
        {rows.map((r) => (
          <li key={r.key} className={r.sep ? 'sep' : undefined}>
            <button type="button" ref={(b) => { rowsAt.current[r.key] = b }} className="fc-ops-row" data-row={r.key}
              data-changed={r.changed} data-open={open === r.key || undefined} aria-haspopup="true" aria-expanded={open === r.key}
              title={r.title} onClick={() => toggle(r.key)}>
              <span className="fc-ops-l">{r.label}</span>
              <span className="fc-ops-v">{r.value}</span>
              <span className="fc-ops-c" aria-hidden="true">›</span>
            </button>
          </li>
        ))}
      </ul>
      {footSaid
        ? <p className="fc-ops-foot fc-ops-said" role="status" title={footSaid}>{footSaid}</p>
        : <p className="fc-ops-foot"><span>↑↓ move</span><span>→ open</span><span>Esc back to writing</span></p>}
    </div>
      {fly && shownRow && (
        <aside ref={flyBox} className={'fc-ops-fly' + (place && !place.beside ? ' fc-ops-over' : '')} aria-label={fly.title}
          style={{ top: place?.top ?? 0, visibility: place ? undefined : 'hidden' }} onKeyDown={optKeys}>
          <header className="fc-ops-flyhead">{fly.title}{fly.of && <span className="fc-ops-of">{fly.of}</span>}</header>
          {fly.notice && <p className="fc-ops-why fc-ops-pad fc-ops-notice-line" role="status" title={fly.notice.why}>{fly.notice.text}</p>}
          {fly.why ? <p className="fc-ops-why fc-ops-pad">{fly.why}</p> : <>
            {fly.filter && (
              <label className="fc-ops-filter">
                <input type="text" value={q} placeholder={fly.filter.placeholder} aria-label={fly.filter.label} spellCheck={false}
                  onChange={(e) => setQ(e.target.value)} />
                <span className="fc-ops-n" aria-live="polite">{needle ? `${matched} of ${counted}` : counted}</span>
              </label>
            )}
            {opts.length > 0 && (
              <ul className={'fc-ops-olist' + (fly.filter ? ' tall' : '')} role="menu" aria-label={fly.title}>
                {opts.map((o, i) => (
                  <li key={o.key || '(unset)'}>
                    {/* the heading only where this option begins a new group,
                        so a filtered list keeps the headings it still has */}
                    {o.group && o.group !== opts[i - 1]?.group && (
                      <p className="fc-ops-ogrp" role="presentation">{o.group}</p>
                    )}
                    {/* THE DEFAULT ROW'S OPTIONS ARE ACTS, NOT A CHOICE
                        BETWEEN STATES: saving and clearing do something, so
                        they are plain menu items and claim no checked state. */}
                    <button type="button" role={shownRow.key === 'default' ? 'menuitem' : shownRow.key === 'also' || shownRow.key === 'governed' ? 'menuitemcheckbox' : 'menuitemradio'}
                      aria-checked={shownRow.key === 'default' ? undefined : o.on}
                      className={'fc-ops-o' + (o.on ? ' on' : '') + (o.off ? ' off' : '') + (o.warn ? ' warn' : '') + (o.stack ? ' stack' : '')}
                      title={o.title ?? o.note} onClick={o.pick} disabled={o.refused} aria-disabled={o.refused || undefined}>
                      <span className="fc-ops-tick" aria-hidden="true">{o.on ? '✓' : ''}</span>
                      <span className="fc-ops-on">{o.name}</span>
                      <span className="fc-ops-note">{o.note ?? ''}</span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
            {fly.filter && needle && matched === 0 && <p className="fc-ops-why fc-ops-pad">Nothing matches “{q.trim()}”.</p>}
          </>}
          {fly.extra}
        </aside>
      )}
    </>
  )
}
