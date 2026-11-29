param(
    [Parameter(Mandatory=$true)][string]$Mentis,
    [Parameter(Mandatory=$true)][string]$Server,
    [Parameter(Mandatory=$true)][string]$Mcp,
    [Parameter(Mandatory=$true)][string]$FluidDist
)
$ErrorActionPreference = 'Stop'

$testRoot = Join-Path $env:TEMP ("mentis-m7-windows-{0}" -f $PID)
$serviceName = "mentis-m7-test-$PID"
$taskName = $serviceName
$oldPath = $env:PATH

function Invoke-Mentis([string[]]$Arguments) {
    & (Join-Path $testRoot 'installed\app\bin\mentis.exe') @Arguments
    if ($LASTEXITCODE -ne 0) { throw "mentis exited ${LASTEXITCODE}: $($Arguments -join ' ')" }
}

function Remove-TestState {
    $env:PATH = $oldPath
    try { & schtasks.exe /End /TN $taskName 2>$null | Out-Null } catch {}
    try { & schtasks.exe /Delete /TN $taskName /F 2>$null | Out-Null } catch {}
    $full = [IO.Path]::GetFullPath($testRoot)
    $temp = [IO.Path]::GetFullPath($env:TEMP).TrimEnd('\') + '\'
    if ($full.StartsWith($temp, [StringComparison]::OrdinalIgnoreCase) -and
        [IO.Path]::GetFileName($full).StartsWith('mentis-m7-windows-', [StringComparison]::Ordinal)) {
        Remove-Item -LiteralPath $full -Recurse -Force -ErrorAction SilentlyContinue
    }
}

try {
    New-Item -ItemType Directory -Path (Join-Path $testRoot 'package\bin') -Force | Out-Null
    New-Item -ItemType Directory -Path (Join-Path $testRoot 'package\share') -Force | Out-Null
    Copy-Item -LiteralPath $Mentis -Destination (Join-Path $testRoot 'package\bin\mentis.exe')
    Copy-Item -LiteralPath $Server -Destination (Join-Path $testRoot 'package\bin\mentis-server.exe')
    Copy-Item -LiteralPath $Mcp -Destination (Join-Path $testRoot 'package\bin\mentis-mcp.exe')
    Copy-Item -LiteralPath $FluidDist -Destination (Join-Path $testRoot 'package\share\fluid') -Recurse
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot '..\crates\mentis-server\route-table.no-python.json') `
        -Destination (Join-Path $testRoot 'package\share\route-table.json')

    $packageRoot = Join-Path $testRoot 'package'
    $files = [ordered]@{}
    Get-ChildItem -LiteralPath $packageRoot -File -Recurse | ForEach-Object {
        $relative = $_.FullName.Substring($packageRoot.Length + 1).Replace('\','/')
        $files[$relative] = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    $manifest = [ordered]@{format=1;version='windows-acceptance';files=$files} | ConvertTo-Json -Depth 5
    [IO.File]::WriteAllText((Join-Path $packageRoot 'MENTIS-PACKAGE.json'), $manifest, [Text.UTF8Encoding]::new($false))

    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $listener.Start(); $port = ([Net.IPEndPoint]$listener.LocalEndpoint).Port; $listener.Stop()
    & (Join-Path $packageRoot 'bin\mentis.exe') install --package $packageRoot `
        --root (Join-Path $testRoot 'installed') --mode standalone --port $port
    if ($LASTEXITCODE -ne 0) { throw "install exited $LASTEXITCODE" }
    $config = Join-Path $testRoot 'installed\config\mentis.json'
    Invoke-Mentis -Arguments @('brain','create','--config',$config)
    $env:MENTIS_M7_PASSPHRASE = 'windows acceptance owner'
    Invoke-Mentis -Arguments @('owner','set','--config',$config,'--passphrase-env','MENTIS_M7_PASSPHRASE')

    # Development tools and every Python environment are absent. Windows itself and the installed
    # application are the complete PATH used by setup, start and all probes.
    $env:PATH = "$env:SystemRoot\System32;$(Join-Path $testRoot 'installed\app\bin')"
    if (Get-Command python.exe -ErrorAction SilentlyContinue) { throw 'python.exe is unexpectedly on PATH' }
    if (Get-Command py.exe -ErrorAction SilentlyContinue) { throw 'py.exe is unexpectedly on PATH' }

    Invoke-Mentis -Arguments @('service','install','--config',$config,'--name',$serviceName)
    Invoke-Mentis -Arguments @('service','start','--config',$config)
    $base = "http://127.0.0.1:$port"
    $ready = $false
    for ($i=0; $i -lt 60; $i++) {
        try { $r = Invoke-WebRequest -UseBasicParsing "$base/"; if ($r.StatusCode -eq 200) {$ready=$true;break} } catch {}
        Start-Sleep -Seconds 1
    }
    if (-not $ready) { throw 'Quiet did not answer within 60 seconds' }
    $token = (& (Join-Path $testRoot 'installed\app\bin\mentis.exe') owner token --config $config `
        --passphrase-env MENTIS_M7_PASSPHRASE | Select-Object -Last 1).Trim()
    $headers = @{'X-Mentis-Client'='1';Authorization="Bearer $token"}
    $read = Invoke-WebRequest -UseBasicParsing "$base/api/conversations" -Headers $headers
    if ($read.StatusCode -ne 200) { throw "conversation read returned $($read.StatusCode)" }
    try {
        Invoke-WebRequest -UseBasicParsing "$base/fluid/api/posts" -Method Post -Headers $headers `
            -ContentType 'application/json' -Body '{}' | Out-Null
        throw 'Record-only post unexpectedly succeeded'
    } catch [Net.WebException] {
        $response = $_.Exception.Response
        if ([int]$response.StatusCode -ne 503) { throw }
        # Windows PowerShell's web cmdlet normally consumes an error response while constructing
        # ErrorDetails. Use that preserved body first; direct .NET callers leave the stream intact.
        $raw = $_.ErrorDetails.Message
        if ([string]::IsNullOrWhiteSpace($raw)) {
            $reader = [IO.StreamReader]::new($response.GetResponseStream())
            $raw = $reader.ReadToEnd()
        }
        $body = $raw | ConvertFrom-Json
        if ($body.kind -ne 'CapabilityUnavailable' -or $body.capability -ne 'record-only-post') {
            throw "unexpected unavailable response: $($body | ConvertTo-Json -Compress)"
        }
    }
    Invoke-Mentis -Arguments @('service','stop','--config',$config)
    $query = & schtasks.exe /Query /TN $taskName /FO LIST
    if ($LASTEXITCODE -ne 0 -or ($query -join "`n") -match 'Running') { throw 'scheduled task did not stop' }
    if (Test-Path (Join-Path $testRoot 'installed\config\service-runtime.json')) {
        throw 'Windows service runtime state remained after stop'
    }
} finally {
    Remove-TestState
}
