# The node kit end to end on this PC, against a throw-away server made from the kit itself:
# install, new Brain, node links on; pair, join and start the kit's node; add an agent and ask it,
# naming the node; the work must run there and be met, and a held run must be stopped there.
# Everything it starts is stopped and removed. Pairing the real laptop is docs\laptop-node.md.
#
#   powershell -File tools\acceptance\node_kit_dryrun.ps1 -Kit <kit folder> [-Evidence <dir>]
param(
    [Parameter(Mandatory=$true)][string]$Kit,
    [string]$Evidence
)
$ErrorActionPreference = 'Stop'
$Kit = (Resolve-Path -LiteralPath $Kit).Path
$root = Join-Path $env:TEMP ("mentis-node-kit-{0}" -f $PID)
$copy = Join-Path $root 'kit'
$passphrase = 'node kit dry run owner'
$front = $null
$bad = 0
function Check([string]$Name, [bool]$Ok, [string]$Found = '') {
    $word = 'FAIL'; if ($Ok) { $word = 'ok  ' } else { $script:bad++ }
    Write-Host "$word $Name $(if (-not $Ok) { $Found })"
    if (-not $Ok) { throw "cannot go on: $Name" }
}
function Ask([string]$Method, [string]$Path, $Body = $null) {
    $request = @{ UseBasicParsing = $true; Uri = "$script:base$Path"; Method = $Method
                  Headers = $script:headers; TimeoutSec = 20 }
    if ($null -ne $Body) {
        $request.ContentType = 'application/json'
        $request.Body = [Text.Encoding]::UTF8.GetBytes((ConvertTo-Json -InputObject $Body -Compress -Depth 8))
    }
    try { $answer = Invoke-WebRequest @request; return @{ status = [int]$answer.StatusCode; text = [string]$answer.Content; json = ($answer.Content | ConvertFrom-Json) } }
    catch [Net.WebException] { return @{ status = [int]$_.Exception.Response.StatusCode; text = [string]$_.ErrorDetails.Message; json = $null } }
}
function Wait-Until([int]$Seconds, [scriptblock]$Condition) {
    $until = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $until) {
        $got = & $Condition
        if ($got) { return $got }
        Start-Sleep -Milliseconds 400
    }
    return $null
}
$node = { param($a) & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $copy 'node.ps1') @a }
try {
    New-Item -ItemType Directory -Path $root -Force | Out-Null
    Copy-Item -LiteralPath $Kit -Destination $copy -Recurse
    Remove-Item -LiteralPath (Join-Path $copy 'state') -Recurse -Force -ErrorAction SilentlyContinue
    $package = Join-Path $root 'package'
    New-Item -ItemType Directory -Path (Join-Path $package 'share') -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $copy 'bin') -Destination (Join-Path $package 'bin') -Recurse
    Copy-Item -LiteralPath (Join-Path $copy 'share\fluid') -Destination (Join-Path $package 'share\fluid') -Recurse
    Copy-Item -LiteralPath (Join-Path $copy 'share\route-table.json') -Destination (Join-Path $package 'share\route-table.json')
    $files = [ordered]@{}
    Get-ChildItem -LiteralPath $package -File -Recurse | ForEach-Object {
        $files[$_.FullName.Substring($package.Length + 1).Replace('\','/')] = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant() }
    [IO.File]::WriteAllText((Join-Path $package 'MENTIS-PACKAGE.json'),
        (([ordered]@{format=1;version='node-kit-dryrun';files=$files}) | ConvertTo-Json -Depth 5), [Text.UTF8Encoding]::new($false))
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $listener.Start(); $port = ([Net.IPEndPoint]$listener.LocalEndpoint).Port; $listener.Stop()
    $base = "http://127.0.0.1:$port"
    $headers = @{ 'X-Mentis-Client' = '1' }
    & (Join-Path $package 'bin\mentis.exe') install --package $package --root (Join-Path $root 'installed') --mode standalone --port $port | Out-Null
    Check 'install' ($LASTEXITCODE -eq 0)
    $mentis = Join-Path $root 'installed\app\bin\mentis.exe'
    $config = Join-Path $root 'installed\config\mentis.json'
    $made = (& $mentis brain create --config $config | Select-Object -Last 1) | ConvertFrom-Json
    $env:MENTIS_M7_PASSPHRASE = $passphrase
    & $mentis owner set --config $config --passphrase-env MENTIS_M7_PASSPHRASE | Out-Null
    $env:MENTIS_DISPATCH = 'rust'
    $env:MENTIS_NODE_LINKS = '1'
    $env:MENTIS_MARS_COMMAND = '"{0}" --data-dir "{1}" stdio' -f (Join-Path $copy 'bin\mars.exe'), (Join-Path $root 'server-mars')
    $front = Start-Process -FilePath $mentis -ArgumentList @('start','--config',"`"$config`"") -PassThru -WindowStyle Hidden `
        -RedirectStandardOutput (Join-Path $root 'server.log') -RedirectStandardError (Join-Path $root 'server.err.log')
    Check 'server answers' ([bool](Wait-Until 60 { try { (Invoke-WebRequest -UseBasicParsing "$base/" -TimeoutSec 5).StatusCode -eq 200 } catch { $false } }))
    Remove-Item Env:MENTIS_DISPATCH, Env:MENTIS_NODE_LINKS, Env:MENTIS_MARS_COMMAND
    $token = (& $mentis owner token --config $config --passphrase-env MENTIS_M7_PASSPHRASE | Select-Object -Last 1).Trim()
    $headers = @{ 'X-Mentis-Client' = '1'; Authorization = "Bearer $token" }
    $credential = Join-Path $root 'installed\config\owner-auth.json'
    $paired = (& (Join-Path $package 'bin\mentis-server.exe') node pair --credential $credential --origin $base --label laptop | Select-Object -Last 1) | ConvertFrom-Json
    Check 'the server issues a code' ([bool]$paired.code)
    & $node @('join','-Code',$paired.code) | Out-Host
    Check 'the kit joins' ($LASTEXITCODE -eq 0)
    & $node @('start') | Out-Host
    Check 'the kit''s node starts' ($LASTEXITCODE -eq 0)
    $added = Ask 'POST' "/api/conversations/$($made.conversation)/participants" @{ alias = '@helper'; author = $made.owner }
    Check 'add an agent' ($added.status -eq 200 -and [bool]$added.json.participant) $added.text
    $agent = $added.json.participant
    function Ask-Node([string]$Words, [string]$Op) {
        return Ask 'POST' '/fluid/api/posts' ([ordered]@{ conversation = $made.conversation; author = $made.owner; text = $Words
            parts = @([ordered]@{ type = 'text'; text = $Words }); addressed_to = @($agent); topics = @(); because = $null
            action = 'ask-participant'; op = $Op
            dispatch = @([ordered]@{ participant = $agent; runtime = 'mentis-test'; node = $paired.node; model = $null
                effort = $null; persona = $null; new_instance = $false; coordinate = $false }) })
    }
    # the node's runtimes are known once it has linked and been asked what it offers
    Start-Sleep -Seconds 12
    $asked = Ask-Node 'Say the offline answer.' "node-$PID"
    $request = $asked.json.expectations | Select-Object -First 1
    Check 'ask the agent, naming the node' ($asked.status -eq 200 -and [bool]$request) $asked.text
    $turn = $asked.json.post
    $met = Wait-Until 90 {
        $one = (Ask 'GET' "/api/turns/$turn").json.expectations | Where-Object { $_.id -eq $request }
        if ($one -and @($one.satisfied_by).Count -gt 0) { $one }
    }
    Check 'the request is met' ([bool]$met) (Ask 'GET' "/api/turns/$turn").text
    $record = (Ask 'GET' "/api/turns/$turn").text
    Check 'it ran on the named node' ($record.Contains($paired.node) -and $record.Contains('requested_node')) $record
    $held = Ask-Node 'OFFLINE_OWNER_STOP_HOLD: work until the owner stops it.' "node-hold-$PID"
    $holding = $held.json.expectations | Select-Object -First 1
    Check 'a held run is running there' ([bool](Wait-Until 60 { (Ask 'GET' '/api/working').json.open | Where-Object { $_.expectation -eq $holding -and $_.state -eq 'running' } }))
    $stopped = Ask 'POST' "/api/work/$holding/stop" @{ because = 'node kit dry run stop' }
    Check 'the owner stops it' ($stopped.status -eq 200 -and @($stopped.json.runs | Where-Object { $_.asked }).Count -gt 0) $stopped.text
    Check 'nothing is left running' ([bool](Wait-Until 30 { $w = (Ask 'GET' '/api/working').json; if (@($w.open).Count -eq 0) { $true } })) (Ask 'GET' '/api/working').text
} catch {
    Write-Host "FAIL $($_.Exception.Message) at line $($_.InvocationInfo.ScriptLineNumber)"
    $bad++
} finally {
    if (Test-Path (Join-Path $copy 'node.ps1')) { & $node @('stop') | Out-Host }
    if ($front -and -not $front.HasExited) {
        & "$env:SystemRoot\System32\taskkill.exe" /PID $front.Id /T /F 2>$null | Out-Null
        [void]$front.WaitForExit(15000)
    }
    if ($Evidence) {
        New-Item -ItemType Directory -Path $Evidence -Force | Out-Null
        foreach ($log in 'server.log','server.err.log','kit\state\node.log','kit\state\node.err.log') {
            $at = Join-Path $root $log
            if (Test-Path -LiteralPath $at) { Copy-Item -LiteralPath $at -Destination $Evidence -Force }
        }
    }
    Start-Sleep -Seconds 2
    if ([IO.Path]::GetFileName($root).StartsWith('mentis-node-kit-')) {
        Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
    }
}
if ($bad) { Write-Host "node kit dry run FAILED"; exit 1 }
Write-Host 'node kit dry run passed'
