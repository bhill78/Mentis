/* Owner feedback 2026-12-07 for Operations: settings as Quiet's, shared background with an
   Operations dimming override, the pill's launcher and its side, rail markers with state,
   data boundaries as information, decisions answerable in the inspector, running work with
   an open decision, and the Quiet post's record-based Operations relations. */
import assert from 'node:assert/strict'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import OpsPlace from '../src/quiet2/ops/OpsPlace'
import OpsSettings, { conversationSlot, withConversationReceded } from '../src/quiet2/ops/OpsSettings'
import Card from '../src/quiet2/ops/Card'
import { decisionItemsFor, owedItemsFor, owedRows } from '../src/quiet2/ops/Inspector'
import { filtersShowing, locateStep } from '../src/quiet2/ops/locate'
import { opsPreset, type OpsWorkItem } from '../src/quiet2/ops/contract'
import { defaultProjections } from '../src/quiet2/ops/projections'
import { OPS_LOOK_DEFAULT, readOpsLook } from '../src/quiet2/ops/opsLook'
import { workRelationsOf } from '../src/quiet2/opsRelations'
import type { NeedsItem } from '../src/needsItems'

let checks = 0
const eq = (a: unknown, b: unknown) => { assert.deepEqual(a, b); checks++ }
const ok = (v: unknown, why: string) => { assert.ok(v, why); checks++ }

/* -- the conversation's Restored / Receded setting -------------------------------------------- */
const kc = opsPreset('kanban_conv')
eq(conversationSlot(kc), 'primary')
eq(withConversationReceded(kc, true).recededSlot, 'primary')
eq(withConversationReceded({ ...kc, recededSlot: 'primary' }, false).recededSlot, null)
eq(withConversationReceded({ ...kc, recededSlot: 's1' }, false).recededSlot, 's1') // another pane's recession is left alone
const full = opsPreset('full_kanban')
eq(conversationSlot(full), null)
eq(withConversationReceded(full, true), full) // no conversation pane: nothing to recede
const threeConvS2 = { ...opsPreset('three_col'), primary: 'board:x' as const, surfaces: { s1: 'board:y' as const, s2: 'conv' as const } }
eq(conversationSlot(threeConvS2), 's2')

/* -- Operations' own dimming over the shared background --------------------------------------- */
eq(readOpsLook(null), OPS_LOOK_DEFAULT)
eq(readOpsLook('{"dim":12.4}'), { dim: 12 })
eq(readOpsLook('{"dim":400}'), { dim: 100 })
eq(readOpsLook('{"dim":-3}'), { dim: 0 })
eq(readOpsLook('not json'), OPS_LOOK_DEFAULT)
eq(readOpsLook('{"dim":"soft"}'), OPS_LOOK_DEFAULT)

/* -- Settings: three kinds kept apart, drawn with Quiet's own classes -------------------------- */
const boards = defaultProjections()
const settings = (tab: 'workspace' | 'boards', layout = kc) => renderToStaticMarkup(createElement(OpsSettings, {
  layout, onLayout: () => {}, initialTab: tab, refresh: createElement('p', null, 'REFRESH-CONTROLS'), instances: createElement('p', null, 'INSTANCES'),
  projectionTools: createElement('p', null, 'EXPORT-IMPORT'), projections: boards, onEditProjection: () => {}, onNewProjection: () => {},
}))
const ws = settings('workspace')
ok(ws.includes('class="q2-settings-panel q-ops-settings-panel"'), 'Quiet settings panel class')
ok(ws.includes('class="q2-settings-tabs"') && ws.includes('data-ops-settings-tab="general"') && ws.includes('data-ops-settings-tab="workspace"') && ws.includes('data-ops-settings-tab="boards"'), 'three tabs')
ok(ws.includes('aria-label="Conversation is"') && ws.includes('>Restored<') && ws.includes('>Receded<'), 'conversation restored/receded setting')
ok(ws.includes('aria-label="Background dimming in Operations"'), 'dimming override')
ok(/aria-label="Data refresh"><h2>Data refresh<\/h2><p>REFRESH-CONTROLS/.test(ws), 'auto-refresh under its own Data refresh heading (D13)')
ok(/aria-label="Mentis instances"><h2>Mentis instances<\/h2><p>INSTANCES/.test(ws), 'instances under their own heading')
ok(!ws.includes('Known Data Boundaries') && !ws.includes('EXPORT-IMPORT'), 'boundaries and board tools are not workspace settings')
ok(/aria-label="Conversation is"><button type="button" role="radio" aria-checked="true"[^>]*disabled=""/.test(settings('workspace', full)), 'recede is disabled without a conversation pane')
const bt = settings('boards')
ok(bt.includes('EXPORT-IMPORT') && bt.includes('Configure board Software Delivery') && !bt.includes('REFRESH-CONTROLS'), 'boards tab holds board configuration only')

/* -- the shell: rail markers (D12), the pill and its side (D8), data boundaries as information - */
const place = (layout = full, counts: Record<string, number> = {}) => renderToStaticMarkup(createElement(OpsPlace, {
  brainKey: 'owner-unit', brand: 'Mentis', mode: 'workspace', onMode: () => {}, onExit: () => {}, conversation: () => 'CONV', onOpenConversation: () => {},
  layout, onLayout: () => {}, projections: boards, boardCounts: counts, onNewProjection: () => {}, onEditProjection: () => {},
  settings: createElement('p', null, 'EXPORT-IMPORT'), refreshSettings: createElement('p', null, 'REFRESH'),
  snapshot: { meta: { fetched_at: '2026-12-07T20:00:00Z', instance_id: 'i', instance_name: 'TEST', brain_id: 'b', brain_name: 'B', instance_reachable: true, window: '48h', warnings: [], limitations: ['LIMIT-ONE'] }, mentis: { items: [], conversations: [] } },
}))
const shell = place(full, { 'board-sdlc-default': 5, [boards[1].id]: 0 })
eq((shell.match(/class="q-marker current"/g) ?? []).length, 1)
ok(new RegExp(`aria-label="[^"]*, 0 work" [^>]*data-board-marker="${boards[1].id}"`).test(shell), 'an empty board marker says so (merged rail: correctness markers, owner hook)')
ok(/aria-label="Software Delivery, 5 work, open" aria-current="true" data-board-marker="board-sdlc-default"/.test(shell), 'the open board says it is open, with its count')
ok(shell.includes('data-dock-side="right"'), 'pill at the right with only boards')
ok(shell.includes('aria-label="More: Settings"'), 'the pill reveals Settings, as Quiet’s does')
ok(shell.includes('aria-label="About this data"') && !shell.includes('LIMIT-ONE'), 'boundaries are behind the information button, not in settings')
ok(!shell.includes('Known Data Boundaries'), 'no boundaries heading in the shell')
ok(place(kc).includes('data-dock-side="left"'), 'conversation rightmost: the pill steps left (D8)')
ok(place({ ...kc, side: 'left' }).includes('data-dock-side="right"'), 'conversation on the left: the pill stays right')

/* -- running work with an open decision keeps its place and says so ------------------------- */
const item: OpsWorkItem = { expectation: 'opr-1', title: 'Work', column: 'in_development', column_reason: '', wait_category: 'active_execution', wait_label: 'Active', stage: 'awaiting_owner', state_duration: null, is_stale_work: false, decisions_open: 1 }
const card = (i: OpsWorkItem) => renderToStaticMarkup(createElement(Card, { item: i, onInspect: () => {}, onOpenConversation: () => {} }))
ok(card(item).includes('data-card-decision') && card(item).includes('1 open decision for you'), 'running card shows its decision')
ok(!card({ ...item, wait_category: 'owner_intervention', waiting_for: 'Which release?' }).includes('data-card-decision'), 'a waiting card already says it')
ok(!card({ ...item, decisions_open: 0 }).includes('data-card-decision'), 'no decision, no line')

/* -- the inspector's decisions are Needs You's own items, matched by exact id ---------------- */
const need = (key: string, asks: string[], kind: NeedsItem['kind'] = 'decision') => ({ key, kind, asks, expects: null, form: null, question: null, block: null, anchor: null, post: 'ent-p', post_number: 1, lead: null, conversation: 'ent-c', conversation_name: null, asked_by: 'x', asked_by_name: '@x', because: null, at: null }) as NeedsItem
const needs = [need('a', ['opr-d1']), need('b', ['opr-d2', 'opr-d3']), need('c', ['opr-zz']), need('i', ['opr-d1'], 'input')]
eq(decisionItemsFor(needs, ['opr-d1']).map((i) => i.key), ['a'])
eq(decisionItemsFor(needs, ['opr-d3', 'opr-d1']).map((i) => i.key), ['a', 'b']) // a child request's decision in a form
eq(decisionItemsFor(needs, []), [])
eq(decisionItemsFor(null, ['opr-d1']), [])

/* -- Quiet post -> Work, only from the record's relations ------------------------------------ */
const overview = { items: [
  { expectation: 'opr-t1', title: 'Ship it', agents: ['@Ada', '@Bo'], status_words: 'Building', last_activity_at: '2026-12-07T10:00:00', origin: { turn: 'ent-req', number: 3, conversation: 'ent-c', conversation_name: null }, update_turns: [{ turn: 'ent-upd', number: 9, conversation: 'ent-c', conversation_name: null }] },
  { expectation: 'opr-t2', title: 'Other', origin: { turn: 'ent-req2', number: 4, conversation: 'ent-c', conversation_name: null } },
] } as never
const fact = (id: string, expects: string, extra: object = {}) => ({ id, expects, of: null, of_alias: null, by: 'p', by_alias: '@p', response_present: false, live_execution: false, ...extra })
const t1 = { who: '@Ada, @Bo', status: 'Building', at: '2026-12-07T10:00:00' }
eq(workRelationsOf('ent-req', undefined, overview), [{ work: 'opr-t1', title: 'Ship it', relation: 'request', ...t1 }])
eq(workRelationsOf('ent-upd', undefined, overview), [{ work: 'opr-t1', title: 'Ship it', relation: 'update', ...t1 }])
eq(workRelationsOf('ent-plain', undefined, overview), []) // an ordinary post: nothing
eq(workRelationsOf('ent-req', { addressees: [], expectations: [fact('opr-t1', 'reply')] }, overview).length, 1) // its own request is not doubled
eq(workRelationsOf('ent-del', { addressees: [], expectations: [fact('opr-child', 'reply', { because: 'Review it', of_alias: '@Rev' })] }, overview), [{ work: 'opr-child', title: 'Review it', relation: 'delegation', who: '@Rev', status: 'Open', at: null }])
eq(workRelationsOf('ent-ask', { addressees: [], expectations: [fact('opr-dec', 'decision'), fact('opr-in', 'input'), fact('opr-q', 'reply', { form: 'ent-form' })] }, overview), []) // asks are not Work
eq(workRelationsOf('ent-del', { addressees: [], expectations: [fact('opr-child', 'reply')] }, null), []) // no overview: nothing claimed
const both = { items: [{ expectation: 'opr-a', title: 'A', origin: { turn: 'ent-x' } }, { expectation: 'opr-b', title: 'B', origin: { turn: 'ent-y' }, update_turns: [{ turn: 'ent-x' }] }] } as never
eq(workRelationsOf('ent-x', undefined, both).map((r) => `${r.work}:${r.relation}`), ['opr-a:request', 'opr-b:update']) // several: a chooser

/* -- review round 2 --------------------------------------------------------------------------- */
// F1: everything the owner owes on the Work, any kind, by exact id (the Work itself included)
const kinds = [need('d', ['opr-dec']), need('r', ['opr-req'], 'request'), need('n', ['opr-in'], 'input'), need('x', ['opr-elsewhere'], 'request'), need('self', ['opr-work'], 'request')]
eq(owedItemsFor(kinds, ['opr-dec', 'opr-req', 'opr-in', 'opr-work']).map((i) => i.key), ['d', 'r', 'n', 'self'])
eq(owedItemsFor(kinds, []), [])
eq(owedRows([{ expectation: 'opr-a', expects: 'result' }, { nope: 1 }, null, 'x']), [{ expectation: 'opr-a', expects: 'result' }])
eq(owedRows(null), [])
// F4: two requests on one post are told apart by who carries them
const twice = { items: [{ expectation: 'opr-p', title: 'Same words', agents: ['@Ada'], status_words: 'Ended', origin: { turn: 'ent-z' } }, { expectation: 'opr-q', title: 'Same words', agents: ['@Bo'], status_words: 'Building', origin: { turn: 'ent-z' } }] } as never
const rows2 = workRelationsOf('ent-z', undefined, twice)
ok(rows2.length === 2 && rows2[0].who !== rows2[1].who && rows2[0].status !== rows2[1].status, 'chooser rows carry who and status')
// F2: locate steps, in order
const base = { search: 'zz', participant: '@x', waitFilter: 'review_waiting', window: '48h' as const, hideLoadHarness: true }
const W = (window: string, ids: string[]) => ({ meta: { window, limitations: [] }, mentis: { items: ids.map((expectation) => ({ expectation, is_load_harness: expectation === 'opr-h' })), conversations: [] } }) as never
eq(locateStep('opr-1', null, base, [], false, false), 'wait')
eq(locateStep('opr-1', W('7d', []), base, [], false, false), 'wait') // a read of another window is not this one
eq(locateStep('opr-1', W('48h', []), base, [], false, false), 'window')
eq(locateStep('opr-1', W('all', []), { ...base, window: 'all' }, [], false, false), 'absent')
eq(locateStep('opr-1', W('48h', ['opr-1']), base, [], false, false), 'filters')
eq(locateStep('opr-1', W('48h', ['opr-1']), base, [{ expectation: 'opr-1' } as never], false, false), 'board')
eq(locateStep('opr-1', W('48h', ['opr-1']), base, [{ expectation: 'opr-1' } as never], false, true), 'absent')
eq(locateStep('opr-1', W('48h', ['opr-1']), base, [{ expectation: 'opr-1' } as never], true, false), 'scroll')
eq(filtersShowing(base, { is_load_harness: true } as never), { search: '', participant: '', waitFilter: '', window: '48h', hideLoadHarness: false })
eq(filtersShowing(base, undefined).hideLoadHarness, true)

console.log(`ops_owner_unit: ${checks} passed, 0 failed, 0 skipped, 0 errors`)
