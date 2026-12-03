#!/bin/sh
# Every offline package from THIS checkout's commit, and the air-gapped verification image.
# Run on the build host (devbox) at the head to be accepted; then `tests/m7_offline_run.sh`.
#
#   OUT=<new directory> sh tests/m7_offline_build.sh
#
# Inputs (environment):
#   OUT             a new directory for the packages (they stay there)
#   MARS_BUILD      a MARS build: rust/target/release/mars, mars-metadata.json, cargo-src
#                   (default ~/src/m7offline2-mars)
#   MARS_REVISION   the MARS commit that build is of (default efa11979..., the releases')
#   LOCAL_INPUTS    python/, work/ollama, work/models for the optional local-model package
#                   (default ~/src/m7offline2-local; set empty to skip that package)
#   LOCAL_MODEL     the model carried (default qwen2.5:0.5b)
#
# MARS_BUILD for another revision: in rust:1.99.1-bookworm, `cargo build --release --locked -p
# mars` and `cargo metadata --format-version 1 > mars-metadata.json`, with its CARGO_HOME's
# registry/src copied to cargo-src.
#
# The images the build needs must already be present: those the Dockerfile names, the tracer
# (`docker build -t mentis-offline-tracer:bookworm -f tests/offline/tracer.Dockerfile
# tests/offline`, once, with a network) and rust:1.99.1-bookworm.
set -eu

repo=$(cd "$(dirname "$0")/.." && pwd)
out=${OUT:?name a new directory for the packages}
mars=${MARS_BUILD:-$HOME/src/m7offline2-mars}
revision=${MARS_REVISION:-efa1197938105f544e4fd6cfba5d4eb3c57c6018}
local_inputs=${LOCAL_INPUTS-$HOME/src/m7offline2-local}
model=${LOCAL_MODEL:-qwen2.5:0.5b}
heavy() {
    if [ "${MENTIS_HEAVY_HELD:-}" = 1 ]; then
        "$@"
    elif [ -x "$HOME/bin/heavy" ]; then
        "$HOME/bin/heavy" "$@"
    else
        "$@"
    fi
}

cd "$repo"
[ -z "$(git status --porcelain --untracked-files=no)" ] || {
    echo "offline build: the checkout has uncommitted changes; the packages name one commit" >&2
    exit 1
}
v=$(git rev-parse --short=8 HEAD)
mkdir "$out"
out=$(cd "$out" && pwd)

heavy docker build -q -t "mentis-m7offline-build:$v" .
app=$(mktemp -d "${TMPDIR:-/tmp}/m7o-app.XXXXXX")
trap 'rm -rf "$app"' EXIT
docker run --rm --network none --user 0 -v "$app:/transfer" --entrypoint /bin/sh \
    "mentis-m7offline-build:$v" -c "cp -a /opt/mentis/app/. /transfer/ && chown -R $(id -u):$(id -g) /transfer && chmod -R u+w /transfer"
for kind in install update; do
    python3 tools/build_offline_package.py --target "$app/bin" --fluid "$app/share/fluid" \
        --route-table "$app/share/route-table.json" --version "$v.$kind" --out "$out"
done

# the deterministic stand-in runtime: test instrumentation, one file with no dependencies
mkdir "$app/standin"
heavy docker run --rm --network none --user "$(id -u):$(id -g)" -v "$repo/tests/offline:/src:ro" \
    -v "$app/standin:/out" rust:1.99.1-bookworm \
    /usr/local/cargo/bin/rustc --edition 2021 -O /src/mentis_test_runtime.rs -o /out/mentis-test
python3 tools/build_offline_runtime_package.py runtime --mars "$mars/rust/target/release/mars" \
    --runtime "$app/standin/mentis-test" --cargo-metadata "$mars/mars-metadata.json" \
    --cargo-sources "$mars/cargo-src" --mars-revision "$revision" --version "$v" --out "$out"
if [ -n "$local_inputs" ]; then
    heavy python3 tools/build_offline_runtime_package.py local-model --python "$local_inputs/python" \
        --ollama "$local_inputs/work/ollama" --models "$local_inputs/work/models" --model "$model" \
        --ollama-version "${OLLAMA_VERSION:-v0.40.19}" --version "$v" --out "$out"
fi

heavy docker build -q --network none -t "mentis-m7offline:$v" -f tests/offline/Dockerfile \
    --build-arg "INSTALL_ARCHIVE=mentis-offline-$v.install.tar.gz" \
    --build-arg "UPDATE_ARCHIVE=mentis-offline-$v.update.tar.gz" "$out"
ls -l "$out"
cat "$out"/*.sha256
echo "offline build done: version $v, image mentis-m7offline:$v, packages in $out"
