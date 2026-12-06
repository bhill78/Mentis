<#
  node.ps1 - this Windows PC as a Mentis execution node, from the kit alone (no Python, no
  development tools). Runbook: README.md beside this file.

    .\node.ps1 check                 the kit's files are intact; what this PC has on PATH
    .\node.ps1 join -Code <code>     pair with the server that issued the one-time code
    .\node.ps1 start                 link to it and offer this PC's runtimes (stays up)
    .\node.ps1 status                is the node running, and what it last said
    .\node.ps1 stop                  stop it (and MARS)
    .\node.ps1 accept                the clean-machine Windows acceptance, evidence in state\
#>
param(
    [Parameter(Position=0, Mandatory=$true)]
    [ValidateSet('check','join','start','status','stop','accept')][string]$Action,
    [string]$Code
)
$ErrorActionPreference = 'Stop'
$kit = $PSScriptRoot
$state = Join-Path $kit 'state'
$server = Join-Path $kit 'bin\mentis-server.exe'
$mars = Join-Path $kit 'bin\mars.exe'
$standIn = Join-Path $kit 'standin\mentis-test.exe'
$token = Join-Path $state 'node.token'
$pidFile = Join-Path $state 'node.pid'
$log = Join-Path $state 'node.log'
$errLog = Join-Path $state 'node.err.log'

$launcher = Join-Path $state 'run-node.cmd'

# The command prompt holding the node, if the one this kit started is still there.
function Get-Node {
    if (-not (Test-Path -LiteralPath $pidFile)) { return $null }
    $saved = [int](Get-Content -LiteralPath $pidFile -Raw)
    $found = Get-CimInstance Win32_Process -Filter "ProcessId = $saved" -ErrorAction SilentlyContinue
    if ($found -and $found.CommandLine -and $found.CommandLine.Contains($launcher)) { return $found }
    return $null
}

function Test-Kit {
    $bad = 0
    foreach ($line in Get-Content -LiteralPath (Join-Path $kit 'SHA256SUMS.txt')) {
        $want, $name = $line -split '  ', 2
        $file = Join-Path $kit $name
        if (-not (Test-Path -LiteralPath $file) -or
            (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant() -ne $want) {
            Write-Host "changed or missing: $name"; $bad++
        }
    }
    if ($bad) { throw "$bad kit file(s) are not as built: copy the kit again" }
    Write-Host 'kit files: intact'
}

New-Item -ItemType Directory -Path $state -Force | Out-Null
switch ($Action) {
    'check' {
        Test-Kit
        Get-Content -LiteralPath (Join-Path $kit 'KIT.json')
        foreach ($tool in 'python.exe','py.exe','node.exe','cargo.exe','git.exe') {
            $at = Get-Command $tool -ErrorAction SilentlyContinue
            $word = 'absent'; if ($at) { $word = "present ($($at.Source)); the kit does not use it" }
            Write-Host "$tool : $word"
        }
        if (-not (Get-Command ssh.exe -ErrorAction SilentlyContinue)) {
            Write-Host 'ssh.exe : absent - add the Windows optional feature "OpenSSH Client" for the tunnel'
        }
    }
    'join' {
        if (-not $Code) { throw 'join needs -Code <the one-time code>' }
        & $server node join $Code --token-file $token
        if ($LASTEXITCODE -ne 0) { throw "join was refused (exit $LASTEXITCODE)" }
    }
    'start' {
        if (-not (Test-Path -LiteralPath $token)) { throw 'not paired: run join first' }
        if (Get-Node) { Write-Host 'the node is already running'; break }
        $paired = Get-Content -LiteralPath $token -Raw | ConvertFrom-Json
        $backends = [ordered]@{ backends = @([ordered]@{
            id = 'mentis-test'; command = @($standIn.Replace('\','/')); permissions = 'none'
            mcp_assembly = 'trust'; version = '1.0'; capabilities = @()
            lacks = [ordered]@{ native_resume = 'the deterministic acceptance runtime keeps no sessions'
                                capacity_reporting = 'the deterministic acceptance runtime has no quota' } }) }
        $backendsFile = Join-Path $state 'backends.json'
        [IO.File]::WriteAllText($backendsFile, (ConvertTo-Json -InputObject $backends -Depth 8),
            [Text.UTF8Encoding]::new($false))
        $workspace = Join-Path $state 'workspace'
        New-Item -ItemType Directory -Path $workspace -Force | Out-Null
        # The pinned ACP adapters of the runtimes this laptop has (claude, codex) go in MARS's own
        # adapters folder once, so a run starts them with node directly and never depends on npx
        # or its cache. Without npm there is nothing to install: the stand-in needs no adapter.
        if (Get-Command npm -ErrorAction SilentlyContinue) {
            # Started as a process with its streams sent to files, not `& ... *> file`: under Windows
            # PowerShell 5.1 a native command's stderr line (npm's "added N packages", which mars
            # prints there) becomes an ErrorRecord, and with 'Stop' above it would end this script.
            $adapterLog = Join-Path $state 'adapters-install.log'
            $adapterErr = Join-Path $state 'adapters-install.err.log'
            $installer = Start-Process -FilePath $mars -ArgumentList 'adapters', 'install' -Wait -PassThru -NoNewWindow `
                -RedirectStandardOutput $adapterLog -RedirectStandardError $adapterErr
            $installerExit = $installer.ExitCode
            Get-Content -LiteralPath $adapterErr -ErrorAction SilentlyContinue | Add-Content -LiteralPath $adapterLog
            Remove-Item -LiteralPath $adapterErr -ErrorAction SilentlyContinue
            if ($installerExit -eq 0) { Get-Content -LiteralPath $adapterLog }
            else { Write-Host "adapters: not all installed (exit $installerExit), see $adapterLog; runtimes needing them will be listed unavailable" }
        }
        $marsLine = '\"{0}\" --data-dir \"{1}\" stdio' -f $mars, (Join-Path $state 'mars-data')
        $command = '"{0}" node --server {1} --token-file "{2}" --mars "{3}" --workspace "{4}" 1>>"{5}" 2>>"{6}"' -f `
            $server, $paired.server, $token, $marsLine, $workspace, $log, $errLog
        # A launcher file, started through WMI: the node outlives this window, holds none of its
        # handles and opens no window of its own. `chcp` keeps non-ASCII paths as written.
        [IO.File]::WriteAllLines($launcher, [string[]]@('@echo off', 'chcp 65001 >nul',
            "set `"MARS_BACKENDS_FILE=$backendsFile`"", $command.Replace('%', '%%')),
            [Text.UTF8Encoding]::new($false))
        $startup = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{ ShowWindow = [uint16]0 }
        $made = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
            CommandLine = "`"$env:SystemRoot\System32\cmd.exe`" /d /c `"`"$launcher`"`""
            CurrentDirectory = $kit; ProcessStartupInformation = $startup }
        if ($made.ReturnValue -ne 0) { throw "the node could not be started (WMI $($made.ReturnValue))" }
        Set-Content -LiteralPath $pidFile -Value $made.ProcessId -Encoding ascii
        Start-Sleep -Seconds 5
        if (-not (Get-Node)) {
            Get-Content -LiteralPath $errLog, $log -Tail 20 -ErrorAction SilentlyContinue
            throw 'the node ended at once'
        }
        Write-Host "node $($paired.node) running (pid $($made.ProcessId)), linking to $($paired.server)"
        Get-Content -LiteralPath $errLog, $log -Tail 8 -ErrorAction SilentlyContinue
    }
    'status' {
        $running = Get-Node
        if ($running) { Write-Host "running, pid $($running.ProcessId)" } else { Write-Host 'not running' }
        foreach ($file in $errLog, $log) {
            if (Test-Path -LiteralPath $file) { Get-Content -LiteralPath $file -Tail 12 }
        }
    }
    'stop' {
        $running = Get-Node
        if ($running) {
            & "$env:SystemRoot\System32\taskkill.exe" /PID $running.ProcessId /T /F | Out-Null
            Write-Host 'node stopped'
        } else { Write-Host 'the node was not running' }
        Remove-Item -LiteralPath $pidFile -ErrorAction SilentlyContinue
    }
    'accept' {
        Test-Kit
        $evidence = Join-Path $state ('acceptance-' + (Get-Date).ToString('yyyyMMdd-HHmmss'))
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $kit 'm7_windows_no_python.ps1') `
            -Mentis (Join-Path $kit 'bin\mentis.exe') -Server $server `
            -Mcp (Join-Path $kit 'bin\mentis-mcp.exe') -FluidDist (Join-Path $kit 'share\fluid') `
            -Mars $mars -StandIn $standIn -RouteTable (Join-Path $kit 'share\route-table.json') `
            -Evidence $evidence
        $result = $LASTEXITCODE
        Write-Host "evidence: $evidence"
        exit $result
    }
}
