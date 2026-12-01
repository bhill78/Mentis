# The laptop node kit: a folder (and zip) a second Windows PC runs as it is.
#
#   powershell -File tools\acceptance\build_node_kit.ps1 -Release <release dir> `
#       -Mentis <mentis.exe of the release's commit> -StandIn <mentis-test.exe> -Out <new dir>
#       [-Preview <homelab>\tools\preview.ps1]
#
# From the release: bin\ (mentis-server, mentis-mcp, mars), the Fluid build and the no-Python
# route table of its code. A release holds no installer binary, so `mentis.exe` is built at the
# same commit (`cargo build --release --locked -p mentis-install`). The stand-in runtime is test
# instrumentation (`rustc --edition 2021 -O -C target-feature=+crt-static
# tests\offline\mentis_test_runtime.rs -o mentis-test.exe`; plain `rustc` reads no cargo
# configuration). A clean Windows may lack the Visual C++ runtime and the kit carries none:
# an executable that loads it is refused here.
param(
    [Parameter(Mandatory=$true)][string]$Release,
    [Parameter(Mandatory=$true)][string]$Mentis,
    [Parameter(Mandatory=$true)][string]$StandIn,
    [Parameter(Mandatory=$true)][string]$Out,
    [string]$Preview
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if (Test-Path -LiteralPath $Out) { throw "$Out exists: the kit goes to a new folder" }
$code = Join-Path $Release 'code'
$commit = (Get-Content -LiteralPath (Join-Path $Release 'RELEASE.json') -Raw | ConvertFrom-Json)

$copies = [ordered]@{
    'bin\mentis.exe'          = $Mentis
    'bin\mentis-server.exe'   = Join-Path $Release 'bin\mentis-server.exe'
    'bin\mentis-mcp.exe'      = Join-Path $Release 'bin\mentis-mcp.exe'
    'bin\mars.exe'            = Join-Path $Release 'bin\mars.exe'
    'standin\mentis-test.exe' = $StandIn
    'share\route-table.json'  = Join-Path $code 'crates\mentis-server\route-table.no-python.json'
    'm7_windows_no_python.ps1' = Join-Path $repo 'tests\m7_windows_no_python.ps1'
    'node.ps1'                = Join-Path $PSScriptRoot 'node-kit\node.ps1'
    'README.md'               = Join-Path $repo 'docs\laptop-node.md'
}
if ($Preview) { $copies['preview.ps1'] = $Preview }
# The DLLs a Windows executable names in its import and delay-import tables.
function Get-PeImports([string]$Path) {
    $bytes = [IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $Path).Path)
    function Word([int]$At) { [BitConverter]::ToUInt16($bytes, $At) }
    function Long([int]$At) { [BitConverter]::ToUInt32($bytes, $At) }
    $pe = [int](Long 0x3c)
    if ((Word 0) -ne 0x5a4d -or (Long $pe) -ne 0x4550) { throw "$Path is not a Windows executable" }
    $optional = $pe + 24
    $directories = $optional + $(if ((Word $optional) -eq 0x20b) { 112 } else { 96 })
    $first = $optional + (Word ($pe + 20))
    $sections = @(foreach ($i in 0..((Word ($pe + 6)) - 1)) {
        $at = $first + 40 * $i
        @{ address = Long ($at + 12); size = [Math]::Max((Long ($at + 8)), (Long ($at + 16))); raw = Long ($at + 20) }
    })
    function Offset([long]$Rva) {
        foreach ($s in $sections) {
            if ($Rva -ge $s.address -and $Rva -lt $s.address + $s.size) { return [int]($s.raw + $Rva - $s.address) }
        }
        throw "$Path`: no section holds address $Rva"
    }
    # (data directory, size of one descriptor, where in it the DLL's name is)
    foreach ($table in @(@(1, 20, 12), @(13, 32, 4))) {
        $directory, $length, $nameAt = $table
        if ($directory -ge (Long ($directories - 4)) -or (Long ($directories + 8 * $directory)) -eq 0) { continue }
        $entry = Offset (Long ($directories + 8 * $directory))
        while ((Long ($entry + $nameAt)) -ne 0) {
            $start = Offset (Long ($entry + $nameAt))
            [Text.Encoding]::ASCII.GetString($bytes, $start, [Array]::IndexOf($bytes, [byte]0, $start) - $start)
            $entry += $length
        }
    }
}
foreach ($name in $copies.Keys) {
    if (-not (Test-Path -LiteralPath $copies[$name] -PathType Leaf)) { throw "missing: $($copies[$name])" }
    if ($name -like '*.exe') {
        $needs = @(Get-PeImports $copies[$name] | Where-Object { $_ -match '^(vcruntime|msvcp|concrt|vccorlib).*\.dll$' })
        if ($needs) {
            throw "$($copies[$name]) loads $($needs -join ', '), which a clean Windows may lack: build it with a static C runtime (.cargo\config.toml; rustc -C target-feature=+crt-static)"
        }
    }
}
foreach ($name in $copies.Keys) {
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
