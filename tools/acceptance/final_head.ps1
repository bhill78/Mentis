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
    if (-not $Release) { throw "no release under C:\Work\Mentis-env\releases was built from ${head}: pass -Release" }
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
    $fixtures = 'C:\Work\Mentis-workspace\r1-fixtures'
    $needGb = 20
    # Each front test copies brain-copy-master (about 4.5 GB) under the temp folder: fail clearly, early.
    $tempRoot = [System.IO.Path]::GetTempPath()
    $drive = New-Object System.IO.DriveInfo ($tempRoot.Substring(0, 1))
    $freeGb = [math]::Round($drive.AvailableFreeSpace / 1GB, 1)
    if ($freeGb -lt $needGb) { throw "front step needs >= $needGb GB free for its Brain copies on $($drive.Name) (temp): $freeGb GB free" }
    $target = 'C:\Work\Mentis-env\cargo-target\accept2'
    $probeTarget = 'C:\Work\Mentis-env\cargo-target\accept2-probe'
    $work = Join-Path $Evidence 'front-build'
    $tempBase = Join-Path $tempRoot "mentis-front-accept-$head"
    New-Item -ItemType Directory -Force -Path $work | Out-Null
    Push-Location $repo
    try {
        # The front under test, built from this head: the launcher and the server it starts (the launcher
        # finds mentis-server.exe beside itself) ...
        $env:CARGO_TARGET_DIR = $target
        cargo build --release --locked -p mentis-server --bin mentis-launch --bin mentis-server
        if ($LASTEXITCODE) { throw 'cargo build mentis-launch/mentis-server failed' }
        # ... and the tail-probe build the mirror tests ask for, in its own target so it never replaces the above.
        $env:CARGO_TARGET_DIR = $probeTarget
        cargo build --release --locked -p mentis-server --bin mentis-server --features tail-probe
        if ($LASTEXITCODE) { throw 'cargo build tail-probe mentis-server failed' }
        $probe = Join-Path $work 'tail-probe\mentis-server.exe'
        New-Item -ItemType Directory -Force -Path (Split-Path $probe) | Out-Null
        Copy-Item (Join-Path $probeTarget 'release\mentis-server.exe') $probe -Force
        Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
        # test_front_forms.py and test_launcher_standins.py start the checkout's own target\debug binaries.
        cargo build --locked -p mentis-server --bin mentis-launch --bin mentis-server
        if ($LASTEXITCODE) { throw 'cargo build (debug) mentis-launch/mentis-server failed' }

        # The UI build of PY_COMMIT's checkout (tools/r1/common.py), the one PY-ALONE serves, so both sides of a
        # differential serve the same files. It is gitignored: a re-cloned fixture has none until it is built.
        $dist = Join-Path $fixtures 'py-3dea184\apps\fluid-web\dist'
        if (-not (Test-Path (Join-Path $dist 'index.html'))) { throw "no UI build in the R1 fixture: run 'npm ci; npm run build' in $(Split-Path $dist)" }
        # As docs/rust/R1-acceptance.md, row I (line 154): the launcher, attached, with the five placeholders.
        $command = @((Join-Path $target 'release\mentis-launch.exe'), '{brain}', '--port', '{port}', '--workspace', '{ws}',
            '--mars', '{mars}', '--python', (Join-Path $fixtures 'venv\Scripts\python.exe'), '--code', $repo,
            '--dist', $dist, '--run-dir', '{run}', '--attached')
        $env:MENTIS_UNDER_TEST = ConvertTo-Json -Compress -InputObject $command
        $env:MENTIS_R3_FRONT = $probe
        $env:MENTIS_R1_FIXTURES = $fixtures
        # Their copies go in one folder this step owns, removed afterwards (a failure too).
        $base = @('--basetemp', $tempBase)
        # The broad run checks for the UI build (gitignored, so a fresh tree has none): take dist from the release
        # being verified and install the UI's node modules.
        $ui = Join-Path $repo 'apps\fluid-web'
        if (-not (Test-Path (Join-Path $ui 'dist\index.html'))) { Copy-Item -Recurse -Force (Join-Path $Release 'code\apps\fluid-web\dist') (Join-Path $ui 'dist') }
        if (-not (Test-Path (Join-Path $ui 'node_modules\typescript'))) {
            Push-Location $ui; try { npm ci --no-audit --no-fund; if ($LASTEXITCODE) { throw 'npm ci failed' } } finally { Pop-Location }
        }
        # test_wrote_nothing.py (row I) is the item the integration gate cannot run on Linux.
        # Never tests/parallel_default.py's -n 8: tests/front shares R1's localhost ports and copies
        # brain-copy-master (about 4.5 GB) per test. Row I runs alone; the broad run uses two workers, each
        # on its own ports (tests/front/conftest.py).
        & $py -B -m pytest tests/front/test_wrote_nothing.py -n 0 -rA --junitxml (Join-Path $Evidence 'front-wrote-nothing.xml') @base
        if ($LASTEXITCODE) { throw "tests/front/test_wrote_nothing.py exit $LASTEXITCODE" }
        if (Test-Path $tempBase) { Remove-Item -Recurse -Force $tempBase -ErrorAction SilentlyContinue }
        # test_fixture_brain_copy.py tests the copy tool, not the product (owner, 2026-12-02); each copy a
        # test takes is still checked against the manifest.
        # The two mirror load tests are not run on this PC, which serves DAY-TO-DAY: their readers open new
        # connections fast enough to fill the machine's ephemeral TCP ports (14,223 of 16,384 in TIME_WAIT,
        # measured 2026-12-02), and every other program's connects then fail (WinError 10048). They need a
        # machine that serves nothing.
        $load = 'tests/front/test_mirror_ownership.py::test_load_a_suspended_front_a_killed_python_and_a_replacement',
                'tests/front/test_mirror_ownership.py::test_load_evidence_on_a_real_tail_caught_by_a_suspension'
        & $py -B -m pytest tests/front -n 2 --dist loadfile -rA --junitxml (Join-Path $Evidence 'front-broad.xml') --deselect tests/front/test_kill.py --deselect tests/front/test_wrote_nothing.py --deselect tests/front/test_fixture_brain_copy.py --deselect $load[0] --deselect $load[1] -m "not live" @base
        if ($LASTEXITCODE) { throw "tests/front exit $LASTEXITCODE" }
    } finally {
        Pop-Location
        Remove-Item Env:MENTIS_UNDER_TEST, Env:MENTIS_R3_FRONT, Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
        if (Test-Path $tempBase) { Remove-Item -Recurse -Force $tempBase -ErrorAction SilentlyContinue }
    }
}

$steps = if ($Step -eq 'all') { 'Upgrade', 'NoPython', 'Front', 'Load' } else { @(@{ upgrade='Upgrade'; load='Load'; nopython='NoPython'; front='Front' }[$Step]) }
foreach ($s in $steps) {
    Write-Host "== $s at $head ($Release)"
    try { & $s } catch { Write-Host "FAIL ${s}: $_"; $failed += $s }
}
if ($failed) { Write-Host "FAILED: $($failed -join ', ')"; exit 1 }
Write-Host "all passed: $($steps -join ', ')"
