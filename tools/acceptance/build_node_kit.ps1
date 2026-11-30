# The laptop node kit: a folder (and zip) a second Windows PC runs as it is.
#
#   powershell -File tools\acceptance\build_node_kit.ps1 -Release <release dir> `
#       -Mentis <mentis.exe of the release's commit> -StandIn <mentis-test.exe> -Out <new dir>
#       [-Preview <homelab>\tools\preview.ps1]
#
# From the release: bin\ (mentis-server, mentis-mcp, mars), the Fluid build and the no-Python
# route table of its code. A release holds no installer binary, so `mentis.exe` is built at the
# same commit (`cargo build --release --locked -p mentis-install`). The stand-in runtime is test
# instrumentation (`rustc -O tests\offline\mentis_test_runtime.rs -o mentis-test.exe`). The
# Visual C++ runtime DLL the binaries load is copied beside them: a clean Windows may lack it.
param(
    [Parameter(Mandatory=$true)][string]$Release,
    [Parameter(Mandatory=$true)][string]$Mentis,
    [Parameter(Mandatory=$true)][string]$StandIn,
    [Parameter(Mandatory=$true)][string]$Out,
    [string]$Preview,
    [string]$RuntimeDll
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if (-not $RuntimeDll) { $RuntimeDll = Join-Path $env:SystemRoot 'System32\vcruntime140.dll' }
if (Test-Path -LiteralPath $Out) { throw "$Out exists: the kit goes to a new folder" }
$code = Join-Path $Release 'code'
$commit = (Get-Content -LiteralPath (Join-Path $Release 'RELEASE.json') -Raw | ConvertFrom-Json)

$copies = [ordered]@{
    'bin\mentis.exe'          = $Mentis
    'bin\mentis-server.exe'   = Join-Path $Release 'bin\mentis-server.exe'
    'bin\mentis-mcp.exe'      = Join-Path $Release 'bin\mentis-mcp.exe'
    'bin\mars.exe'            = Join-Path $Release 'bin\mars.exe'
    'bin\vcruntime140.dll'    = $RuntimeDll
    'standin\mentis-test.exe' = $StandIn
    'standin\vcruntime140.dll' = $RuntimeDll
    'share\route-table.json'  = Join-Path $code 'crates\mentis-server\route-table.no-python.json'
    'm7_windows_no_python.ps1' = Join-Path $repo 'tests\m7_windows_no_python.ps1'
    'node.ps1'                = Join-Path $PSScriptRoot 'node-kit\node.ps1'
    'README.md'               = Join-Path $repo 'docs\laptop-node.md'
}
if ($Preview) { $copies['preview.ps1'] = $Preview }
foreach ($name in $copies.Keys) {
    if (-not (Test-Path -LiteralPath $copies[$name] -PathType Leaf)) { throw "missing: $($copies[$name])" }
    $to = Join-Path $Out $name
    New-Item -ItemType Directory -Path (Split-Path -Parent $to) -Force | Out-Null
    Copy-Item -LiteralPath $copies[$name] -Destination $to
}
Copy-Item -LiteralPath (Join-Path $code 'apps\fluid-web\dist') -Destination (Join-Path $Out 'share\fluid') -Recurse
$about = [ordered]@{ release = (Split-Path -Leaf $Release); commit = $commit.source.commit
                     built = (Get-Date).ToString('s'); mentis_exe = (Get-FileHash -LiteralPath $Mentis -Algorithm SHA256).Hash.ToLowerInvariant() }
[IO.File]::WriteAllText((Join-Path $Out 'KIT.json'), ($about | ConvertTo-Json), [Text.UTF8Encoding]::new($false))
$root = (Resolve-Path -LiteralPath $Out).Path
$sums = Get-ChildItem -LiteralPath $root -File -Recurse | Sort-Object FullName | ForEach-Object {
    '{0}  {1}' -f (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant(),
        $_.FullName.Substring($root.Length + 1)
}
[IO.File]::WriteAllLines((Join-Path $root 'SHA256SUMS.txt'), [string[]]$sums, [Text.UTF8Encoding]::new($false))
Compress-Archive -Path (Join-Path $root '*') -DestinationPath "$root.zip"
Write-Host "kit: $root ($($sums.Count) files), $root.zip"
