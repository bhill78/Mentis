"""Actually declare a new source from inside the Conversation, once.

The point of the correction is that the owner can set a Magnet's source up
WHILE reading, without leaving the Conversation (owner `ent-a87ad04a72b0`).
That is only shown by doing it: this drives the inline form in the Magnet's
Sources popover against the TEST candidate's real Brain and reports what the
door answered.

It declares, and stops there. It does not press Save, so the Magnet's saved
configuration is unchanged; what it leaves behind is one declared web-search
collection, named so that it is obvious what made it.
"""
import argparse
import json
import sys
from pathlib import Path

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parent
p = argparse.ArgumentParser()
p.add_argument('--base', default='http://localhost:5188')
p.add_argument('--out', default='correction-declare')
p.add_argument('--magnet', default='mag-265878e92e5c987c')
p.add_argument('--name', default='Space missions and astronomy')
p.add_argument('--label', default='Declare-inline check 2026-11-28')
p.add_argument('--query', default='lunar lander landing site selection')
p.add_argument('--settle', type=int, default=12000)
args = p.parse_args()

OUT = ROOT / args.out
OUT.mkdir(parents=True, exist_ok=True)
notes, errors, facts, calls = [], [], {}, []


def main():
    with sync_playwright() as pw:
        browser = pw.chromium.launch(channel='msedge', headless=True)
        page = browser.new_context(viewport={'width': 1500, 'height': 1100}).new_page()
        page.on('pageerror', lambda e: errors.append(str(e)))
        page.on('response', lambda r: calls.append({'url': r.url, 'status': r.status})
                if '/api/sources/declare' in r.url else None)
        page.goto(args.base + '/quiet2', wait_until='domcontentloaded')
        page.wait_for_timeout(args.settle)
        page.locator('[data-open-magnet]:visible').first.click()
        page.wait_for_timeout(1500)
        row = page.get_by_role('option', name=args.name, exact=False).first
        row.wait_for(timeout=90000)
        row.click()
        page.wait_for_timeout(1200)
        page.get_by_role('button', name='Open in current workspace', exact=False).first.click()
        page.wait_for_timeout(5000)

        where = '.q2-magnet-canvas [data-magnet="' + args.magnet + '"]'
        card = page.locator(where + ' .q2-magnet-card')
        if card.count() == 0:
            page.locator(where + ' .q2-magnet-puck').click()
            page.wait_for_timeout(1500)
        card.get_by_role('button', name='Sources', exact=False).first.click()
        panel = page.locator('.q2-magnet-sources-anchored')
        panel.get_by_role('button', name='Web search', exact=False).first.wait_for(timeout=90000)
        facts['before_rows'] = panel.locator('.mgd-source').count()
        panel.get_by_role('button', name='Web search', exact=False).first.click()
        page.wait_for_timeout(700)
        form = panel.locator('.q2-magnet-declare')
        form.locator('textarea').first.fill(args.query)
        form.locator('input[type=text]').last.fill(args.label)
        page.wait_for_timeout(300)
        panel.screenshot(path=str(OUT / '01-filled-in.png'))
        notes.append('01-filled-in the query and the name, typed in the Conversation')
        form.get_by_role('button', name='Declare and attach').first.click()
        page.wait_for_timeout(9000)
        panel.screenshot(path=str(OUT / '02-declared.png'))
        notes.append('02-declared what the door answered, said where the press was')
        facts['declare_calls'] = calls
        alert = panel.locator('.q2-magnet-alert')
        facts['refused'] = alert.first.inner_text() if alert.count() else None
        said = panel.locator('[role=status]')
        facts['said'] = [said.nth(i).inner_text() for i in range(said.count())]
        facts['after_rows'] = panel.locator('.mgd-source').count()
        rows = panel.locator('.q2-magnet-sources-anchored-existing .mgd-source b')
        facts['existing_titles'] = [rows.nth(i).inner_text() for i in range(rows.count())]
        facts['still_in_conversation'] = page.locator('.q2-magnet-card').count() > 0
        facts['unsaved_banner'] = panel.get_by_text('Unsaved changes', exact=False).count()
        page.screenshot(path=str(OUT / '03-whole-page.png'))
        notes.append('03-whole-page the Magnet, its Conversation and the popover: nothing navigated')
        (OUT / 'declare.json').write_text(json.dumps(
            {'base': args.base, 'facts': facts, 'notes': notes, 'page_errors': errors}, indent=2), 'utf-8')
        print(json.dumps({'facts': facts, 'notes': notes, 'page_errors': errors}, indent=2), flush=True)
        browser.close()
    return 0


sys.exit(main())
