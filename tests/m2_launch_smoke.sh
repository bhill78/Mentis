#!/bin/sh
# The launcher with MENTIS_WRITE_DOOR=rust, on a new Brain COPY: the front starts first, Python's
# start writes through it, a write through Python's HTTP API lands, the front's log shows the
# door, and Python's own connection never wrote. Linux/devbox. Usage: m2_launch_smoke.sh <python>
set -eu
PY=${1:-python3}
HERE=$(cd "$(dirname "$0")/.." && pwd)
W=$(mktemp -d)
stop_all() {
  PYPID=$("$PY" -c "import json,sys; print(json.load(open(sys.argv[1]))['python']['pid'])" "$W/run/launch.json" 2>/dev/null || true)
  "$HERE/target/release/mentis-launch" stop --run-dir "$W/run" --front >/dev/null 2>&1 || true
  [ -n "$PYPID" ] && kill "$PYPID" 2>/dev/null || true
  kill "$(cat "$W/pid" 2>/dev/null)" 2>/dev/null || true
  rm -rf "$W"
}
trap stop_all EXIT
cd "$HERE"
"$PY" -c "from mentis.api import create_corpus; c = create_corpus('$W/brain'); getattr(c, 'close', lambda: None)()"
"$PY" -m mentis.owner_auth trust-local --brain "$W/brain" > /dev/null
mkdir -p "$W/ws" "$W/dist" "$W/run"
PORT=$("$PY" -c "import socket; s=socket.socket(); s.bind(('127.0.0.1',0)); print(s.getsockname()[1])")
MENTIS_WRITE_DOOR=rust "$HERE/target/release/mentis-launch" "$W/brain" --port "$PORT" \
  --private-port $((PORT + 1)) --python "$PY" --code "$HERE" --workspace "$W/ws" \
  --front "$HERE/target/release/mentis-server" --dist "$W/dist" --run-dir "$W/run" --attached \
  > "$W/launch.out" 2>&1 &
echo $! > "$W/pid"
for i in $(seq 1 240); do
  curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$PORT/api/server" 2>/dev/null | grep -q 200 && break
  sleep 0.5
done
curl -s "http://127.0.0.1:$PORT/api/server" | head -c 200; echo
BEFORE=$(sqlite3 "file:$W/brain/corpus.db?mode=ro" "select count(*) from operational" 2>/dev/null || \
  "$PY" -c "import sqlite3; print(sqlite3.connect('file:$W/brain/corpus.db?mode=ro', uri=True).execute('select count(*) from operational').fetchone()[0])")
echo "acts before: $BEFORE"
curl -s -X POST -H 'Content-Type: application/json' -H 'X-Mentis-Client: 1' \
  -d '{"name": "door smoke"}' "http://127.0.0.1:$PORT/api/conversations" | head -c 300; echo
"$PY" -c "import sqlite3; print('acts after:', sqlite3.connect('file:$W/brain/corpus.db?mode=ro', uri=True).execute('select count(*) from operational').fetchone()[0])"
echo "--- front.log"; grep -iE "answering|write|refus" "$W/run/front.log" | head -5 || true
echo "--- python env"; for p in $(pgrep -f "mentis.web"); do tr '\000' '\n' < /proc/$p/environ | grep -aE "MENTIS_WRITE|MENTIS_BOOT" | sed 's/SECRET=.*/SECRET=(set)/'; done
echo "--- the local connection never wrote: no -journal, writes only via the front's lock"; ls -a "$W/brain" | tr '
' ' '; echo
echo "--- python.log"; grep -iE "door|Traceback|Error" "$W/run/python.log" | head -10 || true
