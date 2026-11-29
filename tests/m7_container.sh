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
# The retained fixture is deliberately an old reader's Brain. Migration is an explicit maintenance
# action against this disposable copy; ordinary container startup never changes schema silently.
docker run --rm --entrypoint /opt/mentis/app/bin/mentis \
    -v "$mounted:/var/lib/mentis/brain" "$image" \
    brain migrate --brain /var/lib/mentis/brain >/dev/null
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
            unauthenticated=$(curl -sS -o /dev/null -w '%{http_code}' \
                -H 'X-Mentis-Client: 1' "http://127.0.0.1:$address/api/pulse" || true)
            [ "$unauthenticated" = 401 ] || {
                echo "owner-auth boundary returned HTTP $unauthenticated, expected 401" >&2
                exit 1
            }

            # Configure and exercise owner auth using only the Rust binary in the Python-free
            # runtime. The running gate reloads the credential file for every request.
            docker exec -e MENTIS_M7_PASSPHRASE='container acceptance owner' "$name" \
                /opt/mentis/app/bin/mentis owner set \
                --config /var/lib/mentis/config/mentis.json \
                --passphrase-env MENTIS_M7_PASSPHRASE >/dev/null
            token=$(docker exec -e MENTIS_M7_PASSPHRASE='container acceptance owner' "$name" \
                /opt/mentis/app/bin/mentis owner token \
                --config /var/lib/mentis/config/mentis.json \
                --passphrase-env MENTIS_M7_PASSPHRASE)
            authenticated=$(curl -sS -o "$work/pulse.json" -w '%{http_code}' \
                -H 'X-Mentis-Client: 1' -H "Authorization: Bearer $token" \
                "http://127.0.0.1:$address/api/pulse" || true)
            [ "$authenticated" = 200 ] || {
                echo "authenticated Rust pulse returned HTTP $authenticated, expected 200" >&2
                cat "$work/pulse.json" >&2
                exit 1
            }
            quiet=$(curl -sS -o "$work/quiet.html" -w '%{http_code}' \
                "http://127.0.0.1:$address/" || true)
            [ "$quiet" = 200 ] || {
                echo "Quiet returned HTTP $quiet, expected 200" >&2
                exit 1
            }
            read_status=$(curl -sS -o "$work/conversations.json" -w '%{http_code}' \
                -H 'X-Mentis-Client: 1' -H "Authorization: Bearer $token" \
                "http://127.0.0.1:$address/api/conversations" || true)
            [ "$read_status" = 200 ] || {
                echo "Rust conversation read returned HTTP $read_status, expected 200" >&2
                cat "$work/conversations.json" >&2
                exit 1
            }

            # Record-only posting is not on this branch until M5 integrates. In the Python-free
            # package it must be a declared unavailable capability, never a dead-upstream error.
            post_status=$(curl -sS -o "$work/post.json" -w '%{http_code}' \
                -X POST -H 'Content-Type: application/json' \
                -H 'X-Mentis-Client: 1' -H "Authorization: Bearer $token" --data '{}' \
                "http://127.0.0.1:$address/fluid/api/posts" || true)
            [ "$post_status" = 503 ] || {
                echo "unavailable Record-only post returned HTTP $post_status, expected 503" >&2
                cat "$work/post.json" >&2
                exit 1
            }
            grep -q '"kind": "CapabilityUnavailable"' "$work/post.json"
            grep -q '"capability": "python-capability-host-fluid"' "$work/post.json"
            if grep -q 'Python is not answering' "$work/post.json"; then
                echo "optional capability was reported as a crashed Python core" >&2
                exit 1
            fi
            exit 0
            ;;
    esac
    i=$((i + 1))
    sleep 1
done
docker logs "$name" >&2
echo "Mentis did not start within 60 seconds" >&2
exit 1
