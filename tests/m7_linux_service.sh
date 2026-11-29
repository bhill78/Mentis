#!/usr/bin/env bash
# Real Linux service boundary for M7. Run on devbox after tests/m7_container.sh, under ~/bin/heavy.
set -euo pipefail

image=${MENTIS_M7_IMAGE:-mentis-m7:test}
work=$(mktemp -d "${TMPDIR:-/tmp}/mentis-m7-service.XXXXXX")
unit="mentis-m7-test-$$"
unit_path="$HOME/.config/systemd/user/$unit.service"
cleanup() {
    systemctl --user disable --now "$unit.service" >/dev/null 2>&1 || true
    case "$unit_path" in "$HOME/.config/systemd/user/mentis-m7-test-"*.service) rm -f -- "$unit_path" ;; esac
    systemctl --user daemon-reload >/dev/null 2>&1 || true
    case "$work" in "${TMPDIR:-/tmp}/mentis-m7-service."*) chmod -R u+w "$work" 2>/dev/null || true; rm -rf -- "$work" ;; esac
}
trap cleanup EXIT INT TERM

mkdir -p "$work/package"
# `docker cp` cannot archive a tree intentionally made immutable in the final image on every
# storage driver. The unprivileged runtime user can read it, so stream the package bytes out.
docker run --rm --entrypoint /bin/tar "$image" -C /opt/mentis/app -cf - . \
    | tar -C "$work/package" -xf -
chmod -R u+w "$work/package"

files='{}'
while IFS= read -r -d '' relative; do
    digest=$(sha256sum "$work/package/$relative" | cut -d' ' -f1)
    files=$(jq --arg path "$relative" --arg digest "$digest" '. + {($path): $digest}' <<<"$files")
done < <(cd "$work/package" && find . -type f -printf '%P\0' | sort -z)
jq -n --arg version service-test --argjson files "$files" \
    '{format:1, version:$version, files:$files}' >"$work/package/MENTIS-PACKAGE.json"

port=$((20000 + ($$ % 20000)))
while ss -Hln "sport = :$port" | grep -q .; do port=$((port + 1)); done
"$work/package/bin/mentis" install --package "$work/package" --root "$work/installed" \
    --mode standalone --port "$port" >/dev/null
config="$work/installed/config/mentis.json"
"$work/installed/app/bin/mentis" brain create --config "$config" >/dev/null
MENTIS_M7_PASSPHRASE='service acceptance owner' \
    "$work/installed/app/bin/mentis" owner set --config "$config" \
    --passphrase-env MENTIS_M7_PASSPHRASE >/dev/null
"$work/installed/app/bin/mentis" service install --config "$config" --name "$unit" >/dev/null
"$work/installed/app/bin/mentis" service start --config "$config"

ready=false
for _ in $(seq 1 60); do
    if curl -sS -o /dev/null "http://127.0.0.1:$port/"; then ready=true; break; fi
    sleep 1
done
test "$ready" = true
token=$(MENTIS_M7_PASSPHRASE='service acceptance owner' \
    "$work/installed/app/bin/mentis" owner token --config "$config" \
    --passphrase-env MENTIS_M7_PASSPHRASE)
test "$(curl -sS -o "$work/pulse.json" -w '%{http_code}' -H 'X-Mentis-Client: 1' \
    -H "Authorization: Bearer $token" "http://127.0.0.1:$port/api/pulse")" = 200
"$work/installed/app/bin/mentis" service stop --config "$config"
test "$(systemctl --user is-active "$unit.service" || true)" = inactive
