# Samples memory every 5 s while victory.exe runs, into a CSV next to the run's log.
# Reads Windows counters only; changes nothing.
param([Parameter(Mandatory)] [string] $Out)
$ErrorActionPreference = 'SilentlyContinue'
"time,ws_mb,private_mb,sys_avail_mb,pagefile_used_mb,hard_faults_per_s,pages_in_per_s,gpu_dedicated_mb,gpu_shared_mb" | Out-File -Encoding utf8 $Out
$p = $null
for ($i = 0; $i -lt 120 -and -not $p; $i++) { Start-Sleep 1; $p = Get-Process victory -ErrorAction SilentlyContinue | Select-Object -First 1 }
if (-not $p) { exit }
while (-not $p.HasExited) {
    $p.Refresh()
    $c = (Get-Counter -Counter @(
        '\Memory\Available MBytes', '\Memory\Page Faults/sec', '\Memory\Pages Input/sec',
        '\Paging File(_Total)\% Usage',
        "\GPU Process Memory(pid_$($p.Id)*)\Dedicated Usage", "\GPU Process Memory(pid_$($p.Id)*)\Shared Usage"
    ) -SampleInterval 1 -MaxSamples 1).CounterSamples
    $get = { param($like) ($c | Where-Object Path -like $like | Measure-Object CookedValue -Sum).Sum }
    $pf = (Get-CimInstance Win32_PageFileUsage | Measure-Object CurrentUsage -Sum).Sum
    "{0},{1},{2},{3},{4},{5},{6},{7},{8}" -f (Get-Date -Format HH:mm:ss), [int]($p.WorkingSet64 / 1MB), [int]($p.PrivateMemorySize64 / 1MB),
        [int](& $get '*available mbytes'), $pf, [int](& $get '*page faults/sec'), [int](& $get '*pages input/sec'),
        [int]((& $get '*dedicated usage') / 1MB), [int]((& $get '*shared usage') / 1MB) | Out-File -Append -Encoding utf8 $Out
    Start-Sleep 4
}
