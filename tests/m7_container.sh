#!/bin/sh
# Linux M7 acceptance slice: build the runtime image, prove Python is absent, and start it with a
# Brain supplied only through the mounted volume. Run under `~/bin/heavy` on devbox.
set -eu

brain=${MENTIS_M7_BRAIN:?MENTIS_M7_BRAIN must name a disposable Brain copy}
image=${MENTIS_M7_IMAGE:-mentis-m7:test}
name="mentis-m7-$$"
work=$(mktemp -d "${TMPDIR:-/tmp}/mentis-m7-container.XXXXXX")
mounted="$work/brain"
cleanup() {
    docker rm -f "$name" >/dev/null 2>&1 || true
    case "$work" in "${TMPDIR:-/tmp}"/mentis-m7-container.*) rm -rf "$work" ;; esac
}
trap cleanup EXIT INT TERM

docker build -t "$image" .
if docker run --rm --entrypoint /usr/bin/python3 "$image" -V >/dev/null 2>&1; then
    echo "runtime image unexpectedly contains Python" >&2
    exit 1
fi
cp -a "$brain" "$mounted"
# A bind mount keeps host numeric ownership. This disposable copy is writable by the image's
# unprivileged user; the source Brain is never opened for writing or changed.
chmod -R a+rwX "$mounted"
docker run -d --name "$name" -p 127.0.0.1::8760 \
    -v "$mounted:/var/lib/mentis/brain" "$image" >/dev/null

i=0
while [ "$i" -lt 60 ]; do
    state=$(docker inspect -f '{{.State.Status}}' "$name")
    [ "$state" = running ] || {
        docker logs "$name" >&2
        exit 1
    }
    logs=$(docker logs "$name" 2>&1 || true)
    case "$logs" in
        *"answering on"*)
            address=$(docker port "$name" 8760/tcp | sed -n '1s/.*://p')
            status=$(curl -sS -o /dev/null -w '%{http_code}' \
                -H 'X-Mentis-Client: 1' "http://127.0.0.1:$address/api/pulse" || true)
            # A published container connection arrives through its bridge, not loopback. Until the
            # Rust owner-auth acceptance below logs in, 401 is the correct exposed-server boundary.
            case "$status" in 200|401) exit 0 ;; esac
            ;;
    esac
    i=$((i + 1))
    sleep 1
done
docker logs "$name" >&2
echo "Mentis did not start within 60 seconds" >&2
exit 1
