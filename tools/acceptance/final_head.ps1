# The Windows acceptance steps at a release's head, one command each.
#
#   powershell -File tools\acceptance\final_head.ps1 -Step <step> [-Release <release folder>] [-Evidence <dir>]
#
# Steps (run from a clean checkout of the release's commit; the venv is C:\Work\Mentis-test-venv):
#   upgrade   DAY-TO-DAY upgrade rehearsal on ONE copy of the production Brain (read-only source), killed
#             part way, finished, checked, deleted. -ExpectTo is the release's last migration (default 8).
#   load      the 1/4/8/16 load gate against TEST (quiet machine only: refuses if integrating.lock is held or
#             a cargo/pytest job is running); p95 and failures against m0-load-baseline.json, 10 % slack.
#   nopython  the no-Python Windows acceptance (tests\m7_windows_no_python.ps1); builds mentis.exe and the
#             stand-in runtime first (a release holds neither).
#   front     the Windows front tier: tests\front\ files that need R1 fixtures (r1-fixtures, brain-copy-master).
#   all       upgrade, nopython, front, then load (the one that needs quiet).
# Offline / air-gapped is devbox: tools\acceptance\final_head_offline.sh.
param(
    [Parameter(Mandatory=$true)][ValidateSet('upgrade','load','nopython','front','all')][string]$Step,
    [string]$Release,
    [string]$Evidence,
    [int]$ExpectFrom = 2,
    [int]$ExpectTo = 8
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$py = 'C:\Work\Mentis-test-venv\Scripts\python.exe'
$head = (git -C $repo rev-parse --short=7 HEAD).Trim()
if (-not $Release) {
    $Release = (Get-ChildItem 'C:\Work\Mentis-env\releases' -Directory | Where-Object { $_.Name -match "-$head-" } |
                Sort-Object LastWriteTime -Descending | Select-Object -First 1).FullName
    if (-not $Release) { throw "no release under C:\Work\Mentis-env\releases was built from $head: pass -Release" }
}
if (-not $Evidence) { $Evidence = "C:\Work\evidence\rust-first-2026-11-28\accept-e2e\final-$head" }
New-Item -ItemType Directory -Force -Path $Evidence | Out-Null
$failed = @()

function Quiet {
    if (Test-Path 'C:\Work\evidence\rust-first-2026-11-28\builders\integrating.lock') { throw 'integrating.lock is held: not a quiet window' }
    $busy = Get-Process cargo, rustc, pytest, python -ErrorAction SilentlyContinue |
        Where-Object { $_.CPU -gt 30 -and $_.Path -notmatch 'Mentis-env\\(releases|test)' }
    if ($busy) { throw "not quiet: $(($busy | ForEach-Object { $_.ProcessName + ' ' + $_.Id }) -join ', ')" }
}

function Upgrade {
    $brain = Join-Path $env:LOCALAPPDATA 'Mentis\Mark-IV\brain'
    $cred = Join-Path $env:LOCALAPPDATA 'Mentis\Mark-IV\brain.owner-auth.json'
    & $py -B -X utf8 (Join-Path $repo 'tools\acceptance\upgrade_rehearsal.py') --source $brain `
        --work 'C:\Work\Mentis-rehearsal\copy1' --out (Join-Path $Evidence 'upgrade.json') --code $repo `
        --credential $cred --expect-from $ExpectFrom --expect-to $ExpectTo
    if ($LASTEXITCODE) { throw "upgrade rehearsal exit $LASTEXITCODE" }
}

function Load {
    Quiet
    & $py -I -B (Join-Path $repo 'tools\acceptance\load_check.py') run --out (Join-Path $Evidence 'load')
    if ($LASTEXITCODE) { throw "load gate exit $LASTEXITCODE" }
}

function NoPython {
    $env:CARGO_TARGET_DIR = 'C:\Work\Mentis-env\cargo-target\accept2'
    Push-Location $repo
    try {
        cargo build --release --locked -p mentis-install
        if ($LASTEXITCODE) { throw 'cargo build mentis-install failed' }
    } finally { Pop-Location }
    $standIn = Join-Path $Evidence 'mentis-test.exe'
    rustc --edition 2021 -O -C target-feature=+crt-static (Join-Path $repo 'tests\offline\mentis_test_runtime.rs') -o $standIn
    if ($LASTEXITCODE) { throw 'rustc stand-in failed' }
    & powershell -NoProfile -File (Join-Path $repo 'tests\m7_windows_no_python.ps1') `
        -Mentis (Join-Path $env:CARGO_TARGET_DIR 'release\mentis.exe') `
        -Server (Join-Path $Release 'bin\mentis-server.exe') -Mcp (Join-Path $Release 'bin\mentis-mcp.exe') `
        -FluidDist (Join-Path $Release 'code\apps\fluid-web\dist') -Mars (Join-Path $Release 'bin\mars.exe') `
        -StandIn $standIn -Evidence (Join-Path $Evidence 'nopython')
    if ($LASTEXITCODE) { throw "no-Python acceptance exit $LASTEXITCODE" }
}

function Front {
    $env:MENTIS_R1_FIXTURES = 'C:\Work\Mentis-workspace\r1-fixtures'
    Push-Location $repo
    try {
        # test_wrote_nothing.py (row I) is the item the integration gate cannot run on Linux.
        & $py -B -m pytest tests/front/test_wrote_nothing.py -q
        if ($LASTEXITCODE) { throw "tests/front/test_wrote_nothing.py exit $LASTEXITCODE" }
        & $py -B -m pytest tests/front -q --deselect tests/front/test_kill.py -m "not live"
        if ($LASTEXITCODE) { throw "tests/front exit $LASTEXITCODE" }
    } finally { Pop-Location }
}

$steps = if ($Step -eq 'all') { 'Upgrade', 'NoPython', 'Front', 'Load' } else { @(@{ upgrade='Upgrade'; load='Load'; nopython='NoPython'; front='Front' }[$Step]) }
foreach ($s in $steps) {
    Write-Host "== $s at $head ($Release)"
    try { & $s } catch { Write-Host "FAIL ${s}: $_"; $failed += $s }
}
if ($failed) { Write-Host "FAILED: $($failed -join ', ')"; exit 1 }
Write-Host "all passed: $($steps -join ', ')"
