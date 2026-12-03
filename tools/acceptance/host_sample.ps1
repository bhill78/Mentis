# One JSON line every few seconds about the whole machine, beside a load run: so that a slow or busy
# answer can be told apart from a stall of the machine (which another server on it shows too).
# Read-only. Ends with process -Parent, or when stopped.
param(
    [Parameter(Mandatory=$true)][string]$Out,
    [Parameter(Mandatory=$true)][int]$Parent,
    [double]$EverySeconds = 2
)
$ErrorActionPreference = 'Continue'
$before = @{}
$last = Get-Date
while (Get-Process -Id $Parent -ErrorAction SilentlyContinue) {
    $now = Get-Date
    $span = [math]::Max(($now - $last).TotalSeconds, 0.001)
    $last = $now
    $cpu = (Get-CimInstance Win32_PerfFormattedData_PerfOS_Processor -Filter "Name='_Total'").PercentProcessorTime
    $queue = (Get-CimInstance Win32_PerfFormattedData_PerfOS_System).ProcessorQueueLength
    $mem = Get-CimInstance Win32_PerfFormattedData_PerfOS_Memory
    $disk = Get-CimInstance Win32_PerfFormattedData_PerfDisk_PhysicalDisk -Filter "Name='_Total'"
    $seen = @{}
    $busy = foreach ($p in Get-Process) {
        if ($null -eq $p.CPU) { continue }
        $seen[$p.Id] = $p.CPU
        if ($before.ContainsKey($p.Id)) {
            $used = ($p.CPU - $before[$p.Id]) / $span
            if ($used -gt 0.2) { [pscustomobject]@{ pid = $p.Id; name = $p.ProcessName; cores = [math]::Round($used, 2); ws_mb = [int]($p.WorkingSet64 / 1MB) } }
        }
    }
    $before = $seen
    $line = [ordered]@{
        at = $now.ToString('yyyy-MM-ddTHH:mm:ss.fff'); sample_s = [math]::Round($span, 2)
        cpu_pct = [int]$cpu; cpu_queue = [int]$queue
        mem_available_mb = [int]$mem.AvailableMBytes; commit_pct = [int]$mem.PercentCommittedBytesInUse; pages_per_s = [int]$mem.PagesPersec
        disk_queue = [int]$disk.CurrentDiskQueueLength; disk_idle_pct = [int]$disk.PercentIdleTime
        busiest = @($busy | Sort-Object cores -Descending | Select-Object -First 8)
    }
    ($line | ConvertTo-Json -Compress -Depth 4) | Out-File -Append -Encoding utf8 -FilePath $Out
    Start-Sleep -Seconds $EverySeconds
}
