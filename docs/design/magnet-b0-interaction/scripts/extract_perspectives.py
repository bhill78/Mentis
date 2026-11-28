"""Print the real Perspective list/history and Conversation turns of the Space Magnet."""
import json
from datetime import datetime, timezone
from pathlib import Path

EV = Path(__file__).resolve().parent.parent / 'evidence'
rows = json.loads((EV / 'live-space-payloads.json').read_text('utf-8'))


def body(part):
    for r in rows:
        if part in r['url']:
            return r['body']
    return None


def iso(ts):
    return datetime.fromtimestamp(ts, timezone.utc).strftime('%Y-%m-%d %H:%M UTC') if ts else None


p = body('/perspectives?') or body('/perspectives')
print('== perspectives ==')
print('standing:', json.dumps(p.get('standing'))[:400])
print('selected:', json.dumps(p.get('selected'))[:400])
print('grounded_answers:', json.dumps(p.get('grounded_answers'))[:600])
print('disclosure:', json.dumps(p.get('disclosure'))[:400])
for q in p.get('perspectives') or []:
    print(json.dumps({k: (v if not isinstance(v, (dict, list)) else '<...>')
                      for k, v in q.items()}, indent=2))
    for k, v in q.items():
        if isinstance(v, (dict, list)):
            print('   ', k, '=', json.dumps(v)[:500])

h = body('/history')
print()
print('== history ==')
print('perspective:', json.dumps(h.get('perspective'))[:400])
print('through:', h.get('through'), iso(h.get('through')))
for e in (h.get('events') or [])[:24]:
    flat = {k: v for k, v in e.items() if not isinstance(v, (dict, list))}
    flat['at_iso'] = iso(e.get('at'))
    print(json.dumps(flat))
    for k, v in e.items():
        if isinstance(v, (dict, list)):
            print('   ', k, '=', json.dumps(v)[:300])

c = body('/api/conversations/ent-0db5ea9a3307')
print()
print('== conversation ==')
print('name:', c.get('name'), '| turns_total:', c.get('turns_total'),
      '| linked_total:', c.get('linked_total'))
print('participants:', json.dumps(c.get('participants'))[:400])
turns = c.get('turns') or []
for t in turns[-14:]:
    flat = {k: v for k, v in t.items() if not isinstance(v, (dict, list))}
    print(json.dumps({'id': flat.get('id'), 'at_iso': iso(flat.get('at')),
                      'author': flat.get('author') or flat.get('by'),
                      'kind': flat.get('kind'),
                      'text': str(flat.get('body') or flat.get('text') or '')[:300]}))
if turns:
    print('turn keys:', sorted(turns[-1].keys()))
