#!/bin/sh
# Offline packages + air-gapped run at a commit: ONE command, on devbox, inside the shared heavy lock.
#
#   ssh devbox 'cd ~/src/rust-accept && git fetch -q && git checkout -q --detach <commit> && \
#               ~/bin/heavy sh tools/acceptance/final_head_offline.sh [WITH_MODEL=1] [LOCAL_WAIT_S=1800]'
#
# Needs a clean tree at the commit. Output: ~/src/accept-rehearsal/offline-{pkg,run}-<short>.
# WITH_MODEL=1 also ships and runs the local model (about 11 minutes on an idle devbox; give it
# LOCAL_WAIT_S=1800 when the box is busy: the 900 s default is tight).
set -eu
for kv in "$@"; do export "$kv"; done
cd "$(dirname "$0")/../.."

# This entry point owns one shared heavy slot for the entire acceptance.  Tell the
# package builder not to enter the helper again: a nested helper needs a second
# slot and can leave this acceptance waiting behind unrelated work while it
# already holds the first one.
heavy_lock=$(readlink "/proc/$$/fd/9" 2>/dev/null || true)
case "$heavy_lock" in
    "$HOME"/.heavy.1.lock|"$HOME"/.heavy.2.lock) export MENTIS_HEAVY_HELD=1 ;;
    *) echo "run final_head_offline.sh inside $HOME/bin/heavy" >&2; exit 1 ;;
esac

if [ -n "$(git status --porcelain --untracked-files=all)" ]; then
    echo "the tree is not clean: a package of it would not be of the commit" >&2
    exit 1
fi
short=$(git rev-parse --short=8 HEAD)
base=${REHEARSAL_DIR:-$HOME/src/accept-rehearsal}
export MENTIS_ORACLE_PYTHON=${MENTIS_ORACLE_PYTHON:-$HOME/src/oracle-venv-312/bin/python}
OUT=$base/offline-pkg-$short sh tests/m7_offline_build.sh
PACKAGES=$base/offline-pkg-$short OUT=$base/offline-run-$short sh tests/m7_offline_run.sh
echo "offline acceptance passed at $short: $base/offline-run-$short"
