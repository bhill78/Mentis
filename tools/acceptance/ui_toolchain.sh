#!/bin/sh
# The browser toolchain of the UI acceptance (tools/acceptance/ui_acceptance.sh), in one directory
# and with no change to the system: a Python venv with Playwright (the test client) and the ACP
# library (the offline stand-in runtime), headless Chromium with the shared libraries and fonts it
# lacks (Debian packages extracted into the directory), and Node for the web build.
#
#   sh tools/acceptance/ui_toolchain.sh [DIR]        default ~/tmp/ui-acceptance
#
# Linux (Debian) only. Safe to run again: what is there is kept.
set -eu
T=${1:-$HOME/tmp/ui-acceptance}
mkdir -p "$T"
cd "$T"

[ -x pwvenv/bin/python ] || python3 -m venv pwvenv
pwvenv/bin/python -c "import playwright, acp" 2>/dev/null ||
    pwvenv/bin/pip install -q playwright agent-client-protocol==0.12.1

PLAYWRIGHT_BROWSERS_PATH="$T/pwb"
export PLAYWRIGHT_BROWSERS_PATH
shell=$(ls pwb/chromium_headless_shell-*/chrome-headless-shell-linux64/chrome-headless-shell 2>/dev/null | head -1 || true)
if [ -z "$shell" ]; then
    pwvenv/bin/playwright install chromium
    shell=$(ls pwb/chromium_headless_shell-*/chrome-headless-shell-linux64/chrome-headless-shell | head -1)
fi

lib="$T/root/usr/lib/x86_64-linux-gnu"
if LD_LIBRARY_PATH="$lib" ldd "$shell" | grep -q "not found" || [ ! -d root/usr/share/fonts ]; then
    mkdir -p debs root
    wanted="libnspr4 libnss3 libatk1.0-0t64 libatk-bridge2.0-0t64 libx11-6 libxcomposite1 libxdamage1
        libxext6 libxfixes3 libxrandr2 libgbm1 libxcb1 libxkbcommon0 libasound2t64 libatspi2.0-0t64
        fonts-dejavu-core fonts-liberation libfontconfig1 libgl1-mesa-dri libegl1"
    # What installing them would add to this system: exactly those packages are fetched.
    names=$(apt-get -s install --no-install-recommends $wanted | awk '$1 == "Inst" {print $2}')
    if [ -n "$names" ]; then (cd debs && apt-get download -q $names); fi
    for deb in debs/*.deb; do [ -e "$deb" ] && dpkg -x "$deb" root; done
fi
if LD_LIBRARY_PATH="$lib" ldd "$shell" | grep "not found"; then
    echo "headless Chromium still lacks libraries" >&2
    exit 1
fi
cat > fonts.conf <<EOF
<?xml version="1.0"?><!DOCTYPE fontconfig SYSTEM "fonts.dtd">
<fontconfig><dir>$T/root/usr/share/fonts</dir><dir>/usr/share/fonts</dir><cachedir>$T/fontcache</cachedir></fontconfig>
EOF

if [ ! -x node/bin/node ]; then
    version=$(curl -fsS https://nodejs.org/dist/index.json |
        python3 -c 'import json,sys; print(next(r["version"] for r in json.load(sys.stdin) if r["version"].startswith("v22.")))')
    archive="node-$version-linux-x64.tar.xz"
    curl -fsSO "https://nodejs.org/dist/$version/$archive"
    curl -fsS "https://nodejs.org/dist/$version/SHASUMS256.txt" | grep " $archive\$" | sha256sum -c
    tar xJf "$archive"
    rm "$archive"
    ln -sfn "node-$version-linux-x64" node
fi
rm -rf debs
echo "toolchain ready: $T"
