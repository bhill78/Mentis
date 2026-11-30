#!/bin/sh
# End-to-end M7 offline acceptance. The image must already have been built with
# tests/offline/Dockerfile and run with `--network none` under this name.
set -eu

name=${MENTIS_OFFLINE_CONTAINER:-mentis-m7offline-accept}
config=/srv/mentis/installed/config/mentis.json
client=/verify/busybox
base=http://127.0.0.1:8760
passphrase='offline acceptance owner'

fail() { echo "offline acceptance: $*" >&2; exit 1; }
body() { docker exec "$name" cat "/tmp/$1.body"; }
get() {
    key=$1 path=$2 token=${3:-}
    if [ -n "$token" ]; then
        docker exec "$name" "$client" wget -q -T 5 -Y off -O "/tmp/$key.body" \
            --header='X-Mentis-Client: 1' --header="Authorization: Bearer $token" "$base$path"
    else
        docker exec "$name" "$client" wget -q -T 5 -Y off -O "/tmp/$key.body" \
            --header='X-Mentis-Client: 1' "$base$path"
    fi
}
post() {
    key=$1 path=$2 data=$3 token=${4:-}
    if [ -n "$token" ]; then
        docker exec "$name" "$client" wget -q -T 5 -Y off -O "/tmp/$key.body" \
            --header='X-Mentis-Client: 1' --header='Content-Type: application/json' \
            --header="Authorization: Bearer $token" --post-data "$data" "$base$path"
    else
        docker exec "$name" "$client" wget -q -T 5 -Y off -O "/tmp/$key.body" \
            --header='X-Mentis-Client: 1' --header='Content-Type: application/json' \
            --post-data "$data" "$base$path"
    fi
}
start() {
    docker exec -d "$name" /bin/sh -c \
        "exec /srv/mentis/installed/app/bin/mentis start --config $config >/srv/mentis/server.log 2>&1"
    n=0
    until docker exec "$name" grep -q 'answering on' /srv/mentis/server.log 2>/dev/null; do
        n=$((n + 1)); [ "$n" -lt 30 ] || fail "server did not start"
        sleep 1
    done
}
stop() {
    docker exec "$name" "$client" pkill mentis-server || true
    n=0
    while docker exec "$name" "$client" pgrep mentis-server >/dev/null 2>&1; do
        n=$((n + 1)); [ "$n" -lt 20 ] || fail "server did not stop"
        sleep 1
    done
}

if ! docker exec "$name" test -f "$config"; then
    docker exec "$name" /transfer/install/bin/mentis install \
        --package /transfer/install --root /srv/mentis/installed --mode standalone --portable
    docker exec "$name" /transfer/install/bin/mentis brain create --config "$config"
fi
start
setup=$(docker exec "$name" cat /srv/mentis/installed/config/owner-auth.json.setup)
post setup /api/owner/setup "{\"setup_code\":\"$setup\",\"passphrase\":\"$passphrase\"}"
grep -q '"ok":true' <<EOF || fail "owner setup did not authenticate"
$(body setup)
EOF
if docker exec "$name" test -e /srv/mentis/installed/config/owner-auth.json.setup; then
    fail "one-time setup code was not consumed"
fi
post login /api/owner/login "{\"passphrase\":\"$passphrase\"}"
grep -q '"ok":true' <<EOF || fail "local-provider sign-in failed"
$(body login)
EOF
token=$(docker exec -e MENTIS_OFFLINE_PASSPHRASE="$passphrase" "$name" \
    /srv/mentis/installed/app/bin/mentis owner token --config "$config" \
    --passphrase-env MENTIS_OFFLINE_PASSPHRASE)

get participants '/api/participants?limit=1' "$token"
get conversations /api/conversations "$token"
author=$(body participants | sed -n 's/.*"participant":[[:space:]]*"\([^"]*\)".*/\1/p')
conversation=$(body conversations | sed -n 's/.*"id":[[:space:]]*"\([^"]*\)".*/\1/p')
[ -n "$author" ] && [ -n "$conversation" ] || fail "new Brain lacks owner/conversation"
record='M7 offline Record-only post'
post made /fluid/api/posts \
    "{\"conversation\":\"$conversation\",\"author\":\"$author\",\"text\":\"$record\",\"action\":\"record-only\",\"op\":\"m7-offline-record-1\"}" "$token"
post_id=$(body made | sed -n 's/.*"post":[[:space:]]*"\([^"]*\)".*/\1/p')
[ -n "$post_id" ] || fail "Record-only response named no post"
get read "/fluid/api/posts?ids=$post_id" "$token"
grep -q "$record" <<EOF || fail "Record-only post did not read back"
$(body read)
EOF
get find "/fluid/api/search?conversation=$conversation&q=M7%20offline" "$token"
grep -q "$record" <<EOF || fail "FTS did not find the post"
$(body find)
EOF

# A richer action requires the deliberately absent runtime. It must refuse in five seconds,
# rather than attempting a remote fallback or hanging.
unavailable_data="{\"conversation\":\"$conversation\",\"author\":\"$author\",\"text\":\"offline runtime probe\",\"action\":\"ask-mentis\",\"op\":\"m7-offline-unavailable\"}"
unavailable=$(printf 'POST /fluid/api/posts HTTP/1.1\r\nHost: 127.0.0.1:8760\r\nX-Mentis-Client: 1\r\nAuthorization: Bearer %s\r\nContent-Type: application/json\r\nContent-Length: %s\r\nConnection: close\r\n\r\n%s' \
    "$token" "${#unavailable_data}" "$unavailable_data" | \
    docker exec -i "$name" "$client" nc -w 5 127.0.0.1 8760)
grep -q '503 Service Unavailable' <<EOF || fail "ask-mentis did not refuse promptly"
$unavailable
EOF
grep -q 'CapabilityUnavailable' <<EOF || fail "missing prompt unavailable response"
$unavailable
EOF

stop
docker exec "$name" /srv/mentis/installed/app/bin/mentis update \
    --package /transfer/update --config "$config"
version_of() { docker exec "$name" sed -n 's/.*"version":[[:space:]]*"\([^"]*\)".*/\1/p' "$1/MENTIS-PACKAGE.json"; }
expected=$(version_of /transfer/update)
active=$(version_of /srv/mentis/installed/app)
[ -n "$expected" ] && [ "$active" = "$expected" ] || fail "update manifest was not activated: $active"
start
get after "/fluid/api/posts?ids=$post_id" "$token"
grep -q "$record" <<EOF || fail "post was not intact after update/restart"
$(body after)
EOF
get find_after "/fluid/api/search?conversation=$conversation&q=M7%20offline" "$token"
grep -q "$record" <<EOF || fail "FTS was not intact after update/restart"
$(body find_after)
EOF

docker exec "$name" "$client" ip addr | grep -q '127.0.0.1' || fail "loopback missing"
if docker exec "$name" "$client" ip addr | grep -q 'eth[0-9]'; then
    fail "network-none container unexpectedly has an Ethernet interface"
fi
# A remote identity provider is not configured here, and says so at once.
provider=$(printf 'GET /owner/oidc/start?provider=remote HTTP/1.1\r\nHost: 127.0.0.1:8760\r\nConnection: close\r\n\r\n' |
    docker exec -i "$name" "$client" nc -w 5 127.0.0.1 8760)
grep -q '404 Not Found' <<EOF || fail "an absent remote identity provider did not answer not-configured"
$provider
EOF
echo "offline acceptance passed: owner=$author conversation=$conversation post=$post_id"
