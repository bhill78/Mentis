"""Live-verification fixes (TEST-LIVE-OPS.md D-1..D-3, D-5, D-6, D-8) in the real app, headless Edge.

    python apps/fluid-web/tests/ops_live_browser.py --base http://127.0.0.1:8796 --out <dir>

The board reads are answered by this script (synthetic: Busy, hung or a fixture snapshot), so the
checks do not depend on the Brain behind the server; every non-GET request is aborted.
"""
import argparse
import json
import time
from pathlib import Path
from playwright.sync_api import sync_playwright

parser = argparse.ArgumentParser()
parser.add_argument('--base', required=True)
parser.add_argument('--out', type=Path, required=True)
args = parser.parse_args()
OUT = args.out
OUT.mkdir(parents=True, exist_ok=True)
checks, notes = 0, []


def check(value, message, evidence=None):
    global checks
    notes.append({'check': message, 'ok': bool(value), 'evidence': evidence})
    assert value, f'{message} :: {evidence}'
    checks += 1
    print(f'PASS {checks}: {message}', flush=True)


def item(i, **extra):
    v = {'expectation': i, 'title': f'Work {i}', 'column': 'in_development', 'column_reason': 'fixture', 'wait_category': 'active_execution',
         'wait_label': 'Active', 'stage': 'building', 'group': 'in_flight', 'state_duration': {'seconds': 60, 'basis': 'fixture'},
         'is_stale_work': False, 'workflows': ['Software change'], 'agents': ['Builder'], 'owner': 'Builder',
         'origin': {'conversation': 'ent-fixtureconv', 'conversation_name': 'Fixture conversation'}, 'is_load_harness': False, 'is_test_marked': False}
    v.update(extra)
    return v


def snapshot():
    return {'meta': {'fetched_at': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()), 'instance_id': 'fx', 'instance_name': 'Fixture Brain', 'brain_id': 'fx',
                     'brain_name': 'Fixture Brain', 'instance_reachable': True, 'window': '48h', 'warnings': [], 'limitations': ['Fixture'], 'server': {'release': 'fixture'},
                     'load_test_guard': {'paused': False, 'should_pause': False, 'reasons': []}},
            'mentis': {'items': [item('opr-one'), item('opr-two')], 'conversations': [{'id': 'ent-fixtureconv', 'name': 'Fixture conversation', 'work_count': 2}],
                       'needs_you_hygiene': None, 'machines_inventory': {'machines': []}}}


plan = {'answers': [], 'requests': [], 'blocked': []}


def board(route, request):
    plan['requests'].append(time.time())
    how = plan['answers'].pop(0) if plan['answers'] else 'ok'
    if how == 'busy':
        return route.fulfill(status=503, content_type='application/json', body=json.dumps({'kind': 'Busy', 'error': 'Mentis is busy; try again shortly.'}))
    if how == 'hang':
        return  # never answered: the client's own timeout must handle it
    snap = snapshot()
    if how == 'behind':
        snap['meta']['model'] = {'behind': True, 'why': 'behind', 'changes_behind': 54, 'model_position': '10.100.5', 'record_position': '13.150.6'}
        snap['meta']['warnings'] = ['The record was moving faster than the Work model caught up; this snapshot shows the model as it stands, 54 record change(s) behind the record.']
    return route.fulfill(status=200, content_type='application/json', body=json.dumps(snap))


def guard(route, request):
    if request.method not in ('GET', 'HEAD', 'OPTIONS'):
        plan['blocked'].append(f'{request.method} {request.url[:120]}')
        return route.abort()
    return route.continue_()


def page_for(pw_browser, url, answers):
    plan['answers'] = list(answers)
    plan['requests'] = []
    ctx = pw_browser.new_context(viewport={'width': 1440, 'height': 900})
    ctx.route('**/*', guard)
    ctx.route('**/fluid/api/operations/board*', board)
    p = ctx.new_page()
    p.goto(args.base.rstrip('/') + url, wait_until='domcontentloaded', timeout=60000)
    return ctx, p


with sync_playwright() as pw:
    browser = pw.chromium.launch(channel='msedge', headless=True)

    # D-1 + D-3: the first two reads are Busy: never paused empty, retried by itself, honest words.
    ctx, p = page_for(browser, '/?operations=1', ['busy', 'busy'])
    p.wait_for_selector('[data-ops-status="retrying"]', timeout=30000)
    text = p.locator('[data-ops-status]').inner_text()
    check('Retrying in' in text and 'Mentis is busy' in text, 'a busy first read says it is retrying, with the server words', text)
    check(p.locator('[data-ops-status] button').inner_text() == 'Retry now', 'Retry now offered, not Resume')
    body = p.locator('body').inner_text()
    check('not connected' not in body and 'Current Brain' not in body and 'Offline' not in body, 'no misleading "not connected" / "Current Brain" / "Offline" before the first snapshot')
    check('Busy · retrying' in p.locator('.q-ops-fresh').inner_text(), 'the pill says busy, retrying')
    check('Reading the Operations snapshot' in p.locator('[data-no-snapshot]').first.inner_text(), 'the board says it is reading')
    p.screenshot(path=str(OUT / 'l01-first-read-busy.png'))
    p.wait_for_selector('.q-card', timeout=30000)
    check(len(plan['requests']) == 3, 'retried by itself until a snapshot came (2 busy + 1 ok)', len(plan['requests']))
    check(p.locator('[data-ops-status]').count() == 0, 'live: no status line')
    check('Live' in p.locator('.q-ops-fresh').inner_text(), 'pill Live once read')
    p.screenshot(path=str(OUT / 'l02-recovered.png'))

    # D-6 empty board faint; D-8 Shift-click on an open board focuses it, no duplicate pane.
    idle = p.eval_on_selector_all('.q-markers-right .q-marker', "ms => ms.map(m => [m.getAttribute('data-board-marker'), m.className])")
    check(any('idle' in c for _, c in idle) and not any('idle' in c and 'current' in c for _, c in idle), 'boards with no Work are drawn idle (faint)', idle)
    panes = p.locator('.q-pane').count()
    p.locator('.q-markers-right .q-marker.current').first.click(modifiers=['Shift'])
    p.wait_for_timeout(400)
    check(p.locator('.q-pane').count() == panes, 'Shift-click on the open board does not duplicate it', [panes, p.locator('.q-pane').count()])
    other = p.locator('.q-markers-right .q-marker:not(.current)').first
    other.click(modifiers=['Shift'])
    p.wait_for_timeout(400)
    check(p.locator('.q-pane').count() == panes + 1, 'Shift-click on another board still opens it beside')
    ctx.close()

    # D-2: the Monitor shows the status and its button whenever the source is not live.
    ctx, p = page_for(browser, '/?operations=1&mode=monitor', ['hang'])
    p.wait_for_selector('.q-layout-monitor [data-ops-status="loading"]', timeout=30000)
    p.wait_for_timeout(4500)
    mon = p.locator('.q-layout-monitor [data-ops-status]').inner_text()
    check('Reading the Operations snapshot' in mon and 's)' in mon, 'a slow first read is said on the Monitor, with its age', mon)
    p.wait_for_selector('.q-layout-monitor [data-ops-status="retrying"]', timeout=30000)
    check(p.locator('.q-layout-monitor [data-ops-status] button').inner_text() == 'Retry now', 'after the timeout the Monitor offers Retry now')
    p.screenshot(path=str(OUT / 'l03-monitor-timeout.png'))
    p.locator('.q-layout-monitor [data-ops-status] button').click()
    p.wait_for_function("() => !document.querySelector('.q-layout-monitor [data-ops-status]')", timeout=15000)
    check('Live' in p.locator('.q-mon-top .q-pill-fresh').inner_text(), 'Retry now brings the Monitor live')
    # Pause on the Monitor: the line and Resume are there.
    p.locator('.q-mon-controls button', has_text='Pause').click()
    p.wait_for_selector('.q-layout-monitor [data-ops-status="paused"]', timeout=5000)
    check(p.locator('.q-layout-monitor [data-ops-status] button').inner_text() == 'Resume', 'paused Monitor offers Resume')
    p.screenshot(path=str(OUT / 'l04-monitor-paused.png'))
    ctx.close()

    # Once data exists, a Busy read keeps it and pauses with Resume (unchanged behaviour).
    ctx, p = page_for(browser, '/?operations=1', ['ok'])
    p.wait_for_selector('.q-card', timeout=30000)
    plan['answers'] = ['busy']
    p.get_by_role('button', name='Refresh', exact=True).click()
    p.wait_for_selector('[data-ops-status="failed"]', timeout=10000)
    check(p.locator('.q-card').count() == 2 and p.locator('[data-ops-status] button').inner_text() == 'Resume', 'with data: kept, paused, Resume')
    ctx.close()

    # Review R1: a model read behind the record is never shown as Live, on the pill or the Monitor.
    ctx, p = page_for(browser, '/?operations=1', ['behind'])
    p.wait_for_selector('.q-card', timeout=30000)
    pill = p.locator('.q-ops-fresh').inner_text()
    check(pill.startswith('Behind') and '54' in pill and 'Live' not in pill, 'pill says Behind with the measured lag', pill)
    check('54 record change(s) behind' in p.locator('[data-ops-warnings]').inner_text(), 'the warning carries the measured lag')
    p.screenshot(path=str(OUT / 'l05-model-behind.png'))
    ctx.close()
    ctx, p = page_for(browser, '/?operations=1&mode=monitor', ['behind'])
    p.wait_for_function("() => /Behind/.test(document.querySelector('.q-mon-top .q-pill-fresh')?.textContent || '')", timeout=30000)
    check('Live' not in p.locator('.q-mon-top .q-pill-fresh').inner_text(), 'Monitor pill not Live when behind')
    ctx.close()
    check(not plan['blocked'], 'nothing written', plan['blocked'])
    browser.close()

(OUT / 'ops_live_browser.json').write_text(json.dumps({'checks': checks, 'notes': notes}, indent=1), encoding='utf-8')
print(f'ops_live_browser: {checks} passed, 0 failed')
