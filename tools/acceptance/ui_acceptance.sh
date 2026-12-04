#!/bin/sh
# The UI-driven acceptance of the Python-free core: build a tree, package it as an installation
# receives it (no-Python route table), install it, `mentis brain create`, and drive the real Quiet
# build in headless Chromium (tools/acceptance/ui_acceptance.py). One command, on devbox:
#
#   sh tools/acceptance/ui_acceptance.sh [--tree DIR] [--out DIR] [--only a,b] [--serve]
#                                        [--oracle] [--supply-binding]
#
#   --tree DIR   the checkout under test (default: the one this script is in); must be clean
#   --out DIR    where the build, the installation and the report go
#                (default ~/tmp/ui-acceptance/run-<short commit>)
#   --only LIST  only these flows
#   --serve      build and install, start the server, run no flow, and leave it running
#   --oracle     the reference run: the same flows against the Python-attached server (default
#                route table, $UI_PYTHON, default ~/src/oracle-venv-312) on the same fresh Brain.
#                Every flow must pass there; one that does not is a defect of this kit.
#   --supply-binding
#                DIAGNOSIS ONLY, never acceptance: the test client answers the one read Quiet
#                guards every write on (GET /fluid/api/needs-you/brain), to show what is behind it
#
# The build runs inside the shared heavy lock where ~/bin/heavy exists. The toolchain
# (tools/acceptance/ui_toolchain.sh) is made on first use in $UI_TOOLCHAIN (~/tmp/ui-acceptance).
#
# The installed core runs with an empty PATH and the no-Python table. The only Python on the
# machine side is the test itself: the browser client and the stand-in agent runtime
# (tools/acceptance/ui_stand_in.py), which plays the external runtime an installation does not
# ship. The report checks that no other Python process hangs under the server.
#
# Exit 0: every flow passed (the installation under OUT/run is then removed; the report stays).
# 1: a flow failed (see OUT/report.md). 2: the run itself broke. 3: --only ran a subset and it
# passed: partial, not an acceptance.
set -eu
kit=$(cd "$(dirname "$0")" && pwd)
tree=$(cd "$kit/../.." && pwd)
out=""
only=""
serve=""
oracle=""
supply=""
while [ $# -gt 0 ]; do
    case $1 in
        --tree) tree=$(cd "$2" && pwd); shift 2 ;;
        --out) out=$2; shift 2 ;;
        --only) only=$2; shift 2 ;;
        --serve) serve=1; shift ;;
        --oracle) oracle=1; shift ;;
        --supply-binding) supply=1; shift ;;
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
out=${out:-$toolchain/run-$short${oracle:+-oracle}${supply:+-supplied}}
mkdir -p "$out"
out=$(cd "$out" && pwd)

[ -x "$HOME/.cargo/bin/cargo" ] && PATH="$HOME/.cargo/bin:$PATH"
heavy=""
[ -x "$HOME/bin/heavy" ] && heavy="$HOME/bin/heavy"
target=${CARGO_TARGET_DIR:-$tree/target}/release
# A run of the commit the binaries were last built from by this script builds nothing, and so
# takes no heavy slot.
if [ "$(cat "$target/.ui-acceptance-commit" 2>/dev/null || true)" != "$commit" ]; then
    echo "== build $short (log: $out/build.log)"
    rm -f "$target/.ui-acceptance-commit"
    (cd "$tree" && $heavy cargo build --release -p mentis-install -p mentis-server -p mentis-mcp) >"$out/build.log" 2>&1 ||
        { tail -30 "$out/build.log" >&2; exit 2; }
    echo "$commit" >"$target/.ui-acceptance-commit"
fi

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
    # A recorded group is stopped only while its leader is still a process of this OUT: after a
    # crash or a restart of the machine the number may be somebody else's.
    old=$(cat "$out/server.pid")
    case "$(ps -o args= -p "$old" 2>/dev/null || true)" in
        *"$run/"*) kill -- "-$old" 2>/dev/null || true; sleep 1 ;;
    esac
    rm -f "$out/server.pid"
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

stand_in="$toolchain/pwvenv/bin/python $kit/ui_stand_in.py"
brain="$install/data/brain"
base="http://127.0.0.1:$port"
# OUT/serve.sh starts the installation's server (again), records its process group in
# OUT/server.pid and returns when it answers; it fails if the server ends or never answers.
# Not through `clean`: a shell keeps copies of a redirected function's streams while it waits,
# and a caller reading this script's output through a pipe would wait with it.
if [ -z "$oracle" ]; then
    cat >"$out/serve.sh" <<EOF
setsid env -i HOME="$run/home" PATH="$run/empty" MENTIS_DISPATCH=rust \\
    MENTIS_MARS_COMMAND="$stand_in" UI_STAND_IN_STATE="$run/stand-in" \\
    "$install/app/bin/mentis" start --config "$install/config/mentis.json" \\
    >>"$out/server.log" 2>&1 </dev/null &
started=\$!
answers() { curl -fsS -o /dev/null "$base/" 2>/dev/null; }
EOF
else
    private=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
    mkdir -p "$run/workspace" "$run/launch"
    # The Python server keeps the owner's credential beside the Brain, the installation in its
    # configuration directory: the reference run holds the same one.
    cp "$install/config/owner-auth.json" "$brain.owner-auth.json"
    rm -f "$brain.owner-auth.json.setup"
    cat >"$out/serve.sh" <<EOF
said=\$(cat "$out/server.log" 2>/dev/null | wc -l)
setsid env -i HOME="$run/home" PATH=/usr/bin:/bin MENTIS_DISPATCH=rust \\
    UI_STAND_IN_STATE="$run/stand-in" \\
    "$target/mentis-launch" "$brain" --port "$port" --private-port "$private" \\
    --workspace "$run/workspace" --python "${UI_PYTHON:-$HOME/src/oracle-venv-312/bin/python}" \\
    --code "$tree" --front "$target/mentis-server" --dist "$web" \\
    --route-table "$tree/crates/mentis-server/route-table.default.json" \\
    --run-dir "$run/launch" --mars "$stand_in" --foreground \\
    >>"$out/server.log" 2>&1 </dev/null &
started=\$!
# The reference run's front answers before the Python behind it does, which says when it is.
answers() {
    curl -fsS -o /dev/null "$base/" 2>/dev/null &&
        tail -n +\$((said + 1)) "$out/server.log" | grep -q "^Mentis on http://127.0.0.1:$private "
}
EOF
fi
cat >>"$out/serve.sh" <<EOF
echo \$started >"$out/server.pid"
tries=0
until answers; do
    tries=\$((tries + 1))
    if ! kill -0 \$started 2>/dev/null || [ \$tries -ge 120 ]; then
        kill -- "-\$started" 2>/dev/null
        rm -f "$out/server.pid"
        tail -20 "$out/server.log" >&2
        exit 2
    fi
    sleep 0.5
done
EOF
: >"$out/server.log"
sh "$out/serve.sh" || exit 2

# It holds the throwaway passphrase: readable by this user only.
rm -f "$out/env.sh"
(umask 077 && : >"$out/env.sh")
cat >"$out/env.sh" <<EOF
export BASE=$base PASSPHRASE=$passphrase RUN=$run TOOLCHAIN=$toolchain COMMIT=$commit BRAIN=$brain
export INSTALL=$install SERVE=$out/serve.sh
export ORACLE=$oracle SUPPLY_BINDING=$supply
export LD_LIBRARY_PATH=$toolchain/root/usr/lib/x86_64-linux-gnu PLAYWRIGHT_BROWSERS_PATH=$toolchain/pwb
export FONTCONFIG_FILE=$toolchain/fonts.conf
EOF
. "$out/env.sh"
if [ -n "$serve" ]; then
    echo "serving $base (environment: $out/env.sh; stop: kill -- -$(cat "$out/server.pid"))"
    exit 0
fi

stop() {
    [ -f "$out/server.pid" ] || return 0
    kill -- "-$(cat "$out/server.pid")" 2>/dev/null || true
    rm -f "$out/server.pid"
}
trap stop EXIT
echo "== drive Quiet"
rc=0
"$toolchain/pwvenv/bin/python" -u "$kit/ui_acceptance.py" --out "$out" --server-pid "$(cat "$out/server.pid")" \
    ${only:+--only "$only"} || rc=$?
if [ $rc -eq 0 ]; then
    stop
    rm -rf "$run" "$out/env.sh" "$out/serve.sh"
fi
exit $rc
