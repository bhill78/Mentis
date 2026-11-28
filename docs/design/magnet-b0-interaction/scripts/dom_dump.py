import json, sys
from pathlib import Path
p = Path(r'C:\Work\Mentis-workspace\day-to-day\magnet-refinement-integration\docs\design\magnet-b0-interaction\evidence\live-space-dom.json')
d = json.loads(p.read_text('utf-8'))
key = sys.argv[1]
v = d[key]
print(json.dumps(v, indent=2) if not isinstance(v, str) else v)
