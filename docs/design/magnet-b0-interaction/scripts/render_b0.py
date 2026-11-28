"""Render the B0 interaction mockup OVER THE LIVE Space Magnet on TEST.

Every screenshot is the deployed candidate at http://127.0.0.1:8780 showing the
owner's real Magnet mag-265878e92e5c987c -- its real sources, real collected
results, real Perspective question and real Conversation -- with a
presentation-only overlay (overlay/b0.css + overlay/b0.js) drawn on top of it.

NOTHING IS WRITTEN TO TEST. The script presses no live control that records
anything: it opens the Magnet, opens the Sources panel, and draws. No declare,
no collect, no save, no ask.

    python docs/design/magnet-b0-interaction/scripts/render_b0.py

Output: screenshots/*.png and evidence/render-log.txt + evidence/manifest.json.
"""
import argparse
import hashlib
import json
import sys
from datetime import datetime, timezone
from pathlib import Path

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parent.parent
EV = ROOT / 'evidence'
SHOTS = ROOT / 'screenshots'

ap = argparse.ArgumentParser()
ap.add_argument('--base', default='http://127.0.0.1:8780')
ap.add_argument('--magnet', default='mag-265878e92e5c987c')
ap.add_argument('--name', default='Space missions and astronomy')
ap.add_argument('--settle', type=int, default=12000)
args = ap.parse_args()

SHOTS.mkdir(parents=True, exist_ok=True)
log = []


def say(line):
    log.append(line)
    print(line, flush=True)


def when(ts):
    if not ts:
        return None
    return datetime.fromtimestamp(ts, timezone.utc).strftime('%d %b %Y %H:%M UTC')


# ---- the model: the real facts, reduced to what the mockup draws -----------

facts = json.loads((EV / 'space-facts.json').read_text('utf-8'))
payloads = json.loads((EV / 'live-space-payloads.json').read_text('utf-8'))


def payload(part):
    for r in payloads:
        if part in r['url']:
            return r['body']
    return None


TYPE_LABEL = {'web-search': 'Web search', 'rss-atom': 'RSS / Atom feeds', 'web': 'Web pages',
              'filesystem': 'Held files', 'conversation': 'Conversations'}

groups = {}
for c in facts['collections']:
    conn = c['connector'] or 'web'
    label = TYPE_LABEL.get(conn, conn)
    # the source's human name, with the type prefix the record already carries
    # stripped: the accordion's own group heading says the type once.
    name = c['name'] or c['collection']
    for prefix in (label + ' · ', label + ' - '):
        if name.startswith(prefix):
            name = name[len(prefix):]
    url = ''
    if 'http' in name:
        url = name[name.index('http'):].strip()
    rows = c['rows']
    items = []
    for r in rows:
        for it in r['items']:
            items.append({'headline': it['headline'], 'at': when(it['at'])})
    results = c['magnet_results']
    present = (c['counts'] or {}).get('present')
    if conn == 'rss-atom':
        result_label = f"{len(rows)} of {present} held entries kept by this Magnet"
    elif results:
        result_label = f"{results} results"
    else:
        result_label = 'nothing collected yet'
    src = {
        'id': c['collection'],
        'name': name,
        'url': url,
        'typeLabel': label,
        'added': when(c['declared_at']),
        'collected': when(c['last_sweep_at']),
        'results': results,
        'resultLabel': result_label,
        'status': 'unavailable' if 'unavailable' in c['statuses'] else 'ok',
        'items': items[:6],
    }
    g = groups.setdefault(conn, {'id': conn, 'label': label, 'sources': [], 'rows': 0, 'results': 0})
    g['sources'].append(src)
    g['rows'] += len(rows)
    g['results'] += results

order = ['web-search', 'rss-atom', 'web', 'conversation', 'filesystem']
group_list = []
for conn in order:
    if conn not in groups:
        continue
    g = groups[conn]
    n = len(g['sources'])
    bits = f"{n} source" + ('' if n == 1 else 's')
    if g['results']:
        bits += f" · {g['results']} collected"
    elif conn == 'web':
        bits += ' · nothing collected yet'
    g['count'] = bits
    group_list.append(g)

# the real latest question, and what the summary was last written from
hist = payload('/history') or {}
events = hist.get('events') or []
questions = [e for e in events if e.get('event') == 'question']
answered = [e for e in events if e.get('event') == 'answered']
last_q = (questions[-1].get('data') or {}).get('text') if questions else None
last_q_short = (last_q or '').split('?')[0].strip() + '?' if last_q else 'unknown'
basis_at = None
if answered:
    basis_at = ((answered[-1].get('data') or {}).get('basis') or {}).get('collected_at')

# the answer's own post, so "last asked" can carry a REAL time rather than a guess
answer_post = (answered[-1].get('data') or {}).get('answer_post') if answered else None
conv = payload('/api/conversations/ent-0db5ea9a3307') or {}
turn_at = {t.get('id'): t.get('at') for t in (conv.get('turns') or [])}
last_asked = when(turn_at.get(answer_post)) if answer_post in turn_at else None

collected_latest = max([c['last_sweep_at'] for c in facts['collections'] if c['last_sweep_at']] or [0])
model = {
    'title': facts['identity']['name'],
    'lastCollected': when(collected_latest),
    'summaryAge': (f"written from the collection of {when(basis_at)}" if basis_at
                   else 'written from an earlier collection'),
    'lastQuestionShort': last_q_short,
    'lastAskedWhen': last_asked or 'a time the record does not carry',
    'kinds': [{'id': 'conversation', 'label': 'Conversations'}, {'id': 'filesystem', 'label': 'Held files'},
              {'id': 'web', 'label': 'Web pages'}, {'id': 'rss-atom', 'label': 'RSS / Atom feeds'},
              {'id': 'web-search', 'label': 'Web search'}],
    'groups': group_list,
}
(EV / 'b0-model.json').write_text(json.dumps(model, indent=2), 'utf-8')
say('model: ' + json.dumps({k: v for k, v in model.items() if k != 'groups'}, ensure_ascii=False))
for g in group_list:
    say('  group %s: %s' % (g['label'], g['count']))
    for s in g['sources']:
        say('    %s | added %s | collected %s | %s' % (s['name'][:58], s['added'], s['collected'], s['resultLabel']))

CSS = (ROOT / 'overlay' / 'b0.css').read_text('utf-8')
JS = (ROOT / 'overlay' / 'b0.js').read_text('utf-8')

BANNER = ('B0 MOCKUP OVERLAY — drawn over the LIVE Space Magnet on TEST '
          '(mag-265878e92e5c987c, %s). Presentation only: no control here is wired, '
          'and nothing on TEST was changed. Every date, source and result below is this Magnet’s own.'
          % args.base)

# ---- the states each screenshot is of --------------------------------------

STATES = [
    ('01-summary-resting', 'summary', {'chip': 'rest', 'ask': 'rest'},
     'Resting. One action rail above the tabs; the in-place ask line at the top of the reading area.'),
    ('02-ask-in-place-open', 'summary', {'chip': 'rest', 'ask': 'open', 'openAct': 'ask',
                                         'draft': 'Has anything changed about the Roman telescope since the last briefing'},
     'Asking in place: the composer opens where the reader already is, above the answer it will replace.'),
    ('03-rail-tooltip', 'summary', {'chip': 'rest', 'ask': 'rest', 'tip': 'summarize', 'focusAct': 'summarize'},
     'The icon system named: keyboard focus on "Regenerate the summary", its tooltip and accessible name shown.'),
    ('04-sources-resting', 'sources', {'chip': 'rest', 'openTypes': []},
     'Sources: Add new above the accordion, both source-date filters, the three type groups closed.'),
    ('04b-add-new-open', 'sources', {'chip': 'rest', 'openAct': 'add', 'addOpen': True, 'openTypes': []},
     'Add new, opened: the five kinds this Magnet can declare, including the two that take what is already held.'),
    ('05-sources-expanded', 'sources', {'chip': 'rest', 'openTypes': ['web-search', 'rss-atom', 'web'],
                                        'openSource': 'col-3027c08e5b09', 'itemsShown': 4},
     'Expanded: type then source, with the ten identical rows compacted into one source and its results.'),
    ('06-source-editor', 'sources', {'chip': 'rest', 'openTypes': ['web-search', 'rss-atom', 'web'],
                                     'editSource': 'col-3027c08e5b09'},
     'Editor: the existing source opens in place, in the same panel, with Save / Cancel.'),
    ('07-busy-collecting', 'sources', {'chip': 'collect', 'busy': 'collect', 'openTypes': ['rss-atom', 'web'],
                                       'busySource': 'col-3027c08e5b09'},
     'Collecting: the tray icon and the chip say collecting, and the source row says how far it has got.'),
    ('08-busy-summarizing', 'summary', {'chip': 'summarize', 'busy': 'summarize', 'ask': 'rest'},
     'Summarizing: a different icon, a different chip, and the words say nothing is being collected.'),
    ('09-error-unavailable', 'sources', {'chip': 'error', 'openTypes': ['web', 'rss-atom'],
                                         'filterCollected': 'Never collected', 'openSource': 'col-a5c6d56e4f43'},
     'Error: the real unavailable source, its "last collected: never", and the filter that found it.'),
    ('10-narrow-summary', 'summary', {'chip': 'rest', 'ask': 'rest', 'narrow': True},
     'Narrow panel (420px): the rail keeps all six actions and wraps; the ask line stays in place.'),
    ('11-narrow-sources', 'sources', {'chip': 'rest', 'openTypes': ['web-search', 'rss-atom'], 'narrow': True,
                                      'openSource': 'col-fea202869d76', 'itemsShown': 3},
     'Narrow panel: the accordion stacks, Add new and the filters stay above it.'),
]

INJECT = r"""
(args) => {
  const {css, js, model, state, banner, wide} = args;
  if (!document.getElementById('b0-css')) {
    const st = document.createElement('style'); st.id = 'b0-css'; st.textContent = css;
    document.head.appendChild(st);
  }
  if (!window.B0) { const sc = document.createElement('script'); sc.textContent = js; document.head.appendChild(sc); }
  let bn = document.getElementById('b0-banner');
  if (!bn) { bn = document.createElement('div'); bn.id = 'b0-banner'; bn.className = 'b0-banner'; document.body.appendChild(bn); }
  bn.textContent = banner;

  const card = document.querySelector('.q2-magnet-card');
  if (!card) return 'no card';
  // panel width is presentation only: the narrow state is the same card, resized.
  card.style.width = wide + 'px';
  card.style.setProperty('--magnet-panel-w', wide + 'px');
  card.style.setProperty('--magnet-room', wide < 600 ? '0' : '1');
  if (args.tall) {
    card.style.height = args.tall + 'px';
    // the popover's own max-height is calc(--magnet-panel-h - 120px): the frame
    // publishes it, so a resized card must publish it too.
    card.style.setProperty('--magnet-panel-h', args.tall + 'px');
  }

  // one rail, above the tab row
  document.querySelectorAll('.b0-rail').forEach((n) => n.remove());
  const tabs = card.querySelector('.q2-magnet-tabs');
  if (tabs) tabs.insertAdjacentHTML('beforebegin', window.B0.rail(model, state));

  // the in-place ask row, at the top of the reading area (Summary / Perspectives)
  document.querySelectorAll('.b0-ask').forEach((n) => n.remove());
  if (state.ask) {
    const body = card.querySelector('.q2-magnet-view > div');
    if (body) body.insertAdjacentHTML('afterbegin', window.B0.ask(model, state));
  }

  // The Summary's three prose actions are what the rail replaces, so they are
  // not left standing beside it: "Answer from this collection", "Ask an agent
  // for a briefing", "Review sources" become the star, the ask bubble and the
  // Sources panel. Hidden for the picture only; the report names them.
  const replaced = ['Answer from this collection', 'Ask an agent for a briefing', 'Review sources'];
  let hid = 0;
  card.querySelectorAll('.q2-magnet-view button').forEach((b) => {
    const t = (b.textContent || '').trim();
    if (replaced.indexOf(t) >= 0) { b.style.display = 'none'; hid += 1; }
  });

  // the Sources accordion, inside the approved anchored panel
  const panel = document.querySelector('.q2-magnet-sources-anchored');
  if (panel && state.sources) { panel.classList.add('b0-over'); panel.innerHTML = window.B0.panel(model, state); }
  return 'ok hid=' + hid;
}
"""


def sha(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()


def main():
    manifest = {'rendered_at_utc': datetime.now(timezone.utc).isoformat(), 'base': args.base,
                'magnet': args.magnet, 'shots': []}
    with sync_playwright() as pw:
        browser = pw.chromium.launch(channel='msedge', headless=True)
        ctx = browser.new_context(viewport={'width': 1500, 'height': 1180}, device_scale_factor=1)
        page = ctx.new_page()
        errors = []
        page.on('pageerror', lambda e: errors.append(str(e)))
        page.goto(args.base + '/quiet2', wait_until='domcontentloaded')
        page.wait_for_timeout(args.settle)
        say('served build: ' + str(page.evaluate(
            "() => document.querySelector('meta[name=\\\"mentis-build\\\"]')?.content || null")))

        page.locator('[data-open-magnet]:visible').first.click()
        page.wait_for_timeout(1500)
        row = page.get_by_role('option', name=args.name, exact=False).first
        row.wait_for(timeout=90000)
        row.click()
        page.wait_for_timeout(1200)
        page.get_by_role('button', name='Open in current workspace', exact=False).first.click()
        page.wait_for_timeout(9000)
        where = '.q2-magnet-canvas [data-magnet="' + args.magnet + '"]'
        if page.locator(where + ' .q2-magnet-card').count() == 0:
            page.locator(where + ' .q2-magnet-puck').click()
            page.wait_for_timeout(1500)
        page.get_by_role('button', name='Larger panel', exact=False).first.click()
        page.wait_for_timeout(1800)
        card = page.locator(where + ' .q2-magnet-card')

        sources_open = False
        for slug, surface, state, caption in STATES:
            try:
                if surface == 'summary':
                    if sources_open:
                        page.get_by_role('button', name='Close Sources', exact=False).first.click()
                        page.wait_for_timeout(700)
                        sources_open = False
                    card.get_by_role('tab', name='Summary', exact=False).first.click()
                    # the Summary resolves its recorded answer after the tab
                    # opens; shoot the answer, not the interim counted state.
                    page.wait_for_timeout(9000)
                else:
                    if not sources_open:
                        card.get_by_role('button', name='Sources', exact=False).first.click()
                        page.wait_for_timeout(7000)
                        sources_open = True
                st = dict(state)
                st['sources'] = (surface == 'sources')
                wide = 420 if st.get('narrow') else 1180
                tall = 960 if surface == 'sources' else 0
                out = page.evaluate(INJECT, {'css': CSS, 'js': JS, 'model': model, 'state': st,
                                             'banner': BANNER, 'wide': wide, 'tall': tall})
                page.wait_for_timeout(500)
                path = SHOTS / (slug + '.png')
                page.screenshot(path=str(path))
                d = sha(path)
                say('OK  %-24s %-8s inject=%s sha256=%s' % (slug, surface, out, d[:16]))
                manifest['shots'].append({'slug': slug, 'surface': surface, 'state': st,
                                          'caption': caption, 'png': 'screenshots/' + slug + '.png',
                                          'sha256': d, 'size_bytes': path.stat().st_size})
            except Exception as exc:  # noqa: BLE001
                say('ERR %-24s %s' % (slug, exc))
        say('page errors: ' + json.dumps(errors[:5]))
        browser.close()

    (EV / 'render-log.txt').write_text('\n'.join(log) + '\n', 'utf-8')
    (EV / 'manifest.json').write_text(json.dumps(manifest, indent=2), 'utf-8')
    ok = sum(1 for line in log if line.startswith('OK '))
    print('\n%d/%d states rendered.' % (ok, len(STATES)))
    return 0 if ok == len(STATES) else 1


sys.exit(main())
