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
