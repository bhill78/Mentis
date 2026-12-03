# Stops an acceptance step before it fills the disk this PC also serves DAY-TO-DAY from.
# Watches -Drive's free space while process -Root lives. Under -FloorGb it stops every process tree
# under -Root (not -Root itself, which reports and cleans up) and writes why to -Mark. Ends with -Root.
param(
    [Parameter(Mandatory=$true)][int]$Root,
    [Parameter(Mandatory=$true)][string]$Drive,
    [Parameter(Mandatory=$true)][double]$FloorGb,
    [Parameter(Mandatory=$true)][string]$Mark,
    [double]$EverySeconds = 5
)
$ErrorActionPreference = 'Stop'
$info = New-Object System.IO.DriveInfo $Drive
while (Get-Process -Id $Root -ErrorAction SilentlyContinue) {
    $freeGb = [math]::Round($info.AvailableFreeSpace / 1GB, 2)
    if ($freeGb -lt $FloorGb) {
        "$(Get-Date -Format s) free space on $($info.Name) fell to $freeGb GB (floor $FloorGb GB)" |
            Out-File -Encoding utf8 -FilePath $Mark
        foreach ($child in @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$Root")) {
            if ($child.ProcessId -ne $PID) { & taskkill.exe /T /F /PID $child.ProcessId | Out-Null }
        }
    }
    Start-Sleep -Seconds $EverySeconds
}
