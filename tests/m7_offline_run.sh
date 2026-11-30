#!/bin/sh
# The air-gapped acceptance of what `tests/m7_offline_build.sh` built from this checkout: the
# core installation (`m7_offline_accept.sh`), then local agent execution with the transferred
# runtime package(s) (`m7_offline_agent_accept.sh`). Containers have no network and are removed.
#
#   PACKAGES=<the build's OUT> OUT=<new evidence directory> sh tests/m7_offline_run.sh
#
#   WITH_MODEL=1            also ask the carried local model (minutes on CPU)
#   MENTIS_ORACLE_PYTHON    host Python 3 that reads the evidence (default python3)
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
packages=$(cd "${PACKAGES:?name the build output}" && pwd)
out=${OUT:?name a new evidence directory}
oracle=${MENTIS_ORACLE_PYTHON:-python3}
v=$(git -C "$repo" rev-parse --short=8 HEAD)
image=mentis-m7offline:$v
docker image inspect "$image" >/dev/null 2>&1 || {
    echo "offline run: no image $image; build this commit first (tests/m7_offline_build.sh)" >&2
    exit 1
}
mkdir "$out"
out=$(cd "$out" && pwd)
name=mentis-m7o-core-$$
trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT
failed=0

docker run -d --network none --name "$name" "$image" >/dev/null
if MENTIS_OFFLINE_CONTAINER=$name sh "$repo/tests/m7_offline_accept.sh" >"$out/core.log" 2>&1; then
    tail -n 1 "$out/core.log"
else
    failed=1
    echo "offline core acceptance FAILED:"
    tail -n 20 "$out/core.log"
fi
docker exec "$name" cat /srv/mentis/server.log >"$out/core-server.log" 2>/dev/null || true
docker rm -f "$name" >/dev/null 2>&1 || true

localpkg=
[ -z "${WITH_MODEL:-}" ] || localpkg=$packages/mentis-localmodel-offline-$v.tar.gz
if MENTIS_OFFLINE_CONTAINER=mentis-m7o-agent-$$ MENTIS_OFFLINE_IMAGE=$image \
    RUNTIME_ARCHIVE=$packages/mentis-runtime-offline-$v.tar.gz LOCAL_ARCHIVE=$localpkg \
    MENTIS_ORACLE_PYTHON=$oracle OUT=$out/agent \
    sh "$repo/tests/m7_offline_agent_accept.sh" >"$out/agent.log" 2>&1; then
    tail -n 1 "$out/agent.log"
else
    failed=1
    echo "offline agent acceptance FAILED:"
    tail -n 20 "$out/agent.log"
fi
echo "evidence: $out (version $v)"
exit $failed
