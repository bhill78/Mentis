"""B0 probe: harvest the REAL data of the owner's Space Magnet off the deployed
TEST candidate (http://127.0.0.1:8780), read-only.

It drives the served interface with a headless browser exactly as the owner's
own browser would, and records every JSON payload the APP ITSELF fetches
(page.on('response')) -- it issues no API call of its own. Nothing is written
to TEST: no declare, no collect, no save, no refresh press.

    python docs/design/magnet-b0-interaction/scripts/probe_live_space.py

Output: evidence/live-space-payloads.json, evidence/live-space-dom.json and
reference screenshots under evidence/live/.
"""
import argparse
import json
import sys
from pathlib import Path

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parent.parent
p = argparse.ArgumentParser()
p.add_argument('--base', default='http://127.0.0.1:8780')
p.add_argument('--magnet', default='mag-265878e92e5c987c')
p.add_argument('--name', default='Space missions and astronomy')
p.add_argument('--settle', type=int, default=12000)
args = p.parse_args()

EV = ROOT / 'evidence'
LIVE = EV / 'live'
EV.mkdir(parents=True, exist_ok=True)
LIVE.mkdir(parents=True, exist_ok=True)

payloads = []
notes = []
dom = {}


def main():
    with sync_playwright() as pw:
        browser = pw.chromium.launch(channel='msedge', headless=True)
        context = browser.new_context(viewport={'width': 1500, 'height': 1100},
                                      device_scale_factor=1)
        page = context.new_page()
        page.on('pageerror', lambda e: notes.append('pageerror: ' + str(e)))

        def on_response(resp):
            url = resp.url
            if '/api/' not in url:
                return
            try:
                body = resp.json()
            except Exception:
                return
            payloads.append({'url': url, 'status': resp.status, 'body': body})

        page.on('response', on_response)

        page.goto(args.base + '/quiet2', wait_until='domcontentloaded')
        page.wait_for_timeout(args.settle)
        dom['served_build'] = page.evaluate(
            "() => document.querySelector('meta[name=\\\"mentis-build\\\"]')?.content || null")

        page.locator('[data-open-magnet]:visible').first.click()
        page.wait_for_timeout(1500)
        row = page.get_by_role('option', name=args.name, exact=False).first
        row.wait_for(timeout=90000)
        row.click()
        page.wait_for_timeout(1200)
        page.get_by_role('button', name='Open in current workspace', exact=False).first.click()
        page.wait_for_timeout(8000)

        where = '.q2-magnet-canvas [data-magnet="' + args.magnet + '"]'
        card = page.locator(where + ' .q2-magnet-card')
        if card.count() == 0:
            page.locator(where + ' .q2-magnet-puck').click()
            page.wait_for_timeout(1500)
        try:
            page.get_by_role('button', name='Larger panel', exact=False).first.click()
            page.wait_for_timeout(1500)
        except Exception as exc:
            notes.append('larger panel: NOT REACHED (' + str(exc) + ')')

        # every tab this Magnet actually offers
        tabs = card.get_by_role('tab')
        dom['tabs'] = [tabs.nth(i).inner_text() for i in range(tabs.count())]

        def visit(label, slug, wait=6000):
            try:
                card.get_by_role('tab', name=label, exact=False).first.click()
                page.wait_for_timeout(wait)
                dom['tab_' + slug] = card.inner_text()
                card.screenshot(path=str(LIVE / (slug + '.png')))
                return True
            except Exception as exc:
                notes.append('tab ' + label + ': NOT REACHED (' + str(exc) + ')')
                return False

        for label, slug in [('Summary', 'summary'), ('Sources', 'sources'),
                            ('Perspectives', 'perspectives'), ('Conversation', 'conversation'),
                            ('Records', 'records')]:
            visit(label, slug)

        # the anchored Sources panel, with every button it offers
        try:
            card.get_by_role('button', name='Sources', exact=False).first.click()
            page.wait_for_timeout(8000)
            panel = page.locator('.q2-magnet-sources-anchored')
            if panel.count():
                dom['sources_panel_text'] = panel.inner_text()
                btns = panel.get_by_role('button')
                dom['sources_panel_buttons'] = [btns.nth(i).inner_text().replace('\n', ' ')
                                                for i in range(btns.count())]
                panel.screenshot(path=str(LIVE / 'sources-panel.png'))
        except Exception as exc:
            notes.append('sources panel: NOT REACHED (' + str(exc) + ')')

        # every button and its accessible name, as the live card offers them
        try:
            all_btns = card.get_by_role('button')
            dom['card_buttons'] = [
                {'text': all_btns.nth(i).inner_text().replace('\n', ' ')[:60],
                 'aria': all_btns.nth(i).get_attribute('aria-label'),
                 'title': all_btns.nth(i).get_attribute('title')}
                for i in range(all_btns.count())]
        except Exception as exc:
            notes.append('card buttons: NOT REACHED (' + str(exc) + ')')

        page.screenshot(path=str(LIVE / 'whole-page.png'), full_page=False)
        dom['url'] = page.url
        browser.close()

    (EV / 'live-space-payloads.json').write_text(json.dumps(payloads, indent=2), 'utf-8')
    (EV / 'live-space-dom.json').write_text(json.dumps(dom, indent=2), 'utf-8')
    print(json.dumps({'payload_count': len(payloads),
                      'payload_urls': sorted({q['url'].split('?')[0] for q in payloads}),
                      'dom_keys': sorted(dom.keys()),
                      'tabs': dom.get('tabs'),
                      'notes': notes,
                      'shots': sorted(f.name for f in LIVE.glob('*.png'))}, indent=2))
    return 0


sys.exit(main())
