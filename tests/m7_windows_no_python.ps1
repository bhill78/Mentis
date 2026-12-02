param(
    [Parameter(Mandatory=$true)][string]$Mentis,
    [Parameter(Mandatory=$true)][string]$Server,
    [Parameter(Mandatory=$true)][string]$Mcp,
    [Parameter(Mandatory=$true)][string]$FluidDist,
    # Rust MARS (the release's bin\mars.exe) and the deterministic stand-in runtime
    # (`rustc --edition 2021 -O -C target-feature=+crt-static tests\offline\mentis_test_runtime.rs
    # -o mentis-test.exe`, test instrumentation).
    [Parameter(Mandatory=$true)][string]$Mars,
    [Parameter(Mandatory=$true)][string]$StandIn,
    # Optional: a populated Brain, copied, migrated and posted to (the source is never written).
    [string]$BrainCopy,
    # The no-Python route table; the repository's when not given.
    [string]$RouteTable,
    # Where the results, server log and MARS log are kept. Everything else is removed.
    [string]$Evidence
)
if (-not $RouteTable) {
    $RouteTable = Join-Path $PSScriptRoot '..\crates\mentis-server\route-table.no-python.json'
}
# Acceptance of a Windows installation with no Python and no development tools:
#   install -> `brain create` -> owner passphrase -> service -> add an agent -> post
#   then, with MARS and a runtime beside the installation, ask the agent through the service,
#   and in the foreground see its activity, its result and the request met, stop a run as the
#   owner, and read what Quiet Chat reads.
# Every check is run and reported; exit 1 when any failed.
$ErrorActionPreference = 'Stop'

$testRoot = Join-Path $env:TEMP ("mentis-m7-windows-{0}" -f $PID)
$serviceName = "mentis-m7-test-$PID"
$taskName = $serviceName
$oldPath = $env:PATH
$passphrase = 'windows acceptance owner'
$results = New-Object System.Collections.ArrayList
$front = $null

function Check([string]$Name, [bool]$Ok, [string]$Found = '') {
    [void]$results.Add([ordered]@{ check = $Name; ok = $Ok; found = $Found })
    $word = 'FAIL'; if ($Ok) { $word = 'ok  ' }
    Write-Host "$word $Name $(if (-not $Ok) { $Found })"
}

function Need([string]$Name, [bool]$Ok, [string]$Found = '') {
    Check $Name $Ok $Found
    if (-not $Ok) { throw "cannot go on: $Name $Found" }
}

function Invoke-Mentis([string[]]$Arguments) {
    $said = & (Join-Path $testRoot 'installed\app\bin\mentis.exe') @Arguments
    if ($LASTEXITCODE -ne 0) { throw "mentis exited ${LASTEXITCODE}: $($Arguments -join ' ')" }
    return $said
}

# Status and body of one request, whatever the status.
function Ask([string]$Method, [string]$Path, $Body = $null, $Headers = $null) {
    $useHeaders = if ($null -ne $Headers) { $Headers } else { $script:headers }
    $request = @{ UseBasicParsing = $true; Uri = "$script:base$Path"; Method = $Method
                  Headers = $useHeaders; TimeoutSec = 20 }
    if ($null -ne $Body) {
        $request.ContentType = 'application/json'
        $request.Body = [Text.Encoding]::UTF8.GetBytes((ConvertTo-Json -InputObject $Body -Compress -Depth 8))
    }
    try {
        $answer = Invoke-WebRequest @request
        $status = [int]$answer.StatusCode; $text = [string]$answer.Content
    } catch [Net.WebException] {
        if (-not $_.Exception.Response) { return @{ status = 0; text = $_.Exception.Message; json = $null } }
        $status = [int]$_.Exception.Response.StatusCode
        $text = [string]$_.ErrorDetails.Message
    }
    $json = $null
    try { $json = $text | ConvertFrom-Json } catch {}
    return @{ status = $status; text = $text; json = $json }
}

function Wait-Until([int]$Seconds, [scriptblock]$Condition) {
    $until = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $until) {
        $got = & $Condition
        if ($got) { return $got }
        Start-Sleep -Milliseconds 300
    }
    return $null
}

# One of the service's log files, '' where there is none.
function Service-Log([string]$Name = 'service.log') {
    $at = Join-Path $testRoot "installed\data\logs\$Name"
    if (Test-Path -LiteralPath $at) { return [string](Get-Content -Raw -LiteralPath $at) }
    return ''
}

function Wait-Ready {
    return [bool](Wait-Until 60 {
        try { (Invoke-WebRequest -UseBasicParsing "$script:base/" -TimeoutSec 5).StatusCode -eq 200 } catch { $false }
    })
}

function Sign-In {
    $token = (Invoke-Mentis -Arguments @('owner','token','--config',$script:config,
        '--passphrase-env','MENTIS_M7_PASSPHRASE') | Select-Object -Last 1).Trim()
    $script:headers = @{ 'X-Mentis-Client' = '1'; Authorization = "Bearer $token" }
}

function Ask-Agent([string]$Words, [string]$Op) {
    return Ask 'POST' '/fluid/api/posts' ([ordered]@{
        conversation = $script:conversation; author = $script:owner; text = $Words
        parts = @([ordered]@{ type = 'text'; text = $Words }); addressed_to = @($script:agent)
        topics = @(); because = $null; action = 'ask-participant'; op = $Op
        dispatch = @([ordered]@{ participant = $script:agent; runtime = 'mentis-test'; model = $null
            effort = $null; persona = $null; new_instance = $false; coordinate = $false }) })
}

function Stop-Front {
    if ($script:front -and -not $script:front.HasExited) {
        & "$env:SystemRoot\System32\taskkill.exe" /PID $script:front.Id /T /F 2>$null | Out-Null
        [void]$script:front.WaitForExit(15000)
    }
    $script:front = $null
}

function Remove-TestState {
    $env:PATH = $oldPath
    Stop-Front
    # A run that stopped early leaves the service running: ending its task alone leaves the server.
    $installed = Join-Path $testRoot 'installed\app\bin\mentis.exe'
    $settings = Join-Path $testRoot 'installed\config\mentis.json'
    if (Test-Path -LiteralPath (Join-Path $testRoot 'installed\config\service-runtime.json')) {
        try { & $installed service stop --config $settings 2>$null | Out-Null } catch {}
    }
    try { & schtasks.exe /End /TN $taskName 2>$null | Out-Null } catch {}
    try { & schtasks.exe /Delete /TN $taskName /F 2>$null | Out-Null } catch {}
    # and whatever still runs from this test's own folder
    Get-CimInstance Win32_Process | Where-Object {
        $_.ExecutablePath -and $_.ExecutablePath.StartsWith($testRoot + '\', [StringComparison]::OrdinalIgnoreCase)
    } | ForEach-Object { & "$env:SystemRoot\System32\taskkill.exe" /PID $_.ProcessId /T /F 2>$null | Out-Null }
    $full = [IO.Path]::GetFullPath($testRoot)
    $temp = [IO.Path]::GetFullPath($env:TEMP).TrimEnd('\') + '\'
    if ($full.StartsWith($temp, [StringComparison]::OrdinalIgnoreCase) -and
        [IO.Path]::GetFileName($full).StartsWith('mentis-m7-windows-', [StringComparison]::Ordinal)) {
        Start-Sleep -Seconds 1
        Remove-Item -LiteralPath $full -Recurse -Force -ErrorAction SilentlyContinue
    }
}

$failed = $null
try {
    New-Item -ItemType Directory -Path (Join-Path $testRoot 'package\bin') -Force | Out-Null
    New-Item -ItemType Directory -Path (Join-Path $testRoot 'package\share') -Force | Out-Null
    Copy-Item -LiteralPath $Mentis -Destination (Join-Path $testRoot 'package\bin\mentis.exe')
    Copy-Item -LiteralPath $Server -Destination (Join-Path $testRoot 'package\bin\mentis-server.exe')
    Copy-Item -LiteralPath $Mcp -Destination (Join-Path $testRoot 'package\bin\mentis-mcp.exe')
    Copy-Item -LiteralPath $FluidDist -Destination (Join-Path $testRoot 'package\share\fluid') -Recurse
    Copy-Item -LiteralPath $RouteTable -Destination (Join-Path $testRoot 'package\share\route-table.json')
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
    $base = "http://127.0.0.1:$port"
    $headers = @{ 'X-Mentis-Client' = '1' }

    # Development tools and every Python environment are absent from here on. Windows itself and
    # the installed application are the whole PATH of setup, the server, MARS and all probes.
    $env:PATH = "$env:SystemRoot\System32;$(Join-Path $testRoot 'installed\app\bin')"
    foreach ($tool in 'python.exe','py.exe','node.exe','cargo.exe','git.exe') {
        Need "no $tool on PATH" (-not (Get-Command $tool -ErrorAction SilentlyContinue))
    }

    & (Join-Path $packageRoot 'bin\mentis.exe') install --package $packageRoot `
        --root (Join-Path $testRoot 'installed') --mode standalone --port $port
    Need 'install' ($LASTEXITCODE -eq 0) "exit $LASTEXITCODE"
    $config = Join-Path $testRoot 'installed\config\mentis.json'
    $made = (Invoke-Mentis -Arguments @('brain','create','--config',$config) | Select-Object -Last 1) | ConvertFrom-Json
    $owner = $made.owner; $conversation = $made.conversation
    Need 'brain create' ([bool]($owner -and $conversation)) "$made"
    $env:MENTIS_M7_PASSPHRASE = $passphrase
    Invoke-Mentis -Arguments @('owner','set','--config',$config,'--passphrase-env','MENTIS_M7_PASSPHRASE') | Out-Null

    # -- the installed service, core only --------------------------------------------------------
    Invoke-Mentis -Arguments @('service','install','--config',$config,'--name',$serviceName) | Out-Null
    Invoke-Mentis -Arguments @('service','start','--config',$config) | Out-Null
    Need 'service answers' (Wait-Ready)
    Sign-In
    $read = Ask 'GET' '/api/conversations'
    Check 'the owner reads the new Brain''s Conversations' ($read.status -eq 200 -and $read.text.Contains($conversation)) "$($read.status) $($read.text)"
    $add = [ordered]@{ alias = '@helper'; about = 'acceptance agent'; author = $owner; op = "add-$PID" }
    $added = Ask 'POST' "/api/conversations/$conversation/participants" $add
    $agent = $added.json.participant
    Need 'add an agent Participant' ($added.status -eq 200 -and $added.json.created -eq $true -and [bool]$agent) "$($added.status) $($added.text)"
    $again = Ask 'POST' "/api/conversations/$conversation/participants" $add
    Check 'the same add is replayed' ($again.json.replayed -eq $true -and $again.json.participant -eq $agent) "$($again.status) $($again.text)"
    $reserved = Ask 'POST' "/api/conversations/$conversation/participants" @{ alias = '@claude' }
    Check 'a runtime''s name is refused for a Participant' ($reserved.status -eq 200 -and $reserved.json.reserved -eq 'claude') "$($reserved.status) $($reserved.text)"
    $posted = Ask 'POST' '/fluid/api/posts' ([ordered]@{conversation=$conversation;author=$owner;
        text='M7 Windows Record-only post';action='record-only';op="m7-windows-$PID"})
    Need 'Record-only post' ($posted.status -eq 200 -and [bool]$posted.json.post) "$($posted.status) $($posted.text)"
    $reread = Ask 'GET' "/fluid/api/posts?ids=$($posted.json.post)"
    Check 'the post reads back' ($reread.status -eq 200 -and $reread.text.Contains('M7 Windows Record-only post')) "$($reread.status)"
    $coreAsk = Ask-Agent 'Nothing can run this yet.' "core-ask-$PID"
    Check 'with no runtime installed, asking says so at once' ($coreAsk.status -eq 503 -and $coreAsk.json.kind -eq 'CapabilityUnavailable') "$($coreAsk.status) $($coreAsk.text)"
    Invoke-Mentis -Arguments @('service','stop','--config',$config) | Out-Null
    $query = & schtasks.exe /Query /TN $taskName /FO LIST
    Check 'the service task stops' ($LASTEXITCODE -eq 0 -and ($query -join "`n") -notmatch 'Running')
    Check 'no service runtime state remains' (-not (Test-Path (Join-Path $testRoot 'installed\config\service-runtime.json')))
    $firstLog = Service-Log
    Check 'the service keeps what the launcher and the server say' (
        $firstLog.Contains('mentis: starting the installation') -and $firstLog.Contains('answering on') -and
        $firstLog.Contains('mentis: the server ended')) $firstLog

    # -- the installed service with its own MARS -------------------------------------------------
    # The runtime files are transferred beside the installation, never part of it. A service has
    # no shell to take variables from: `service install --runtime` names the directory.
    $runtime = Join-Path $testRoot 'runtime-package'
    New-Item -ItemType Directory -Path (Join-Path $runtime 'bin'), (Join-Path $runtime 'etc') -Force | Out-Null
    Copy-Item -LiteralPath $Mars -Destination (Join-Path $runtime 'bin\mars.exe')
    Copy-Item -LiteralPath $StandIn -Destination (Join-Path $runtime 'bin\mentis-test.exe')
    $backends = [ordered]@{ backends = @([ordered]@{
        id = 'mentis-test'; command = @((Join-Path $runtime 'bin\mentis-test.exe').Replace('\','/'))
        permissions = 'none'; mcp_assembly = 'trust'; version = '1.0'; capabilities = @()
        lacks = [ordered]@{ native_resume = 'the deterministic acceptance runtime keeps no sessions'
                            capacity_reporting = 'the deterministic acceptance runtime has no quota' } }) }
    [IO.File]::WriteAllText((Join-Path $runtime 'etc\backends.json'),
        (ConvertTo-Json -InputObject $backends -Depth 8), [Text.UTF8Encoding]::new($false))
    [IO.File]::WriteAllText((Join-Path $runtime 'etc\runtime.env'),
        "MARS_BACKENDS_FILE=$(Join-Path $runtime 'etc\backends.json')`n", [Text.UTF8Encoding]::new($false))
    Invoke-Mentis -Arguments @('service','install','--config',$config,'--name',$serviceName,'--runtime',$runtime) | Out-Null
    Invoke-Mentis -Arguments @('service','start','--config',$config) | Out-Null
    Need 'service with its runtime answers' (Wait-Ready)
    Sign-In
    $byService = Ask-Agent 'Say the offline answer to the service.' "service-ask-$PID"
    $serviceRequest = $byService.json.expectations | Select-Object -First 1
    Need 'the service takes an ask' ($byService.status -eq 200 -and [bool]$serviceRequest) "$($byService.status) $($byService.text)"
    $serviceMet = Wait-Until 90 {
        $now = Ask 'GET' "/api/turns/$($byService.json.post)"
        $one = $now.json.expectations | Where-Object { $_.id -eq $serviceRequest }
        if ($one -and @($one.satisfied_by).Count -gt 0 -and $one.response_present) { $one }
    }
    Check 'the service''s own MARS runs it to completion' ([bool]$serviceMet -and "$($serviceMet.answered_by.said)".Contains('offline local runtime answer')) (Ask 'GET' "/api/turns/$($byService.json.post)").text
    Check 'MARS keeps its data with this installation' (Test-Path -LiteralPath (Join-Path $testRoot 'installed\data\mars'))
    # Task Scheduler's End takes the launcher alone. The server it leaves keeps its log.
    $served = (Get-Content -Raw -LiteralPath (Join-Path $testRoot 'installed\config\service-runtime.json') | ConvertFrom-Json).pid
    $launcher = (Get-CimInstance Win32_Process -Filter "ProcessId=$served").ParentProcessId
    & "$env:SystemRoot\System32\taskkill.exe" /PID $launcher /F | Out-Null
    $alone = Ask-Agent 'Say the offline answer with the launcher gone.' "alone-ask-$PID"
    $aloneRequest = $alone.json.expectations | Select-Object -First 1
    $aloneMet = Wait-Until 90 {
        $one = (Ask 'GET' "/api/turns/$($alone.json.post)").json.expectations | Where-Object { $_.id -eq $aloneRequest }
        if ($one -and @($one.satisfied_by).Count -gt 0) { $one }
    }
    Check 'ending the launcher alone leaves the server working' ($alone.status -eq 200 -and [bool]$aloneMet) "$($alone.status) $($alone.text)"
    Invoke-Mentis -Arguments @('service','stop','--config',$config) | Out-Null
    $gone = Wait-Until 20 {
        $left = Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($testRoot + '\', [StringComparison]::OrdinalIgnoreCase) }
        if (-not $left) { $true }
    }
    Check 'stopping the service leaves no process of the installation' ([bool]$gone)
    $secondLog = Service-Log
    Check 'the next start keeps the earlier log and begins its own' (
        (Service-Log 'service.1.log') -eq $firstLog -and $secondLog.Contains('dispatch: native production owner')) $secondLog
    Check 'what the server said after its launcher ended is kept' ($secondLog.Contains('stopping: not accepting')) $secondLog
    $token = $script:headers.Authorization.Substring('Bearer '.Length)
    Check 'the service log holds no passphrase or session token' (
        -not ($firstLog + $secondLog).Contains($passphrase) -and -not ($firstLog + $secondLog).Contains($token))

    # -- the same installation in the foreground, with only Windows and itself on PATH -----------
    $front = Start-Process -FilePath (Join-Path $testRoot 'installed\app\bin\mentis.exe') `
        -ArgumentList @('start','--config',"`"$config`"") -PassThru -NoNewWindow `
        -RedirectStandardOutput (Join-Path $testRoot 'server.log') `
        -RedirectStandardError (Join-Path $testRoot 'server.err.log')
    Need 'the server with a runtime answers' (Wait-Ready)
    Check 'a start by hand still shows what the server says' (
        [bool](Wait-Until 10 { "$(Get-Content -Raw -LiteralPath (Join-Path $testRoot 'server.err.log'))".Contains('answering on') }))
    Sign-In

    $asked = Ask-Agent 'Say the offline answer.' "ask-$PID"
    $request = $asked.json.expectations | Select-Object -First 1
    Need 'ask the agent' ($asked.status -eq 200 -and [bool]$request) "$($asked.status) $($asked.text)"
    $turn = $asked.json.post
    $met = Wait-Until 90 {
        $now = Ask 'GET' "/api/turns/$turn"
        $one = $now.json.expectations | Where-Object { $_.id -eq $request }
        if ($one -and @($one.satisfied_by).Count -gt 0 -and $one.response_present) { $one }
    }
    Check 'completion: the request is met' ([bool]$met) (Ask 'GET' "/api/turns/$turn").text
    Check 'result: the agent''s answer is on the request' ([bool]$met -and "$($met.answered_by.said)".Contains('offline local runtime answer')) "$($met.answered_by.said)"
    $found = Ask 'GET' "/fluid/api/search?conversation=$conversation&q=offline%20local%20runtime%20answer"
    Check 'result: Find reads the answer' ($found.status -eq 200 -and $found.text.Contains('offline local runtime answer')) "$($found.status) $($found.text)"
    $activity = Ask 'GET' '/api/activity'
    Check 'activity: the agent''s run is recorded' ($activity.status -eq 200 -and $activity.text.Contains('execution-started') -and $activity.text.Contains('result-returned')) "$($activity.status)"

    $held = Ask-Agent 'OFFLINE_OWNER_STOP_HOLD: work until the owner stops it.' "hold-$PID"
    $holding = $held.json.expectations | Select-Object -First 1
    $running = Wait-Until 60 {
        (Ask 'GET' '/api/working').json.open | Where-Object { $_.expectation -eq $holding -and $_.state -eq 'running' }
    }
    Check 'activity: a run in progress shows as running' ([bool]$running) (Ask 'GET' '/api/working').text
    $stopped = Ask 'POST' "/api/work/$holding/stop" @{ because = 'acceptance owner stop' }
    $told = @($stopped.json.runs | Where-Object { $_.asked -eq $true }).Count -gt 0
    Check 'the owner stops it' ($stopped.status -eq 200 -and $stopped.json.ok -eq $true -and $told) "$($stopped.status) $($stopped.text)"
    $idle = Wait-Until 30 { $w = (Ask 'GET' '/api/working').json; if ($w -and @($w.open).Count -eq 0) { $true } }
    Check 'nothing is left running' ([bool]$idle) (Ask 'GET' '/api/working').text

    # -- what Quiet Chat reads as it is used ------------------------------------------------------
    foreach ($path in @(
            '/api/brain?identity=1', '/fluid/api/participants?limit=500', '/fluid/api/participants?q=help&limit=8&runtimes=1',
            '/fluid/api/conversations?activity=1&limit=40&state=active', '/fluid/api/home/needs-you',
            '/fluid/api/needs-you/items', "/api/conversations/${conversation}?batch=30",
            "/api/conversations/${conversation}?fields=name,participants", "/fluid/api/latest?conversation=$conversation",
            "/api/turns?ids=$turn", "/api/conversations/$conversation/thread/$turn", '/api/pulse',
            '/api/capacity', '/api/working?count=1')) {
        $got = Ask 'GET' $path
        $short = $got.text; if ($short.Length -gt 160) { $short = $short.Substring(0, 160) }
        Check "Quiet Chat read $path" ($got.status -eq 200) "$($got.status) $short"
    }

    # -- fresh-Brain contribute through a hand-started session (no Python) -----------------------
    $freshBrain = Join-Path ((Get-Content -Raw -LiteralPath $config | ConvertFrom-Json).layout.data) 'brain'
    $sessHeaders = @{ 'X-Mentis-Client' = '1' }
    $sess = Ask 'POST' '/api/worker/session' ([ordered]@{
        corpus = $freshBrain; runtime = 'codex'; host = $env:COMPUTERNAME }) $sessHeaders
    $sessionGrant = if ($sess.status -eq 200 -and $sess.json -and $sess.json.grant) { [string]$sess.json.grant } else { '' }
    Check 'fresh Brain: hand-started session receives a manual-session grant' (
        $sess.status -eq 200 -and [bool]$sessionGrant -and $sess.json.scope -eq 'manual-session') "$($sess.status) $($sess.text)"
    if ($sessionGrant) {
        $workerHeaders = @{ 'X-Mentis-Worker' = $sessionGrant }
        $c1 = Ask 'POST' '/api/worker' ([ordered]@{
            corpus = $freshBrain; op = 'contribute'
            args = [ordered]@{ kind = 'observation'; text = 'Fresh-Brain no-Python acceptance contribution.'
                op_key = "m7-contrib-1-$PID" } }) $workerHeaders
        $contribConv = if ($c1.status -eq 200 -and $c1.json -and $c1.json.conversation) { [string]$c1.json.conversation } else { '' }
        $contribTurn = if ($c1.status -eq 200 -and $c1.json -and $c1.json.turn) { [string]$c1.json.turn } else { '' }
        Check 'fresh Brain: first contribute opens Contributions Conversation' (
            $c1.status -eq 200 -and $c1.json.ok -eq $true -and [bool]$contribConv -and [bool]$contribTurn -and
            $c1.json.stands -eq $false -and $c1.json.dispatched -eq $false) "$($c1.status) $($c1.text)"
        $c2 = Ask 'POST' '/api/worker' ([ordered]@{
            corpus = $freshBrain; op = 'contribute'
            args = [ordered]@{ kind = 'finding'; text = 'Second fresh-Brain contribution reuses Contributions.'
                op_key = "m7-contrib-2-$PID" } }) $workerHeaders
        Check 'fresh Brain: second contribute reuses Contributions Conversation' (
            $c2.status -eq 200 -and $c2.json.ok -eq $true -and [bool]$contribConv -and
            $c2.json.conversation -eq $contribConv -and [bool]$c2.json.material) "$($c2.status) $($c2.text)"
        $c1Again = Ask 'POST' '/api/worker' ([ordered]@{
            corpus = $freshBrain; op = 'contribute'
            args = [ordered]@{ kind = 'observation'; text = 'Fresh-Brain no-Python acceptance contribution.'
                op_key = "m7-contrib-1-$PID" } }) $workerHeaders
        Check 'fresh Brain: replayed contribute returns the same Turn' (
            $c1Again.status -eq 200 -and $c1Again.json.replayed -eq $true -and
            [bool]$contribTurn -and $c1Again.json.turn -eq $contribTurn) "$($c1Again.status) $($c1Again.text)"
        $convList = Ask 'GET' '/api/conversations'
        $turnRead = if ($contribTurn) { Ask 'GET' "/api/turns?ids=$contribTurn" } else { @{ status = 0; text = '' } }
        Check 'fresh Brain: Contributions Conversation and Turn read back' (
            [bool]$contribConv -and [bool]$contribTurn -and $convList.status -eq 200 -and
            $convList.text.Contains($contribConv) -and $convList.text.Contains('Contributions') -and
            $turnRead.status -eq 200 -and $turnRead.text.Contains('Fresh-Brain no-Python acceptance contribution.')) (
            "convs=$($convList.status) turn=$($turnRead.status)")
        $ended = Ask 'POST' '/api/worker/session/end' ([ordered]@{
            corpus = $freshBrain; grant = $sessionGrant }) $sessHeaders
        Check 'fresh Brain: hand-started session ends its grant' (
            $ended.status -eq 200 -and $ended.json.ok -eq $true) "$($ended.status) $($ended.text)"
    } else {
        foreach ($name in @(
                'fresh Brain: first contribute opens Contributions Conversation',
                'fresh Brain: second contribute reuses Contributions Conversation',
                'fresh Brain: replayed contribute returns the same Turn',
                'fresh Brain: Contributions Conversation and Turn read back',
                'fresh Brain: hand-started session ends its grant')) {
            Check $name $false 'skipped: no manual-session grant'
        }
    }
    Stop-Front

    # -- a populated Brain ------------------------------------------------------------------------
    if ($BrainCopy) {
        $brainPath = Join-Path ((Get-Content -Raw -LiteralPath $config | ConvertFrom-Json).layout.data) 'brain'
        $resolvedBrain = [IO.Path]::GetFullPath($brainPath)
        $resolvedRoot = [IO.Path]::GetFullPath($testRoot).TrimEnd('\') + '\'
        if (-not $resolvedBrain.StartsWith($resolvedRoot, [StringComparison]::OrdinalIgnoreCase)) {
            throw "test Brain escaped the disposable install: $resolvedBrain"
        }
        Remove-Item -LiteralPath $resolvedBrain -Recurse -Force
        Copy-Item -LiteralPath $BrainCopy -Destination $resolvedBrain -Recurse
        # The retained fixture is protected read-only. Only the disposable copy is made writable;
        # migration and the Record-only write must never touch or loosen the source Brain.
        Get-ChildItem -LiteralPath $resolvedBrain -File -Recurse | ForEach-Object { $_.IsReadOnly = $false }
        Invoke-Mentis -Arguments @('brain','migrate','--config',$config) | Out-Null
        Invoke-Mentis -Arguments @('service','start','--config',$config) | Out-Null
        Need 'populated Brain: service answers' (Wait-Ready)
        Sign-In
        $list = Ask 'GET' '/api/conversations'
        $target = $list.json.conversations | Select-Object -First 1
        $author = (Ask 'GET' '/api/participants?limit=1').json.participants | Select-Object -First 1
        Need 'populated Brain: a post target' ([bool]($target.id -and $author.participant))
        $sent = Ask 'POST' '/fluid/api/posts' ([ordered]@{conversation=$target.id;author=$author.participant;
            text='M7 Windows migrated post';action='record-only';op="m7-windows-copy-$PID"})
        Check 'populated Brain: Record-only post' ($sent.status -eq 200 -and [bool]$sent.json.post) "$($sent.status) $($sent.text)"
        $back = Ask 'GET' "/fluid/api/posts?ids=$($sent.json.post)"
        Check 'populated Brain: reads back' ($back.status -eq 200 -and $back.text.Contains('M7 Windows migrated post')) "$($back.status)"
        Invoke-Mentis -Arguments @('service','stop','--config',$config) | Out-Null
    }
} catch {
    $failed = "$($_.Exception.Message) at line $($_.InvocationInfo.ScriptLineNumber)"
    Write-Host "FAIL $failed"
} finally {
    if ($Evidence) {
        New-Item -ItemType Directory -Path $Evidence -Force | Out-Null
        Stop-Front
        foreach ($log in 'server.log','server.err.log','installed\data\logs\service.log','installed\data\logs\service.1.log') {
            $at = Join-Path $testRoot $log
            if (Test-Path -LiteralPath $at) { Copy-Item -LiteralPath $at -Destination $Evidence -Force }
        }
        $report = [ordered]@{ machine = $env:COMPUTERNAME; at = (Get-Date).ToString('s')
            binaries = @($Mentis, $Server, $Mcp, $Mars | ForEach-Object {
                [ordered]@{ file = $_; sha256 = (Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash.ToLowerInvariant() } })
            stopped = $failed; checks = $results }
        [IO.File]::WriteAllText((Join-Path $Evidence 'windows-no-python.json'),
            (ConvertTo-Json -InputObject $report -Depth 6), [Text.UTF8Encoding]::new($false))
    }
    Remove-TestState
}
$bad = @($results | Where-Object { -not $_.ok }).Count
if ($failed -or $bad) {
    Write-Host "windows no-Python acceptance FAILED: $bad of $($results.Count) checks failed$(if ($failed) { ', stopped early' })"
    exit 1
}
Write-Host "windows no-Python acceptance passed: $($results.Count) checks"
