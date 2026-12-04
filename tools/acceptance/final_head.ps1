# The Windows acceptance steps at a release's head, one command each.
#
#   powershell -File tools\acceptance\final_head.ps1 -Step <step> [-Release <release folder>] [-Evidence <dir>]
#
# Steps (run from a clean checkout of the release's commit; the venv is C:\Work\Mentis-test-venv):
#   upgrade   DAY-TO-DAY upgrade rehearsal on ONE copy of the production Brain (read-only source), killed
#             part way, finished, checked, deleted. -ExpectTo defaults to the release's migration count (0 = auto).
#   load      the 1/4/8/16 load gate against TEST (quiet machine only: reserves both win-heavy locks and
#             refuses if integrating.lock or either win-heavy lock is held, or a cargo/rustc/pytest/test-server
#             job is running); p95 and failures against m0-load-baseline.json, 10 % slack. host_sample.ps1
#             records the machine's CPU, memory, disk queue and busiest processes beside it (load-host.jsonl),
#             so a trip can be told apart from a stall of the whole machine.
#   nopython  the no-Python Windows acceptance (tests\m7_windows_no_python.ps1); builds mentis.exe and the
#             stand-in runtime first (a release holds neither).
#   front     the Windows front tier: tests\front\ files that need R1 fixtures (r1-fixtures, brain-copy-master).
#             This PC serves DAY-TO-DAY from the same disk: it needs 30 GB free to start, keeps only failed
#             tests' temporary folders, and is stopped if free space falls under 10 GB.
#   all       upgrade, nopython, front, then load (the one that needs quiet).
# Offline / air-gapped is devbox: tools\acceptance\final_head_offline.sh.
param(
    [Parameter(Mandatory=$true)][ValidateSet('upgrade','load','nopython','front','all')][string]$Step,
    [string]$Release,
    [string]$Evidence,
    [int]$ExpectFrom = 2,
    [int]$ExpectTo = 0,
    [switch]$ContinueAfterWroteNothing,
    [switch]$SkipWroteNothing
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

function Acquire-QuietLocks {
    $dir = 'C:\Work\evidence\rust-first-2026-11-28\builders'
    if (Test-Path (Join-Path $dir 'integrating.lock')) { throw 'integrating.lock is held: not a quiet window' }
    $held = @()
    $locks = @()
    foreach ($name in @('win-heavy.lock', 'win-heavy.2.lock')) {
        $path = Join-Path $dir $name
        try {
            $locks += [IO.File]::Open($path, 'OpenOrCreate', 'ReadWrite', 'None')
        } catch {
            $held += $name
        }
    }
    if ($held) {
        foreach ($l in $locks) { try { $l.Close() } catch {} }
        throw "win-heavy lock held ($($held -join ', ')): not a quiet window"
    }
    return ,$locks
}

function Assert-QuietProcesses {
    $procs = Get-CimInstance Win32_Process | Where-Object {
        $_.Name -match '^(cargo|rustc|pytest|python|mentis-server|mentis-launch)\.exe$'
    }
    $busy = @()
    foreach ($p in $procs) {
        $cmd = if ($p.CommandLine) { $p.CommandLine } else { '' }
        if ($p.Name -match '^(cargo|rustc|pytest)\.exe$') {
            $busy += "$($p.Name) $($p.ProcessId)"
            continue
        }
        if ($p.Name -match '^mentis-(server|launch)\.exe$') {
            # Standing DAY-TO-DAY (8760 / Mark-IV) and TEST (8780 / Mentis-env\test) servers are expected.
            if ($cmd -notmatch 'Mentis\\Mark-IV\\brain|\\run\\8760\\|Mentis-env\\test\\') {
                $busy += "$($p.Name) $($p.ProcessId)"
            }
            continue
        }
        if ($p.Name -eq 'python.exe') {
            if ($cmd -match '\b(pytest|run_load\.py|load_check\.py|upgrade_rehearsal\.py|mentis_env\.py|m3walks-triage)\b|-m mentis\.migrate\b') {
                $busy += "python.exe $($p.ProcessId)"
                continue
            }
            # Standing services (DAY-TO-DAY / TEST mentis.web, mentis3 surface, idle MARS worker) are allowed.
            if ($cmd -match '-m mentis\.web\s+.*(Mark-IV\\brain|Mentis-env\\test\\brain)|-m mentis3\.surface\.server|-m mars\.workers\.local_agent') {
                continue
            }
            $gp = Get-Process -Id $p.ProcessId -ErrorAction SilentlyContinue
            if ($gp -and $gp.CPU -gt 30) {
                $busy += "python.exe $($p.ProcessId)"
            }
        }
    }
    if ($busy) { throw "not quiet: $($busy -join ', ')" }
}

function Release-MigrationCount([string]$codeDir) {
    $env:PYTHONPATH = $codeDir
    try {
        $out = & $py -B -X utf8 -c "from mentis.spine import migrations as M; print(len(M.MIGRATIONS))"
        if ($LASTEXITCODE) { throw "could not read migration count from $codeDir" }
        return [int](($out | Select-Object -Last 1).Trim())
    } finally {
        Remove-Item Env:PYTHONPATH -ErrorAction SilentlyContinue
    }
}

function Upgrade {
    $brain = Join-Path $env:LOCALAPPDATA 'Mentis\Mark-IV\brain'
    $cred = Join-Path $env:LOCALAPPDATA 'Mentis\Mark-IV\brain.owner-auth.json'
    $releaseCode = Join-Path $Release 'code'
    $codeDir = if (Test-Path (Join-Path $releaseCode 'mentis\spine\migrations.py')) { $releaseCode } else { $repo }
    $targetTo = if ($ExpectTo -gt 0) { $ExpectTo } else { Release-MigrationCount $codeDir }
    Write-Host "upgrade rehearsal: expect schema $ExpectFrom -> $targetTo using $codeDir"
    $prevPrio = [System.Diagnostics.Process]::GetCurrentProcess().PriorityClass
    try {
        try { [System.Diagnostics.Process]::GetCurrentProcess().PriorityClass = 'BelowNormal' } catch {}
        & $py -B -X utf8 (Join-Path $repo 'tools\acceptance\upgrade_rehearsal.py') --source $brain `
            --work 'C:\Work\Mentis-rehearsal\copy1' --out (Join-Path $Evidence 'upgrade.json') --code $codeDir `
            --credential $cred --expect-from $ExpectFrom --expect-to $targetTo
        if ($LASTEXITCODE) { throw "upgrade rehearsal exit $LASTEXITCODE" }
    } finally {
        try { [System.Diagnostics.Process]::GetCurrentProcess().PriorityClass = $prevPrio } catch {}
    }
}

function Load {
    # Reserve both win-heavy locks for the duration of the load run so no lane cargo/pytest can start mid-run.
    $locks = Acquire-QuietLocks
    try {
        Assert-QuietProcesses
        Write-Host "R11 quiet window reserved (integrating.lock absent, both win-heavy locks held by load gate, no heavy processes)"
        $sampler = Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$(Join-Path $repo 'tools\acceptance\host_sample.ps1')`"",
            '-Out', "`"$(Join-Path $Evidence 'load-host.jsonl')`"", '-Parent', $PID, '-EverySeconds', 5)
        & $py -I -B (Join-Path $repo 'tools\acceptance\load_check.py') run --out (Join-Path $Evidence 'load')
        if ($LASTEXITCODE) { throw "load gate exit $LASTEXITCODE" }
    } finally {
        if ($sampler) { Stop-Process -Id $sampler.Id -Force -ErrorAction SilentlyContinue }
        foreach ($l in $locks) { try { $l.Close() } catch {} }
    }
}

function NoPython {
    $env:CARGO_TARGET_DIR = 'C:\Work\Mentis-env\cargo-target\accept2'
    $prevPrio = [System.Diagnostics.Process]::GetCurrentProcess().PriorityClass
    Push-Location $repo
    try {
        try { [System.Diagnostics.Process]::GetCurrentProcess().PriorityClass = 'BelowNormal' } catch {}
        cargo build --release --locked -p mentis-install
        if ($LASTEXITCODE) { throw 'cargo build mentis-install failed' }
    } finally {
        try { [System.Diagnostics.Process]::GetCurrentProcess().PriorityClass = $prevPrio } catch {}
        Pop-Location
    }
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
    # The floor is DAY-TO-DAY's: a front run once filled C: to 35 MB and the production server's reads failed
    # with "database or disk is full" (2026-12-03 04:56).
    # Floors from the release tool's configuration (tools\env\environments.json -> resources.disk_floors.<drive>).
    $tempRoot = [System.IO.Path]::GetTempPath()
    $floors = (Get-Content -Raw (Join-Path $repo 'tools\env\environments.json') | ConvertFrom-Json).resources.disk_floors.($tempRoot.Substring(0, 1))
    if (-not $floors -or -not $floors.start_gb -or -not $floors.stop_gb) { throw "tools\env\environments.json configures no disk floor (resources.disk_floors) for the temp drive $($tempRoot.Substring(0, 1)): not starting the front step" }
    $needGb = [double]$floors.start_gb
    $floorGb = [double]$floors.stop_gb
    # Each front test copies brain-copy-master (about 4.5 GB) under the temp folder: fail clearly, early.
    $drive = New-Object System.IO.DriveInfo ($tempRoot.Substring(0, 1))
    $freeGb = [math]::Round($drive.AvailableFreeSpace / 1GB, 1)
    if ($freeGb -lt $needGb) { throw "front step needs >= $needGb GB free for its Brain copies on $($drive.Name) (temp): $freeGb GB free" }
    $target = 'C:\Work\Mentis-env\cargo-target\accept2'
    $probeTarget = 'C:\Work\Mentis-env\cargo-target\accept2-probe'
    $work = Join-Path $Evidence 'front-build'
    $tempBase = Join-Path $tempRoot "mentis-front-accept-$head"
    New-Item -ItemType Directory -Force -Path $work | Out-Null
    $prevPrio = [System.Diagnostics.Process]::GetCurrentProcess().PriorityClass
    $guard = $null
    $guardMark = Join-Path $Evidence 'front-disk-guard.txt'
    Remove-Item $guardMark -ErrorAction SilentlyContinue
    Push-Location $repo
    try {
        try { [System.Diagnostics.Process]::GetCurrentProcess().PriorityClass = 'BelowNormal' } catch {}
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
        # Their copies go in one folder this step owns, removed afterwards (a failure too). A passed test's
        # folder (its Brain copy) goes as the test ends; a failed one's stays until the step does.
        $base = @('--basetemp', $tempBase, '-o', 'tmp_path_retention_policy=failed')
        $guard = Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$(Join-Path $repo 'tools\acceptance\disk_guard.ps1')`"",
            '-Root', $PID, '-Drive', $tempRoot.Substring(0, 1), '-FloorGb', $floorGb, '-Mark', "`"$guardMark`"")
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
        $rowXml = Join-Path $Evidence 'front-wrote-nothing.xml'
        $rowFailed = $false
        if ($ContinueAfterWroteNothing -and $SkipWroteNothing) {
            throw '-ContinueAfterWroteNothing and -SkipWroteNothing are mutually exclusive'
        } elseif ($ContinueAfterWroteNothing) {
            if (-not (Test-Path $rowXml)) { throw "-ContinueAfterWroteNothing needs an existing result: $rowXml" }
            [xml]$priorRow = Get-Content -Raw $rowXml
            $cases = @($priorRow.SelectNodes('//testcase')).Count
            $problems = @($priorRow.SelectNodes('//failure|//error')).Count
            if ($cases -ne 4 -or $problems -eq 0) {
                throw "-ContinueAfterWroteNothing needs a completed failing 4-case result (found $cases cases, $problems failures/errors): $rowXml"
            }
            Write-Host "preserving failed write-nothing row from $rowXml ($problems/4 failures/errors); continuing broad tier"
            $rowFailed = $true
        } elseif ($SkipWroteNothing) {
            if (-not (Test-Path $rowXml)) { throw "-SkipWroteNothing needs an existing result: $rowXml" }
            [xml]$priorRow = Get-Content -Raw $rowXml
            $cases = @($priorRow.SelectNodes('//testcase')).Count
            $problems = @($priorRow.SelectNodes('//failure|//error')).Count
            if ($cases -ne 4 -or $problems -ne 0) {
                throw "-SkipWroteNothing needs a passing 4-case result (found $cases cases, $problems failures/errors): $rowXml"
            }
            Write-Host "reusing passing write-nothing row from $rowXml (4/4)"
        } else {
            & $py -B -m pytest tests/front/test_wrote_nothing.py -n 0 -rA --junitxml $rowXml @base
            $rowFailed = [bool]$LASTEXITCODE
        }
        if (Test-Path $guardMark) { throw "front tier stopped by the disk guard: $(Get-Content -Raw $guardMark)" }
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
        $broadExit = $LASTEXITCODE
        if (Test-Path $guardMark) { throw "front tier stopped by the disk guard: $(Get-Content -Raw $guardMark)" }
        if ($rowFailed -and $broadExit) { throw "front tier failed: write-nothing row and broad tests (broad exit $broadExit)" }
        if ($rowFailed) { throw "front tier failed: write-nothing row" }
        if ($broadExit) { throw "tests/front exit $broadExit" }
    } finally {
        try { [System.Diagnostics.Process]::GetCurrentProcess().PriorityClass = $prevPrio } catch {}
        Pop-Location
        if ($guard) { Stop-Process -Id $guard.Id -Force -ErrorAction SilentlyContinue }
        Remove-Item Env:MENTIS_UNDER_TEST, Env:MENTIS_R3_FRONT, Env:MENTIS_R1_FIXTURES, Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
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
