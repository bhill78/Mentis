"""Operations correctness in the real app, headless Edge: what the node units cannot render.

Run against any Mentis server whose UI is this build (it never writes: every non-GET is aborted):
    python apps/fluid-web/tests/ops_correctness_browser.py --base http://127.0.0.1:8796 --out <dir>

The board snapshot and work-detail reads are answered by this script (synthetic, deterministic),
so the checks do not depend on the Brain behind the server. Everything else is the real app.

Checks (REMOVED-TESTS-COVERAGE.md I1/I3/I7/I9, R9, N3/N4, and D9/D10/D11):
- the inspector is a bounded slide-over (never a full-screen sheet) and the board stays visible;
  with nothing inspected there is no inspector;
- answered and open decisions are labelled differently;
- a failed detail read says so ("read failed"), distinct from a record with nothing in it;
- load-harness Work is hidden by default with its count, and the control reveals it;
- Shift-click on a rail board marker opens it beside;
- one board request per mount (no duplicate);
- the server's warnings are shown; a 503 Busy is explained and pauses auto-refresh; Resume reads.
"""
import argparse
import copy
import json
from pathlib import Path
from playwright.sync_api import sync_playwright

parser = argparse.ArgumentParser()
parser.add_argument('--base', required=True)
parser.add_argument('--out', type=Path, required=True)
parser.add_argument('--browser', default='msedge')
args = parser.parse_args()
OUT = args.out
OUT.mkdir(parents=True, exist_ok=True)
checks = 0
notes = []


def check(value, message, evidence=None):
    global checks
    notes.append({'check': message, 'ok': bool(value), 'evidence': evidence})
    assert value, f'{message} :: {evidence}'
    checks += 1
    print(f'PASS {checks}: {message}', flush=True)


def item(i, **extra):
    base = {'expectation': i, 'title': f'Work {i}', 'column': 'in_development', 'column_reason': 'fixture',
            'wait_category': 'active_execution', 'wait_label': 'Active', 'waiting_for': None, 'stage': 'building',
            'group': 'in_flight', 'state_duration': {'seconds': 120, 'basis': 'last_activity_at'},
            'is_stale_work': False, 'workflows': [], 'agents': ['Builder'], 'owner': 'Builder',
            'origin': {'conversation': 'ent-fixtureconv', 'conversation_name': 'Fixture conversation'},
            'is_load_harness': False, 'is_test_marked': False, 'detail': None}
    base.update(extra)
    return base


SNAPSHOT = {
    'meta': {'fetched_at': '2026-12-07T12:00:00Z', 'instance_id': 'fixture', 'instance_name': 'Fixture Brain',
             'brain_id': 'fixture', 'brain_name': 'Fixture Brain', 'instance_reachable': True, 'window': '48h',
             'warnings': ['Auxiliary metadata is capped at 500 rows; use native conversation/participant lists for the remainder'],
             'limitations': ['Fixture'], 'server': {'release': '20261207-fixture'},
             'load_test_guard': {'paused': False, 'should_pause': False, 'reasons': []},
             'pagination': {'open_total': 5, 'open_returned': 5, 'open_omitted': 0, 'history_total': 1, 'history_returned': 1}},
    'mentis': {'items': [
        item('opr-dec', title='Work with decisions', wait_category='owner_intervention', wait_label='Needs Owner',
             waiting_for='Ship the fixture now?', column='awaiting_review', group='needs_you'),
        item('opr-fail', title='Work whose detail read fails'),
        item('opr-empty', title='Work with nothing recorded', wait_category='queued_parked', column='pending', stage='not_started'),
        item('opr-lh1', title='[R11 LOAD] harness one', is_load_harness=True),
        item('opr-lh2', title='[R11 LOAD] harness two', is_load_harness=True),
        item('opr-done', title='Finished work', wait_category='completed_ended', column='completed', group='completed', stage='ended'),
    ], 'conversations': [{'id': 'ent-fixtureconv', 'name': 'Fixture conversation', 'work_count': 6}],
        'needs_you_hygiene': None, 'machines_inventory': {'machines': []}},
}
DETAIL = {
    'opr-dec': {'expectation': 'opr-dec', 'title': 'Work with decisions', 'decisions': [
        {'expectation': 'opr-d1', 'question': 'Which base branch?', 'answered': True},
        {'expectation': 'opr-d2', 'question': 'Ship the fixture now?', 'answered': False}]},
    'opr-empty': {'expectation': 'opr-empty', 'title': 'Work with nothing recorded'},
}
state = {'board': 'ok', 'board_requests': 0, 'blocked': []}


def board(route, request):
    state['board_requests'] += 1
    if state['board'] == 'busy':
        return route.fulfill(status=503, content_type='application/json',
                             body=json.dumps({'kind': 'Busy', 'error': 'Mentis is busy; try again shortly.'}))
    return route.fulfill(status=200, content_type='application/json', body=json.dumps(SNAPSHOT))


def work(route, request):
    wid = request.url.rsplit('/', 1)[-1].split('?')[0]
    if wid == 'opr-fail':
        return route.fulfill(status=500, content_type='application/json', body=json.dumps({'error': 'fixture failure'}))
    return route.fulfill(status=200, content_type='application/json', body=json.dumps(DETAIL.get(wid, {'expectation': wid})))


def guard(route, request):
    if request.method not in ('GET', 'HEAD', 'OPTIONS'):
        state['blocked'].append(f'{request.method} {request.url[:160]}')
        return route.abort()
    return route.continue_()


with sync_playwright() as pw:
    browser = pw.chromium.launch(channel=args.browser, headless=True)
    ctx = browser.new_context(viewport={'width': 1440, 'height': 900})
    ctx.route('**/*', guard)
    ctx.route('**/fluid/api/operations/board*', board)
    ctx.route('**/api/work/opr-*', work)
    page = ctx.new_page()
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)[:300]))
    page.goto(args.base.rstrip('/') + '/?operations=1', wait_until='domcontentloaded', timeout=60000)
    page.wait_for_selector('.q-card', timeout=60000)
    page.wait_for_timeout(1500)
    check(state['board_requests'] == 1, 'one board request per mount (no duplicate)', state['board_requests'])
    page.screenshot(path=str(OUT / 'b01-board.png'))

    # D11: the server's warnings are shown.
    notes_text = page.locator('[data-ops-warnings]').inner_text()
    check('Read API notes: Auxiliary metadata is capped at 500 rows' in notes_text, 'server warnings banner', notes_text)
    # D5 #1: freshness pill and release.
    check(page.locator('.q-ops-release').inner_text() == '20261207-fixture', 'release shown in the top bar')

    # R9: load-harness hidden by default, counted, and revealable.
    ids = lambda: page.eval_on_selector_all('.q-card[data-inspect]', 'els => els.map(e => e.dataset.inspect)')
    check(not any(i.startswith('opr-lh') for i in ids()), 'load-harness Work hidden by default', ids())
    label = page.locator('.q-ops-harness').inner_text()
    check('Hide load-harness (2)' in label, 'Hide (N) shows the load-harness count', label)
    check('2 load-harness' in page.locator('[data-board-notes]').inner_text(), 'the board says how many it hides')
    page.locator('.q-ops-harness input').uncheck()
    page.wait_for_timeout(300)
    check(not any(i.startswith('opr-lh') for i in ids()), "the default board's own setting still hides them")
    # The board's own setting (browser storage only, through the real editor) then reveals them.
    page.locator('[data-edit-board]').first.click()
    page.get_by_role('checkbox', name='Hide load-harness', exact=True).uncheck()
    page.get_by_role('button', name='Save Projection').click()
    page.wait_for_timeout(500)
    check(sorted(i for i in ids() if i.startswith('opr-lh')) == ['opr-lh1', 'opr-lh2'], 'with both controls off, load-harness Work is revealed', ids())
    page.screenshot(path=str(OUT / 'b01b-harness-revealed.png'))
    page.locator('.q-ops-harness input').check()
    page.wait_for_timeout(300)
    check(not any(i.startswith('opr-lh') for i in ids()), 'the strip control hides them again on every board')

    # I3: nothing inspected, no inspector; the board keeps its width.
    check(page.locator('.q-inspector').count() == 0, 'no inspector while nothing is inspected')
    board_w = page.locator('.q-ops-board').first.bounding_box()['width']

    # I1 + I7: bounded slide-over; answered vs open decisions.
    page.locator('.q-card[data-inspect="opr-dec"]').click()
    page.wait_for_selector('.q-inspector', timeout=10000)
    page.wait_for_selector('.q-insp-state[data-state="answered"]', timeout=10000)
    box = page.locator('.q-inspector').bounding_box()
    check(box['width'] <= 440 and box['width'] < 1440 * 0.5, 'inspector is bounded (never a full-screen sheet)', box)
    check(page.locator('.q-inspector').get_attribute('aria-modal') == 'false', 'inspector is non-modal')
    visible_card = page.locator('.q-card[data-inspect="opr-fail"]').bounding_box()
    check(visible_card is not None and visible_card['x'] + visible_card['width'] <= box['x'] + 1, 'the board stays visible beside it', [visible_card, box])
    check(abs(page.locator('.q-ops-board').first.bounding_box()['width'] - board_w) < 2, 'the board is not resized by the slide-over')
    answered = page.locator('.q-insp-state[data-state="answered"]').inner_text()
    opened = page.locator('.q-insp-state[data-state="owner"]').inner_text()
    check(answered == 'Answered' and opened == 'Open Decision', 'answered and open decisions are labelled differently', [answered, opened])
    rows = page.locator('.q-insp-row').all_inner_texts()
    check(any('Which base branch?' in r and 'Answered' in r for r in rows) and any('Ship the fixture now?' in r and 'Open Decision' in r for r in rows), 'each decision carries its own state', rows)
    page.screenshot(path=str(OUT / 'b02-inspector-decisions.png'))
    page.keyboard.press('Escape')
    page.wait_for_timeout(300)

    # I9: failed read vs nothing recorded.
    page.locator('.q-card[data-inspect="opr-fail"]').click()
    page.wait_for_selector('.q-insp-error', timeout=10000)
    fail_text = page.locator('.q-inspector').inner_text()
    check('Could not load work detail' in fail_text and 'Detail unavailable (read failed)' in fail_text, 'a failed read says it failed', fail_text[:400])
    check('None recorded.' not in fail_text, 'a failed read is not shown as nothing recorded')
    page.screenshot(path=str(OUT / 'b03-inspector-failed.png'))
    page.keyboard.press('Escape')
    page.wait_for_timeout(300)
    page.locator('.q-card[data-inspect="opr-empty"]').click()
    page.wait_for_function("() => !document.querySelector('.q-inspector-body[aria-busy=\"true\"]')", timeout=10000)
    empty_text = page.locator('.q-inspector').inner_text()
    check('None recorded.' in empty_text and 'read failed' not in empty_text and 'Could not load' not in empty_text, 'nothing recorded is said as such, not as a failure', empty_text[:400])
    page.keyboard.press('Escape')
    page.wait_for_timeout(300)

    # Empty filtered board explanation.
    page.locator('input[aria-label="Search Operations"]').fill('zz-nothing-matches')
    page.wait_for_timeout(700)
    why = page.locator('[data-board-notes]').inner_text()
    check('None of the 6 Work item(s) in this snapshot match this projection' in why, 'an empty board explains itself', why)
    page.screenshot(path=str(OUT / 'b04-empty-board.png'))
    page.locator('input[aria-label="Search Operations"]').fill('')
    page.wait_for_timeout(700)

    # Shift-click opens beside.
    panes_before = page.locator('.q-pane').count()
    page.locator('.q-markers-right .q-marker').nth(1).click(modifiers=['Shift'])
    page.wait_for_timeout(500)
    check(page.locator('.q-pane').count() == panes_before + 1, 'Shift-click on a board marker opens it beside', [panes_before, page.locator('.q-pane').count()])
    page.screenshot(path=str(OUT / 'b05-shift-beside.png'))

    # D10: a Busy read is explained and pauses auto-refresh; Resume reads again.
    state['board'] = 'busy'
    page.get_by_role('button', name='Refresh', exact=True).click()
    page.wait_for_selector('[data-ops-auto-paused]', timeout=10000)
    failed = page.locator('[data-ops-read-failed]').inner_text()
    check('HTTP 503' in failed and 'Mentis is busy; try again shortly.' in failed, "the server's Busy words are shown", failed)
    check('Showing the last snapshot' in failed, 'the last snapshot is kept and called possibly stale', failed)
    check(page.locator('.q-card').count() > 0, 'the board still shows the last data')
    check('Paused' in page.locator('.q-countdown').first.inner_text(), 'auto-refresh paused')
    page.screenshot(path=str(OUT / 'b06-busy-paused.png'))
    state['board'] = 'ok'
    before = state['board_requests']
    page.locator('[data-ops-auto-paused] button').click()
    page.wait_for_function("() => !document.querySelector('[data-ops-auto-paused]')", timeout=10000)
    page.wait_for_function("() => !document.querySelector('[data-ops-read-failed]')", timeout=15000)
    check(state['board_requests'] == before + 1, 'Resume reads again at once', [before, state['board_requests']])
    check(page.locator('[data-ops-read-failed]').count() == 0, 'a good read clears the failure')
    check(not state['blocked'], 'nothing was written', state['blocked'])
    check(not errors, 'no page errors', errors)
    browser.close()

(OUT / 'ops_correctness_browser.json').write_text(json.dumps({'checks': checks, 'notes': notes}, indent=1), encoding='utf-8')
print(f'ops_correctness_browser: {checks} passed, 0 failed')
