#!/bin/sh
# Local agent execution on an air-gapped installation: the separately transferred runtime
# package(s) are carried into a `--network none` container, and the installed Mentis dispatches
# requests natively through real MARS to a local runtime. Run on the build host.
#
# Inputs (environment):
#   MENTIS_OFFLINE_IMAGE   image built from tests/offline/Dockerfile (--network none)
#   RUNTIME_ARCHIVE        mentis-runtime-offline-*.tar.gz, beside its .sha256
#   LOCAL_ARCHIVE          mentis-localmodel-offline-*.tar.gz, beside its .sha256 (optional)
#   LOCAL_MODEL            the model it carries (default qwen2.5:0.5b)
#   MENTIS_ORACLE_PYTHON   any host Python 3, to read the evidence (it never writes the Brain)
#   OUT                    a new directory for the evidence
#
# Everything is the installed product's own: `mentis brain create`, the owner's setup, an agent
# Participant added and each request posted through the owner's doors, which hand it to native
# dispatch. Only the check that stopped work does not start again hands a request to dispatch
# directly, through the loopback hand-off with the boot secret from the server's environment.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
name=${MENTIS_OFFLINE_CONTAINER:-mentis-m7offline-agent}
image=${MENTIS_OFFLINE_IMAGE:?name the verification image}
runtime=${RUNTIME_ARCHIVE:?name the runtime package}
localpkg=${LOCAL_ARCHIVE:-}
model=${LOCAL_MODEL:-qwen2.5:0.5b}
oracle=${MENTIS_ORACLE_PYTHON:?name a host Python 3 to read the evidence}
out=${OUT:?name a new evidence directory}
config=/srv/mentis/installed/config/mentis.json
client=/verify/busybox
base=http://127.0.0.1:8760
passphrase='offline agent acceptance owner'

fail() { echo "offline agent acceptance: $*" >&2; exit 1; }
inside() { docker exec "$name" "$@"; }
now() { date +%s; }

mkdir "$out"
cleanup() {
    docker exec "$name" cat /srv/mentis/server.log >"$out/server.log" 2>/dev/null || true
    docker exec "$name" cat /srv/mentis/ollama.log >"$out/ollama.log" 2>/dev/null || true
    if [ -z "${MENTIS_OFFLINE_KEEP:-}" ]; then docker rm -f "$name" >/dev/null 2>&1 || true; fi
}
docker rm -f "$name" >/dev/null 2>&1 || true
# The resolver is pointed at a documentation address, so that any name lookup a process makes is
# an address beyond loopback in its trace.
docker run -d --network none --dns 192.0.2.53 --name "$name" "$image" >/dev/null
trap cleanup EXIT
inside cat /etc/resolv.conf >"$out/resolv.conf"
[ "$(sed -n 's/^nameserver //p' "$out/resolv.conf")" = 192.0.2.53 ] || fail "the resolver is not the sentinel"

# 1. Transfer. The container has no network: files arrive as a removable disk's would.
inside mkdir -p /srv/mentis/transfer
for archive in "$runtime" $localpkg; do
    [ -f "$archive.sha256" ] || fail "$archive has no checksum file"
    docker cp "$archive" "$name:/srv/mentis/transfer/$(basename "$archive")"
    docker cp "$archive.sha256" "$name:/srv/mentis/transfer/$(basename "$archive").sha256"
done
docker exec -u 0 "$name" chmod -R a+rX /srv/mentis/transfer
inside /bin/sh -c 'cd /srv/mentis/transfer && sha256sum -c ./*.sha256' >"$out/transfer-checksums.txt" ||
    fail "a transferred archive does not match its checksum"
docker exec -u 0 "$name" mkdir -p /opt/mentis-runtime
for archive in "$runtime" $localpkg; do
    docker exec -u 0 "$name" tar -xzf "/srv/mentis/transfer/$(basename "$archive")" \
        -C /opt/mentis-runtime --strip-components=1 --no-same-owner
done
docker exec -u 0 "$name" chmod -R a+rX /opt/mentis-runtime
inside /bin/sh -c 'cd /opt/mentis-runtime && for sums in *SHA256SUMS; do sha256sum -c --quiet "$sums" || exit 1; echo "$sums verified: $(wc -l <"$sums") files"; done' \
    >"$out/installed-checksums.txt" || fail "an unpacked runtime file does not match its checksum"
docker exec -u 0 "$name" rm -rf /srv/mentis/transfer

# 2. Install Mentis from its own package and create its Brain.
inside /transfer/install/bin/mentis install \
    --package /transfer/install --root /srv/mentis/installed --mode standalone --portable >"$out/install.txt"
inside /srv/mentis/installed/app/bin/mentis brain create --config "$config" >"$out/brain-create.json"
# One value of a JSON file: `value FILE KEY...`.
value() { "$oracle" -I -c 'import json,sys
value=json.load(open(sys.argv[1]))
for key in sys.argv[2:]: value=value[int(key)] if isinstance(value, list) else value[key]
print(value)' "$@"; }
owner_id=$(value "$out/brain-create.json" owner)
conversation=$(value "$out/brain-create.json" conversation)

# 3. Start the local model server (if carried) and Mentis, each traced.
trace="/verify/strace -f -qq -yy -e trace=connect,sendto,sendmsg,sendmmsg,write,writev"
if [ -n "$localpkg" ]; then
    docker exec -d "$name" /bin/sh -c \
        "set -a; . /opt/mentis-runtime/etc/local-model.env; set +a; exec $trace -o /srv/mentis/ollama.trace /opt/mentis-runtime/ollama/bin/ollama serve >/srv/mentis/ollama.log 2>&1"
    n=0
    until inside "$client" wget -q -T 2 -Y off -O /tmp/ollama.version http://127.0.0.1:11434/api/version; do
        n=$((n + 1)); [ "$n" -lt 60 ] || fail "the local model server did not start"
        sleep 1
    done
    inside "$client" wget -q -T 5 -Y off -O - http://127.0.0.1:11434/api/tags >"$out/ollama-models.json"
fi
settings='set -a; . /opt/mentis-runtime/etc/runtime.env'
[ -z "$localpkg" ] || settings="$settings; . /opt/mentis-runtime/etc/local-model.env"
docker exec -d "$name" /bin/sh -c \
    "$settings; set +a; exec $trace -o /srv/mentis/mentis.trace /srv/mentis/installed/app/bin/mentis start --config $config >/srv/mentis/server.log 2>&1"
n=0
until inside grep -q 'answering on' /srv/mentis/server.log 2>/dev/null; do
    n=$((n + 1)); [ "$n" -lt 30 ] || fail "server did not start"
    sleep 1
done

request() { # method path body header... ; prints the whole HTTP response
    method=$1 path=$2 data=$3
    shift 3
    {
        printf '%s %s HTTP/1.1\r\nHost: 127.0.0.1:8760\r\nX-Mentis-Client: 1\r\n' "$method" "$path"
        for header in "$@"; do printf '%s\r\n' "$header"; done
        printf 'Content-Type: application/json\r\nContent-Length: %s\r\nConnection: close\r\n\r\n%s' "${#data}" "$data"
    } | docker exec -i "$name" "$client" nc -w 10 127.0.0.1 8760
}
setup=$(inside cat /srv/mentis/installed/config/owner-auth.json.setup)
request POST /api/owner/setup "{\"setup_code\":\"$setup\",\"passphrase\":\"$passphrase\"}" |
    grep -q '"ok":true' || fail "owner setup did not authenticate"
token=$(docker exec -e MENTIS_OFFLINE_PASSPHRASE="$passphrase" "$name" \
    /srv/mentis/installed/app/bin/mentis owner token --config "$config" \
    --passphrase-env MENTIS_OFFLINE_PASSPHRASE)
owner="Authorization: Bearer $token"
# The JSON body of a whole HTTP response, into a file.
json_body() { sed '1,/^\r\{0,1\}$/d' >"$1"; }
request POST "/api/conversations/$conversation/participants" \
    "{\"alias\":\"@offline\",\"about\":\"offline acceptance agent\",\"author\":\"$owner_id\",\"op\":\"offline-add\"}" \
    "$owner" >"$out/add-agent.http"
grep -q '^HTTP/1.1 200' "$out/add-agent.http" && grep -q '"created":[[:space:]]*true' "$out/add-agent.http" ||
    fail "the agent could not be added: $(cat "$out/add-agent.http")"
json_body "$out/add-agent.json" <"$out/add-agent.http"
agent=$(value "$out/add-agent.json" participant)
requests=
# The owner asks the agent: `ask NAME RUNTIME MODEL_JSON WORDS`; sets `asked` to the request.
ask() {
    request POST /fluid/api/posts "{\"conversation\":\"$conversation\",\"author\":\"$owner_id\",\"text\":\"$4\",\"parts\":[{\"type\":\"text\",\"text\":\"$4\"}],\"addressed_to\":[\"$agent\"],\"topics\":[],\"because\":null,\"action\":\"ask-participant\",\"op\":\"offline-$1\",\"dispatch\":[{\"participant\":\"$agent\",\"runtime\":\"$2\",\"model\":$3,\"effort\":null,\"persona\":null,\"new_instance\":false,\"coordinate\":false}]}" \
        "$owner" >"$out/ask-$1.http"
    grep -q '^HTTP/1.1 200' "$out/ask-$1.http" || fail "the $1 request was not recorded: $(cat "$out/ask-$1.http")"
    json_body "$out/ask-$1.json" <"$out/ask-$1.http"
    asked=$(value "$out/ask-$1.json" expectations 0) || fail "the $1 post owes nothing: $(cat "$out/ask-$1.http")"
    requests="$requests${requests:+,}\"$1\":\"$asked\""
}
server_pid=$(inside "$client" pgrep mentis-server | head -n 1)
[ -n "$server_pid" ] || fail "no server process"
secret=$(inside /bin/sh -c "tr '\\0' '\\n' </proc/$server_pid/environ" | sed -n 's/^MENTIS_BOOT_SECRET=//p')
[ "${#secret}" -eq 64 ] || fail "the server's boot secret is not 64 random hex characters"

dispatch() { # request id
    request POST /private/dispatch "{\"expectation\":\"$1\"}" "X-Mentis-Boot-Secret: $secret" |
        grep -q '^HTTP/1.1 202' || fail "native dispatch did not accept $1"
}
working() { request GET /api/working '' "$owner"; }
search() { request GET "/fluid/api/search?conversation=$conversation&q=$1" '' "$owner"; }
idle() { working | grep -q '"open":[[:space:]]*\[\]'; }
wait_idle() { # seconds what
    until=$(($(now) + $1))
    until idle; do
        [ "$(now)" -lt "$until" ] || fail "$2 still has an open run after $1 s"
        sleep 1
    done
}
# What the record says of a request so far, from a copy of the running server's Brain.
acts() {
    rm -rf "$out/live"
    docker cp "$name:/srv/mentis/installed/data/brain" "$out/live" >/dev/null
    "$oracle" -I "$here/offline/check_agent_record.py" acts "$out/live" "$1"
}
refused() { acts "$1" | grep '^delivery-failed'; }

# 4. Request -> native dispatch -> MARS -> local runtime -> answer.
begun=$(now)
ask answer mentis-test null 'Say the offline answer.'
answer=$asked
until search offline%20local%20runtime%20answer | grep -q 'offline local runtime answer'; do
    if why=$(refused "$answer"); then fail "the answer was refused: $why"; fi
    [ $(($(now) - begun)) -lt 60 ] || fail "no answer within 60 s"
    sleep 1
done
answered_after=$(($(now) - begun))
wait_idle 30 "the answered request"

# 5. An owner stop, on a run that would otherwise never end.
begun=$(now)
ask hold mentis-test null 'OFFLINE_OWNER_STOP_HOLD: work until the owner stops it.'
hold=$asked
until working | tee "$out/working-held.http" | grep -q '"state":[[:space:]]*"running"'; do
    if why=$(refused "$hold"); then fail "the held request was refused: $why"; fi
    [ $(($(now) - begun)) -lt 60 ] || fail "the held run never started"
    sleep 1
done
idle && fail "the held run ended by itself"
request POST "/api/work/$hold/stop" '{"because":"offline owner stop"}' "$owner" >"$out/stop.http"
grep -q '^HTTP/1.1 200' "$out/stop.http" && grep -q '"asked":[[:space:]]*true' "$out/stop.http" ||
    fail "the owner stop was not taken to the running session: $(cat "$out/stop.http")"
wait_idle 20 "the stopped request"
# What the owner stopped does not start again, even when handed to dispatch again.
dispatch "$hold"
sleep 8
idle || fail "stopped work started again"
acts "$hold" >"$out/hold-acts.txt"
[ "$(grep -c '^execution-started' "$out/hold-acts.txt")" -eq 1 ] || fail "stopped work started again"

# 6. A remote runtime is unavailable promptly. Native dispatch refuses it in the server's log;
# unlike Python it records nothing against the request (reported in record.json).
begun=$(now)
ask remote claude null 'This asks a remote runtime that an air-gapped machine cannot reach.'
remote=$asked
until inside grep "native dispatch $remote refused" /srv/mentis/server.log >"$out/remote-refused.txt"; do
    [ $(($(now) - begun)) -lt 15 ] || fail "a remote runtime was not refused within 15 s"
    sleep 1
done
remote_after=$(($(now) - begun))
idle || fail "a remote runtime has an open run"

# 7. A real local model answers.
local_after=
if [ -n "$localpkg" ]; then
    begun=$(now)
    ask local local "\"$model\"" 'What is two plus three? Reply with one short sentence.'
    local_request=$asked
    seen=
    until acts "$local_request" >"$out/local-acts.txt" &&
        grep -Eq '^(result-returned|delivery-failed)' "$out/local-acts.txt"; do
        if inside grep -q "native dispatch $local_request refused" /srv/mentis/server.log; then
            fail "the local model request was refused: see server.log"
        fi
        if [ -z "$seen" ] && ! idle; then
            working >"$out/working-local.http"
            seen=yes
        fi
        [ $(($(now) - begun)) -lt "${LOCAL_WAIT_S:-900}" ] || fail "the local model did not finish"
        sleep 2
    done
    local_after=$(($(now) - begun))
    grep -q '^result-returned' "$out/local-acts.txt" ||
        fail "the local model run failed: $(cat "$out/local-acts.txt")"
    wait_idle 60 "the local model request"
fi
working >"$out/working-end.http"

# 8. Nothing but loopback exists, and nothing else was tried.
inside "$client" ip addr >"$out/ip-addr.txt"
inside "$client" ip route >"$out/ip-route.txt"
[ ! -s "$out/ip-route.txt" ] || fail "an air-gapped container has a route"
if grep -q 'eth[0-9]' "$out/ip-addr.txt"; then fail "an air-gapped container has an interface"; fi
inside "$client" ps -o pid,args >"$out/processes.txt"
inside "$client" pkill mentis-server || fail "the server was not running at the end"
n=0
while inside "$client" pgrep mentis-server >/dev/null 2>&1; do
    n=$((n + 1)); [ "$n" -lt 40 ] || fail "server did not stop"
    sleep 1
done
if [ -n "$localpkg" ]; then
    inside "$client" pkill ollama || true
    sleep 2
fi
rm -rf "$out/live"
docker cp "$name:/srv/mentis/installed/data/brain" "$out/brain-after"
docker cp "$name:/srv/mentis/mentis.trace" "$out/mentis.trace"
traces="$out/mentis.trace"
if [ -n "$localpkg" ]; then
    docker cp "$name:/srv/mentis/ollama.trace" "$out/ollama.trace"
    traces="$traces $out/ollama.trace"
fi
# shellcheck disable=SC2086
"$oracle" -I "$here/offline/check_agent_record.py" network $traces >"$out/network.json" ||
    fail "a process reached beyond loopback: see network.json"
local_flag=
[ -z "$localpkg" ] || local_flag=--local-model
printf '{"owner":"%s","agent":"%s","conversation":"%s","requests":{%s}}\n' \
    "$owner_id" "$agent" "$conversation" "$requests" >"$out/seeded.json"
"$oracle" -I "$here/offline/check_agent_record.py" record "$out/brain-after" "$out/seeded.json" $local_flag \
    >"$out/record.json" || fail "the record is not as expected"

echo "offline agent acceptance passed: answer=${answered_after}s owner-stop=ok remote-refused=${remote_after}s local-model=${local_after:-not carried}${local_after:+s}"
