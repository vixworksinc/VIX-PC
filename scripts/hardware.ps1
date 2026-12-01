# What this PC has, for "Start VIX-PC.cmd" and VIX-PC.exe: the graphics card's
# maker, name and memory, the PC's memory, and whether it runs under Wine/Proton (Linux).
#
#   -Cmd      lines of `set "HW_...=..."` for the start script to run
#   (none)    a short summary for people, with the profile it picks and why
#
# Nothing is sent anywhere and nothing is written: it only reads Windows' own answers.
param([switch]$Cmd)
$ErrorActionPreference = 'SilentlyContinue'

$cards = @(Get-CimInstance Win32_VideoController | Where-Object { $_.PNPDeviceID -match 'VEN_(10DE|1002|8086)' })
# The card with the most memory is the one games run on (a laptop's Intel chip comes second).
$best = $null; $bestMb = 0
$classKey = 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}'
$regMem = @{}
Get-ChildItem $classKey | ForEach-Object {
    $p = Get-ItemProperty $_.PSPath
    $q = $p.'HardwareInformation.qwMemorySize'
    if ($q -and $p.DriverDesc) { $regMem[$p.DriverDesc] = [int64]$q }
}
foreach ($c in $cards) {
    # Win32_VideoController stops counting at 4 GB; the driver's registry entry does not.
    $mb = if ($regMem.ContainsKey($c.Name)) { [int64]($regMem[$c.Name] / 1MB) } else { [int64]($c.AdapterRAM / 1MB) }
    if ($c.PNPDeviceID -match 'VEN_8086' -and $cards.Count -gt 1) { $mb = [math]::Min($mb, 1) }
    if ($mb -gt $bestMb -or -not $best) { $best = $c; $bestMb = $mb }
}
$vendor = switch -regex ($best.PNPDeviceID) { 'VEN_10DE' { 'nvidia' } 'VEN_1002' { 'amd' } 'VEN_8086' { 'intel' } default { 'unknown' } }
$name = if ($best) { $best.Name } else { 'unknown graphics card' }
$ramMb = [int64]((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1MB)
# Wine and Proton keep a key of their own; a real Windows never has it.
$wine = (Test-Path 'HKLM:\Software\Wine') -or (Test-Path 'HKCU:\Software\Wine')
# Logical processors: the worker threads of ours are sized to them (measured: 32 on the i9-13900KF).
$cpus = [int](Get-CimInstance Win32_ComputerSystem).NumberOfLogicalProcessors
$w = if ($cpus -ge 24) { @(12, 8, 6, 8) } elseif ($cpus -ge 16) { @(8, 6, 4, 4) } elseif ($cpus -ge 12) { @(6, 4, 3, 3) } else { @(4, 3, 2, 2) }

# The profile: how much of the card's memory goes to copies of game memory (VICTORY_WINDOWS_BAR_MB,
# needs Resizable BAR; without it the game falls back by itself), to game buffers on the card, and
# whether the picture is drawn below 1080p. Measured on a 12 GB RTX 4070 and a 6 GB laptop RTX 3050;
# the tiers between are starting points.
$tier = if ($bestMb -ge 20000) { 'xl' } elseif ($bestMb -ge 15000) { 'l' } elseif ($bestMb -ge 11000) { 'm' } elseif ($bestMb -ge 9000) { 's' } elseif ($bestMb -ge 7000) { 'xs' } else { 'xxs' }
$p = switch ($tier) {
    'xl'  { @{ bar = 4096; buffers = 3072; windows = 2048; scale = '' ; label = '20 GB or more' } }
    'l'   { @{ bar = 3072; buffers = 2048; windows = 1536; scale = '' ; label = '16 GB' } }
    'm'   { @{ bar = 2560; buffers = 1536; windows = 1024; scale = '' ; label = '12 GB (the tested card)' } }
    's'   { @{ bar = 1792; buffers = 1024; windows = 768;  scale = '' ; label = '10 GB' } }
    'xs'  { @{ bar = 1536; buffers = 512;  windows = 256;  scale = '0.75'; label = '8 GB' } }
    'xxs' { @{ bar = 1024; buffers = 256;  windows = 0;    scale = '0.5' ; label = '6 GB or less' } }
}
$machine = switch ($vendor) { 'nvidia' { '4070' } 'amd' { '7900xtx' } default { 'auto' } }
$notes = @()
if ($vendor -eq 'amd') { $notes += 'AMD: runs with the AMD profile the upstream project measured on an RX 7900 XTX. Not tested with this build.' }
if ($vendor -eq 'intel') { $notes += 'Intel Arc: untested. Expect problems.' }
if ($vendor -eq 'unknown') { $notes += 'No NVIDIA, AMD or Intel graphics card found.' }
if ($bestMb -lt 7000) { $notes += 'Under 8 GB of graphics memory: the picture is drawn at half size, and textures may still pop in.' }
if ($ramMb -lt 15000) { $notes += 'Under 16 GB of RAM: the game is likely to stutter or run out of memory.' }
if ($wine) { $notes += 'Wine/Proton (Linux): experimental. Wine fakes Windows'' write tracking with page faults, which this emulator leans on heavily; the Linux profile turns the extra tracking and frame generation off. Expect low frame rates.' }

if ($Cmd) {
    "set `"HW_VENDOR=$vendor`""
    "set `"HW_NAME=$($name -replace '[&|<>^%`"]', '')`""
    "set `"HW_VRAM=$bestMb`""
    "set `"HW_RAM=$ramMb`""
    "set `"HW_WINE=$([int]$wine)`""
    "set `"HW_MACHINE=$machine`""
    "set `"HW_BAR=$($p.bar)`""
    "set `"HW_BUFFERS=$($p.buffers)`""
    "set `"HW_WINDOWS=$($p.windows)`""
    "set `"HW_SCALE=$($p.scale)`""
    "set `"HW_TIER=$($p.label)`""
    "set `"HW_THIN=$($w[0])`""
    "set `"HW_UNDER=$($w[1])`""
    "set `"HW_LAND=$($w[2])`""
    "set `"HW_PIPE=$($w[3])`""
    exit 0
}
"Graphics card : $name ($vendor, $([math]::Round($bestMb / 1024, 1)) GB)"
"Memory (RAM)  : $([math]::Round($ramMb / 1024, 1)) GB"
"Processor     : $cpus threads"
"System        : $(if ($wine) { 'Linux (Wine/Proton)' } else { 'Windows' })"
"Profile       : $machine settings, $($p.label) of graphics memory"
foreach ($n in $notes) { "Note          : $n" }
