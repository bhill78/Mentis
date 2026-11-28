"""Extract the real per-source facts of the Space Magnet from the probe's captured payloads."""
import json
from pathlib import Path

EV = Path(__file__).resolve().parent.parent / 'evidence'
rows = json.loads((EV / 'live-space-payloads.json').read_text('utf-8'))


def body(url_part):
    for r in rows:
        if url_part in r['url']:
            return r['body']
    return None


coll = body('/collection?') or body('/collection')
page = coll['page']
print('== config.sources (12) ==')
for s in coll['config']['sources']:
    print(json.dumps(s))

print()
print('== page.sources ==')
for s in page['sources']:
    res = s.get('results') or []
    first = res[0] if res else None
    ats = [r.get('at') for r in res if r.get('at')]
    print(json.dumps({
        'key': s.get('key'),
        'source': s.get('source'),
        'status': s.get('status'),
        'reason': s.get('reason'),
        'summary': s.get('summary'),
        'dates': s.get('dates'),
        'results': len(res),
        'result_at_min': min(ats) if ats else None,
        'result_at_max': max(ats) if ats else None,
        'first_result': first,
    }, indent=2)[:1600])

print()
print('== /api/sources registry ==')
reg = body('/api/sources')
print(json.dumps(reg, indent=2)[:12000])
