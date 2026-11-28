"""Photograph the two corrections of this round on the owner's own Magnet
(owner `ent-a87ad04a72b0`).

Not a test. It opens the owner's real Magnet -- "Space missions and astronomy
-- what launched, what was found", which HAS a recorded answer standing against
its kept question, so the Summary headline component actually renders -- and
the inline Sources popover, on this checkout's dev UI with MENTIS_API pointed
at the TEST candidate (http://127.0.0.1:8780). Same collected rows and the same
Brain as TEST; the only difference is the interface under test.

    python correction_shots.py --base http://127.0.0.1:5173 --out correction-shots
"""
import argparse
import json
import sys
from pathlib import Path

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parent
p = argparse.ArgumentParser()
p.add_argument('--base', default='http://127.0.0.1:5173')
p.add_argument('--out', default='correction-shots')
p.add_argument('--magnet', default='mag-265878e92e5c987c')
p.add_argument('--name', default='Space missions and astronomy')
p.add_argument('--settle', type=int, default=12000)
args = p.parse_args()

OUT = ROOT / args.out
OUT.mkdir(parents=True, exist_ok=True)
notes, errors, facts = [], [], {}


def main():
    with sync_playwright() as pw:
        browser = pw.chromium.launch(channel='msedge', headless=True)
        context = browser.new_context(viewport={'width': 1500, 'height': 1100},
                                      device_scale_factor=1)
        page = context.new_page()
        page.on('pageerror', lambda e: errors.append(str(e)))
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
        magnet = page.locator(where)
        if card.count() == 0:
            page.locator(where + ' .q2-magnet-puck').click()
            page.wait_for_timeout(1500)
        try:
            page.get_by_role('button', name='Larger panel', exact=False).first.click()
            page.wait_for_timeout(1500)
        except Exception as exc:
            notes.append('larger panel: NOT REACHED (' + str(exc) + ')')

        def shot(name, note=''):
            page.wait_for_timeout(900)
            target = card if card.count() else magnet
            try:
                target.screenshot(path=str(OUT / (name + '.png')))
            except Exception as exc:
                page.screenshot(path=str(OUT / (name + '.png')))
                notes.append(name + ': full page (' + str(exc) + ')')
            notes.append((name + ' ' + note).strip())

        def tab(label):
            try:
                card.get_by_role('tab', name=label, exact=False).first.click()
                page.wait_for_timeout(2000)
                return True
            except Exception as exc:
                notes.append('tab ' + label + ': NOT REACHED (' + str(exc) + ')')
                return False

        # -- FINDING 2: the Summary headline, on a Magnet that HAS an answer --
        if tab('Summary'):
            page.wait_for_timeout(6000)
            head = card.locator('.q2-magnet-headline')
            facts['headline_present'] = head.count()
            if head.count():
                facts['headline_title'] = card.locator('.q2-magnet-headline-title').first.inner_text()
                has_excerpt = card.locator('.q2-magnet-headline-excerpt').count()
                facts['headline_excerpt'] = (card.locator('.q2-magnet-headline-excerpt').first.inner_text()
                                             if has_excerpt else None)
                facts['headline_icons'] = card.locator('.q2-magnet-headline-meta .q2-magnet-icon').count()
                facts['headline_icon_labels'] = [
                    card.locator('.q2-magnet-headline-meta .q2-magnet-icon').nth(i).get_attribute('aria-label')
                    for i in range(card.locator('.q2-magnet-headline-meta .q2-magnet-icon').count())]
                facts['headline_meta_when'] = card.locator('.q2-magnet-headline-meta .mgd-subtle').first.inner_text()
                facts['title_font_size'] = card.locator('.q2-magnet-headline-title').first.evaluate(
                    "el => getComputedStyle(el).fontSize + ' / ' + getComputedStyle(el).fontWeight")
                facts['excerpt_font_size'] = (card.locator('.q2-magnet-headline-excerpt').first.evaluate(
                    "el => getComputedStyle(el).fontSize + ' / ' + getComputedStyle(el).fontWeight")
                    if has_excerpt else None)
            # the record column's own address control, which this round quiets
            facts['record_text_links'] = card.locator('.q2-magnet-summary .q2-magnet-record .q2-magnet-row-link').count()
            facts['record_icon_links'] = card.locator('.q2-magnet-summary .q2-magnet-record .q2-magnet-row-open').count()
            if facts['record_icon_links']:
                facts['record_icon_label'] = card.locator(
                    '.q2-magnet-record .q2-magnet-row-open').first.get_attribute('aria-label')
            shot('01-summary-headline', 'the headline, its excerpt and the icon footer, on a real recorded answer')
            try:
                head.first.screenshot(path=str(OUT / '01a-summary-headline-closeup.png'))
                notes.append('01a-summary-headline-closeup the headline block alone')
            except Exception as exc:
                notes.append('headline closeup: NOT REACHED (' + str(exc) + ')')
            try:
                card.locator('.q2-magnet-summary .q2-magnet-record').first.screenshot(
                    path=str(OUT / '01b-record-row-closeup.png'))
                notes.append('01b-record-row-closeup one record row and its icon-only address')
            except Exception as exc:
                notes.append('record row closeup: NOT REACHED (' + str(exc) + ')')

        # -- FINDING 1: declaring a new source kind, inline, in the popover --
        try:
            card.get_by_role('button', name='Sources', exact=False).first.click()
            page.wait_for_timeout(6000)
        except Exception as exc:
            notes.append('open Sources popover: NOT REACHED (' + str(exc) + ')')
        panel = page.locator('.q2-magnet-sources-anchored')
        facts['sources_popover'] = panel.count()
        if panel.count():
            # The source catalogue is read when the panel opens, and the kinds
            # that are declared come out of it: wait for it rather than
            # photograph the panel before it has answered.
            try:
                panel.get_by_role('button', name='Web search', exact=False).first.wait_for(timeout=90000)
                page.wait_for_timeout(600)
            except Exception as exc:
                notes.append('declarable kinds: NOT REACHED (' + str(exc) + ')')
            pills = panel.locator('.q2-magnet-kinds .mgd-pill')
            facts['kind_pills'] = [pills.nth(i).inner_text() for i in range(pills.count())]
            facts['manage_sources_links'] = panel.get_by_text('Manage Sources', exact=False).count()
            try:
                panel.screenshot(path=str(OUT / '02-sources-popover-rest.png'))
                notes.append('02-sources-popover-rest the two columns, every kind of source as a pill')
            except Exception as exc:
                notes.append('popover shot: NOT REACHED (' + str(exc) + ')')
            wanted = [('Web search', '03-declare-web-search'),
                      ('RSS / Atom', '04-declare-feed'),
                      ('Web pages', '05-declare-web-page')]
            for want, slug in wanted:
                try:
                    panel.get_by_role('button', name=want, exact=False).first.click()
                    page.wait_for_timeout(900)
                    form = panel.locator('.q2-magnet-declare')
                    labels = form.locator('label')
                    facts['declare_fields_' + slug] = [
                        labels.nth(i).inner_text().split('\n')[0] for i in range(labels.count())]
                    facts['declare_button_' + slug] = form.get_by_role('button', name='Declare and attach').count()
                    panel.screenshot(path=str(OUT / (slug + '.png')))
                    notes.append(slug + ' declaring a new ' + want + ' inline, in the same column')
                except Exception as exc:
                    notes.append(slug + ': NOT REACHED (' + str(exc) + ')')
            page.screenshot(path=str(OUT / '06-popover-in-the-conversation.png'), full_page=False)
            notes.append('06-popover-in-the-conversation the whole page: the reader never left it')

        (OUT / 'shots.json').write_text(json.dumps(
            {'base': args.base, 'magnet': args.magnet, 'facts': facts,
             'notes': notes, 'page_errors': errors}, indent=2), 'utf-8')
        print(json.dumps({'out': str(OUT), 'shots': sorted(f.name for f in OUT.glob('*.png')),
                          'facts': facts, 'notes': notes, 'page_errors': errors}, indent=2), flush=True)
        browser.close()
    return 0


sys.exit(main())
