#!/bin/sh
# Run inside the disposable no-NIC Debian VM after the two archives are staged and extracted.
set -eu

root=/opt/m7offline
base=http://127.0.0.1:8760
config=$root/config/mentis.json
phrase='M7 offline VM Record-only post'
passphrase='offline VM acceptance owner'

fail() { echo "offline VM acceptance: $*" >&2; exit 1; }
setup=$(cat "$root/config/owner-auth.json.setup")
curl --noproxy '*' --fail --max-time 5 -sS -o /var/tmp/setup.json \
    -H 'X-Mentis-Client: 1' -H 'Content-Type: application/json' \
    --data "{\"setup_code\":\"$setup\",\"passphrase\":\"$passphrase\"}" \
    "$base/api/owner/setup"
jq -e '.ok == true' /var/tmp/setup.json >/dev/null
curl --noproxy '*' --fail --max-time 5 -sS -o /var/tmp/login.json \
    -H 'X-Mentis-Client: 1' -H 'Content-Type: application/json' \
    --data "{\"passphrase\":\"$passphrase\"}" "$base/api/owner/login"
jq -e '.ok == true' /var/tmp/login.json >/dev/null
token=$(MENTIS_OFFLINE_PASSPHRASE="$passphrase" "$root/app/bin/mentis" owner token \
    --config "$config" --passphrase-env MENTIS_OFFLINE_PASSPHRASE)
headers="Authorization: Bearer $token"
curl --noproxy '*' --fail --max-time 5 -sS -o /var/tmp/participants.json \
    -H 'X-Mentis-Client: 1' -H "$headers" "$base/api/participants?limit=1"
curl --noproxy '*' --fail --max-time 5 -sS -o /var/tmp/conversations.json \
    -H 'X-Mentis-Client: 1' -H "$headers" "$base/api/conversations"
author=$(jq -r '.participants[0].participant' /var/tmp/participants.json)
conversation=$(jq -r '.conversations[0].id' /var/tmp/conversations.json)
[ "$author" != null ] && [ "$conversation" != null ] || fail 'new Brain lacks owner/conversation'
payload=$(jq -cn --arg c "$conversation" --arg a "$author" --arg t "$phrase" \
    '{conversation:$c,author:$a,text:$t,action:"record-only",op:"m7-offline-vm-record-1"}')
curl --noproxy '*' --fail --max-time 5 -sS -o /var/tmp/made.json \
    -H 'X-Mentis-Client: 1' -H "$headers" -H 'Content-Type: application/json' \
    --data "$payload" "$base/fluid/api/posts"
post=$(jq -r .post /var/tmp/made.json)
curl --noproxy '*' --fail --max-time 5 -sS -o /var/tmp/read.json \
    -H 'X-Mentis-Client: 1' -H "$headers" "$base/fluid/api/posts?ids=$post"
jq -e --arg text "$phrase" '.posts[0].parts[0].text == $text' /var/tmp/read.json >/dev/null
curl --noproxy '*' --fail --max-time 5 -sS -G -o /var/tmp/find.json \
    -H 'X-Mentis-Client: 1' -H "$headers" --data-urlencode "conversation=$conversation" \
    --data-urlencode 'q=M7 offline VM' "$base/fluid/api/search"
grep -q "$phrase" /var/tmp/find.json || fail 'FTS did not find VM post'

unavailable=$(jq -cn --arg c "$conversation" --arg a "$author" \
    '{conversation:$c,author:$a,text:"offline runtime probe",action:"ask-mentis",op:"m7-offline-vm-unavailable"}')
status=$(curl --noproxy '*' --max-time 5 -sS -o /var/tmp/unavailable.json -w '%{http_code}' \
    -H 'X-Mentis-Client: 1' -H "$headers" -H 'Content-Type: application/json' \
    --data "$unavailable" "$base/fluid/api/posts")
[ "$status" = 503 ] || fail "absent runtime returned HTTP $status"
jq -e '.kind == "CapabilityUnavailable"' /var/tmp/unavailable.json >/dev/null
timeout 5 "$root/app/bin/mentis" update --config "$config" >/var/tmp/online-update.out 2>&1 && \
    fail 'update without a transferred package unexpectedly succeeded'
grep -q -- '--package' /var/tmp/online-update.out || fail 'online update did not refuse explicitly'

systemctl stop mentis-offline.service
"$root/app/bin/mentis" update --package /var/tmp/m7-update --config "$config"
[ "$(jq -r .version "$root/app/MENTIS-PACKAGE.json")" = "$(jq -r .version /var/tmp/m7-update/MENTIS-PACKAGE.json)" ]
systemd-run --unit=mentis-offline-after-update --property=WorkingDirectory="$root/app" \
    "$root/app/bin/mentis" start --config "$config" >/dev/null
n=0
until curl --noproxy '*' --fail --max-time 2 -sS -o /dev/null -H 'X-Mentis-Client: 1' \
    "$base/api/pulse"; do n=$((n + 1)); [ "$n" -lt 20 ] || fail 'restart timed out'; sleep 1; done
curl --noproxy '*' --fail --max-time 5 -sS -o /var/tmp/after.json \
    -H 'X-Mentis-Client: 1' -H "$headers" "$base/fluid/api/posts?ids=$post"
grep -q "$phrase" /var/tmp/after.json || fail 'data was not intact after update/restart'

[ "$(find /sys/class/net -mindepth 1 -maxdepth 1 -printf '%f\n')" = lo ] || fail 'VM has a NIC'
[ -z "$(ip route show)" ] || fail 'VM has an IP route'
echo "offline VM acceptance passed: owner=$author conversation=$conversation post=$post"
