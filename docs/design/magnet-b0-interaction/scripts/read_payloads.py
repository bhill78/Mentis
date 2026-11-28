"""Read the probe's captured payloads and print the shape of the real data."""
import json
import sys
from pathlib import Path

EV = Path(__file__).resolve().parent.parent / 'evidence'
rows = json.loads((EV / 'live-space-payloads.json').read_text('utf-8'))
want = sys.argv[1] if len(sys.argv) > 1 else 'collection'
depth = int(sys.argv[2]) if len(sys.argv) > 2 else 3


def shape(v, d=0, maxd=3):
    pad = '  ' * d
    if isinstance(v, dict):
        if d >= maxd:
            return pad + '{' + ', '.join(sorted(v.keys())) + '}'
        out = []
        for k in v:
            out.append(pad + k + ':')
            out.append(shape(v[k], d + 1, maxd))
        return '\n'.join(out)
    if isinstance(v, list):
        if not v:
            return pad + '[]'
        return pad + f'[{len(v)} items] first:\n' + shape(v[0], d + 1, maxd)
    s = repr(v)
    return pad + (s[:220] + ('...' if len(s) > 220 else ''))


seen = set()
for r in rows:
    u = r['url'].split('?')[0]
    if want not in u or u in seen:
        continue
    seen.add(u)
    print('=' * 100)
    print(u, r['status'])
    print(shape(r['body'], 0, depth))
