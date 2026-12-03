#!/bin/sh
# The UI-driven acceptance of the Python-free core: build a tree, package it as an installation
# receives it (no-Python route table), install it, `mentis brain create`, and drive the real Quiet
# build in headless Chromium (tools/acceptance/ui_acceptance.py). One command, on devbox:
#
#   sh tools/acceptance/ui_acceptance.sh [--tree DIR] [--out DIR] [--only a,b] [--serve]
#
#   --tree DIR   the checkout under test (default: the one this script is in); must be clean
#   --out DIR    where the build, the installation and the report go
#                (default ~/tmp/ui-acceptance/run-<short commit>)
#   --only LIST  only these flows
#   --serve      build and install, start the server, run no flow, and leave it running
#
# The build runs inside the shared heavy lock where ~/bin/heavy exists. The toolchain
# (tools/acceptance/ui_toolchain.sh) is made on first use in $UI_TOOLCHAIN (~/tmp/ui-acceptance).
#
# The installed core runs with an empty PATH and the no-Python table. The only Python on the
# machine side is the test itself: the browser client and the stand-in agent runtime
# (tools/acceptance/ui_stand_in.py), which plays the external runtime an installation does not
# ship. The report checks that no other Python process hangs under the server.
#
# Exit 0: every flow passed. 1: a flow failed (see OUT/report.md). 2: the run itself broke.
set -eu
kit=$(cd "$(dirname "$0")" && pwd)
tree=$(cd "$kit/../.." && pwd)
out=""
only=""
serve=""
while [ $# -gt 0 ]; do
    case $1 in
        --tree) tree=$(cd "$2" && pwd); shift 2 ;;
        --out) out=$2; shift 2 ;;
        --only) only=$2; shift 2 ;;
        --serve) serve=1; shift ;;
        *) echo "unknown option $1" >&2; exit 2 ;;
    esac
done
toolchain=${UI_TOOLCHAIN:-$HOME/tmp/ui-acceptance}
sh "$kit/ui_toolchain.sh" "$toolchain" >/dev/null || { echo "no toolchain" >&2; exit 2; }

if [ -n "$(git -C "$tree" status --porcelain)" ]; then
    echo "the tree under test is not clean: $tree" >&2
    exit 2
fi
commit=$(git -C "$tree" rev-parse HEAD)
short=$(git -C "$tree" rev-parse --short=8 HEAD)
out=${out:-$toolchain/run-$short}
mkdir -p "$out"
out=$(cd "$out" && pwd)

[ -x "$HOME/.cargo/bin/cargo" ] && PATH="$HOME/.cargo/bin:$PATH"
heavy=""
[ -x "$HOME/bin/heavy" ] && heavy="$HOME/bin/heavy"
echo "== build $short (log: $out/build.log)"
(cd "$tree" && $heavy cargo build --release -p mentis-install -p mentis-server -p mentis-mcp) >"$out/build.log" 2>&1 ||
    { tail -30 "$out/build.log" >&2; exit 2; }
target=${CARGO_TARGET_DIR:-$tree/target}/release

# The web application: built once per content of apps/ and kept in the toolchain directory.
apps=$(git -C "$tree" rev-parse --short=16 HEAD:apps)
web="$toolchain/web-$apps"
if [ ! -f "$web/index.html" ]; then
    echo "== web build (apps $apps)"
    (
        cd "$tree/apps/fluid-web"
        PATH="$toolchain/node/bin:$PATH"
        export PATH
        [ -d node_modules ] || npm ci --no-audit --no-fund
        npm run build -- --outDir "$web.part"
    ) >"$out/web.log" 2>&1 || { tail -30 "$out/web.log" >&2; exit 2; }
    mv "$web.part" "$web"
fi

run="$out/run"
if [ -f "$out/server.pid" ]; then
    kill "$(cat "$out/server.pid")" 2>/dev/null || true
    rm -f "$out/server.pid"
    sleep 1
fi
rm -rf "$run"
mkdir -p "$run/home" "$run/empty" "$run/stand-in" "$run/source/notes"
echo "== package and install"
(cd "$tree" && python3 tools/build_offline_package.py --out "$run/pkg" --version "ui-$short" \
    --target "$target" --fluid "$web") >"$out/package.log"
package="$run/pkg/mentis-offline-ui-$short"
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
install="$run/inst"
clean() { env -i HOME="$run/home" PATH="$run/empty" "$@"; }
clean "$package/bin/mentis" install --package "$package" --root "$install" --mode standalone --port "$port" >>"$out/package.log"
clean "$install/app/bin/mentis" brain create --config "$install/config/mentis.json" >>"$out/package.log"
passphrase="ui-acceptance-$(od -An -N12 -tx1 /dev/urandom | tr -d ' \n')"
printf %s "$passphrase" >"$run/passphrase"
chmod 600 "$run/passphrase"
clean RPASS="$passphrase" "$install/app/bin/mentis" owner set --config "$install/config/mentis.json" --passphrase-env RPASS >>"$out/package.log"
printf 'The heron stands in the shallows.\n' >"$run/source/notes/heron.md"
printf 'Tide tables for the estuary.\n' >"$run/source/notes/tide.txt"

# Not through `clean`: a shell keeps copies of a redirected function's streams while it waits,
# and a caller reading this script's output through a pipe would wait with it.
setsid env -i HOME="$run/home" PATH="$run/empty" MENTIS_DISPATCH=rust \
    MENTIS_MARS_COMMAND="$toolchain/pwvenv/bin/python $kit/ui_stand_in.py" \
    UI_STAND_IN_STATE="$run/stand-in" \
    "$install/app/bin/mentis" start --config "$install/config/mentis.json" \
    >"$out/server.log" 2>&1 </dev/null &
echo $! >"$out/server.pid"
base="http://127.0.0.1:$port"
tries=0
until curl -fsS -o /dev/null "$base/" 2>/dev/null; do
    tries=$((tries + 1))
    [ $tries -lt 60 ] || { tail -20 "$out/server.log" >&2; exit 2; }
    sleep 0.5
done

cat >"$out/env.sh" <<EOF
export BASE=$base PASSPHRASE=$passphrase RUN=$run TOOLCHAIN=$toolchain COMMIT=$commit
export LD_LIBRARY_PATH=$toolchain/root/usr/lib/x86_64-linux-gnu PLAYWRIGHT_BROWSERS_PATH=$toolchain/pwb
export FONTCONFIG_FILE=$toolchain/fonts.conf
EOF
. "$out/env.sh"
if [ -n "$serve" ]; then
    echo "serving $base (environment: $out/env.sh; stop: kill $(cat "$out/server.pid"))"
    exit 0
fi

stop() {
    kill "$(cat "$out/server.pid")" 2>/dev/null || true
    rm -f "$out/server.pid"
}
trap stop EXIT
echo "== drive Quiet"
rc=0
"$toolchain/pwvenv/bin/python" -u "$kit/ui_acceptance.py" --out "$out" --server-pid "$(cat "$out/server.pid")" \
    ${only:+--only "$only"} || rc=$?
exit $rc
