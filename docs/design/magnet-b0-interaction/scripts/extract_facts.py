"""Reduce the probe's payloads to the exact facts the B0 mockups render.

Writes evidence/space-facts.json: the Magnet's real collections (name, connector,
declared_at, last sweep, counts), its real per-source compact results, the real
Perspective history and the real Conversation posts. Every date comes from the
record as TEST served it; where a date is absent it is written as null and the
mockup must say "unknown".
"""
import json
from datetime import datetime, timezone
from pathlib import Path

EV = Path(__file__).resolve().parent.parent / 'evidence'
rows = json.loads((EV / 'live-space-payloads.json').read_text('utf-8'))


def body(part, n=0):
    hits = [r['body'] for r in rows if part in r['url']]
    return hits[n] if len(hits) > n else None


def iso(ts):
    if not ts:
        return None
    return datetime.fromtimestamp(ts, timezone.utc).strftime('%Y-%m-%d %H:%M UTC')


coll = body('/collection?') or body('/collection')
reg = body('/api/sources')
newp = body('/collection/new')
persp = body('/perspectives?') or body('/perspectives')
hist = body('/history')
conv = body('/api/conversations/ent-0db5ea9a3307')

used = []
for s in coll['config']['sources']:
    cid = s.get('collection')
    if cid not in used:
        used.append(cid)

by_id = {c['collection']: c for c in (reg or {}).get('collections', [])}

collections = []
for cid in used:
    c = by_id.get(cid)
    rowset = [p for p in coll['page']['sources'] if p['source'].get('collection') == cid]
    results = sum(len(p.get('results') or []) for p in rowset)
    ats = [r.get('at') for p in rowset for r in (p.get('results') or []) if r.get('at')]
    entry = {
        'collection': cid,
        'in_registry': c is not None,
        'name': (c or {}).get('name'),
        'connector': (c or {}).get('connector'),
        'declared_at': (c or {}).get('declared_at'),
        'declared_at_iso': iso((c or {}).get('declared_at')),
        'declared_scope': (c or {}).get('declared_scope'),
        'scope_options': ((c or {}).get('scope') or {}).get('options'),
        'revisions': len((c or {}).get('revisions') or []),
        'counts': (c or {}).get('counts'),
        'last_sweep_at': ((c or {}).get('last_sweep') or {}).get('at'),
        'last_sweep_at_iso': iso(((c or {}).get('last_sweep') or {}).get('at')),
        'last_sweep_counts': ((c or {}).get('last_sweep') or {}).get('counts'),
        'sweeps': len((c or {}).get('sweeps') or []),
        'magnet_rows': len(rowset),
        'magnet_results': results,
        'result_at_min': ats and min(ats) or None,
        'result_at_max': ats and max(ats) or None,
        'result_at_min_iso': iso(ats and min(ats) or None),
        'result_at_max_iso': iso(ats and max(ats) or None),
        'statuses': sorted({p.get('status') for p in rowset}),
        'rows': [],
    }
    for p in rowset:
        res = (p.get('results') or [])
        items = []
        for r in res[:6]:
            v = r.get('value') or {}
            text = (v.get('text') or '')
            head = text.strip().split('\n')[0][:120]
            url = ''
            for line in text.split('\n'):
                if line.strip().startswith('http'):
                    url = line.strip()
                    break
            items.append({'id': r.get('id'), 'at': r.get('at'), 'at_iso': iso(r.get('at')),
                          'headline': head, 'url': url[:160], 'size': v.get('size'),
                          'path': v.get('path')})
        entry['rows'].append({
            'key': p.get('key'), 'path': p['source'].get('path'), 'status': p.get('status'),
            'results': len(res), 'items': items,
        })
    collections.append(entry)

facts = {
    'base': 'http://127.0.0.1:8780',
    'magnet': coll['magnet'],
    'identity': coll['config'].get('identity'),
    'conversation': coll['config'].get('conversation'),
    'selection': coll['config'].get('selection'),
    'collection_mode': coll['config'].get('collection'),
    'synthesis_mode': coll['config'].get('synthesis'),
    'activation': {k: coll['activation'].get(k) for k in ('post', 'at', 'state')},
    'activation_at_iso': iso(coll['activation'].get('at')),
    'kept': coll['page'].get('kept'),
    'collections': collections,
    'declarable_kinds': newp,
    'perspectives': persp,
    'history': hist,
}
if conv:
    posts = conv.get('posts') or conv.get('turns') or []
    facts['conversation_detail'] = {
        'keys': sorted(conv.keys()),
        'post_count': len(posts),
        'posts': [{k: v for k, v in p.items() if k in ('id', 'at', 'author', 'kind', 'title')}
                  | {'text': (str(p.get('body') or p.get('text') or ''))[:400]}
                  for p in posts[:12]],
    }
(EV / 'space-facts.json').write_text(json.dumps(facts, indent=2), 'utf-8')

print(json.dumps({
    'magnet': facts['magnet'],
    'identity': facts['identity'],
    'collection_mode': facts['collection_mode'],
    'synthesis_mode': facts['synthesis_mode'],
    'activation': facts['activation'] | {'iso': facts['activation_at_iso']},
    'collections': [{k: c[k] for k in ('collection', 'name', 'connector', 'declared_at_iso',
                                       'last_sweep_at_iso', 'magnet_rows', 'magnet_results',
                                       'counts', 'statuses', 'revisions', 'sweeps',
                                       'result_at_min_iso', 'result_at_max_iso')}
                    for c in collections],
    'declarable_kinds_keys': sorted((newp or {}).keys()),
    'perspectives_keys': sorted((persp or {}).keys()) if isinstance(persp, dict) else None,
    'history_keys': sorted((hist or {}).keys()) if isinstance(hist, dict) else None,
    'conversation_keys': sorted((conv or {}).keys()) if isinstance(conv, dict) else None,
}, indent=2))
