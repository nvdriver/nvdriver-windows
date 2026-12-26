<#
.SYNOPSIS
    Soak driver for hardening stage 2: loops the paired suite's workloads for a number of hours and
    records the figures the drift rules in harden-plan.md are judged on.

.DESCRIPTION
    Run it in the interactive desktop session (the same way paired_suite.ps1 is run, through the
    BenchSuite scheduled task that executes paired_suite.ps1 with C:\Temp\bench\next.json).
    Each iteration runs every workload once, without warm-up, as suite label <Name>-NNN, so every
    iteration leaves a normal suite result directory. Between iterations the machine idles for
    -IdleSeconds and one line goes to soak_idle.csv: memory in use on the GPU, kernel pool sizes,
    handle counts, temperature. A background sampler writes temperature and power every 5 s to
    soak_temp.csv for the whole soak.

    Thermal guard: at 83 C or more the next iteration waits until the GPU is below 75 C, for at most
    -CoolMinutes; at 87 C the suite and the benchmark processes are stopped and the soak ends with
    STOPPED-HOT. A temperature that cannot be read is treated like one that is too high: no reading for
    30 s, or a sampler that died, stops everything with STOPPED-NOTEMP.
    A failed or timed-out iteration stops the suite task and its processes and ends the soak (nothing
    is retried): the cause is to be looked at first.

    Judge the result with: python perf/harness/soak_judge.py <soak directory>

.EXAMPLE
    .\soak.ps1 -Name soak12 -Hours 12
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[A-Za-z0-9_]+$')][string]$Name,
    [double]$Hours = 12,
    [string[]]$Workloads = @('sn', 'sbedx', 'cp', 'wk'),
    [string]$Root = 'C:\Temp\bench',
    [string]$SuiteTask = 'BenchSuite',
    [int]$IdleSeconds = 90,
    [int]$IterationTimeoutMinutes = 45,
    [int]$CoolMinutes = 10
)
$ErrorActionPreference = 'Continue'
$dir = Join-Path $Root $Name
if (Test-Path -LiteralPath $dir) { throw "$dir exists already; choose another -Name." }
New-Item -ItemType Directory -Path $dir | Out-Null
$runs = Join-Path $dir 'soak_runs.csv'; $idle = Join-Path $dir 'soak_idle.csv'; $tempCsv = Join-Path $dir 'soak_temp.csv'
Set-Content -LiteralPath $runs -Value 'iteration,label,start,end,result'
Set-Content -LiteralPath $idle -Value 'time,iteration,vram_used_mib,pool_nonpaged_bytes,pool_paged_bytes,handles_total,handles_dwm,processes,temp_c'
function Log([string]$m) { Add-Content -LiteralPath (Join-Path $dir 'soak.log') -Value ('{0:s} {1}' -f (Get-Date), $m) }
function Smi([string]$q) { $v = & nvidia-smi "--query-gpu=$q" --format=csv,noheader,nounits 2>$null | Select-Object -First 1; if ($v) { $v.Trim() } else { '' } }
# $null when the temperature cannot be read; callers must treat that as "stop", never as "cool".
function Temp { $t = 0.0; if ([double]::TryParse((Smi 'temperature.gpu'), [Globalization.NumberStyles]::Float, [Globalization.CultureInfo]::InvariantCulture, [ref]$t)) { $t } else { $null } }
$BenchProcs = '3DMark', '3DMarkSteelNomad', '3DMarkSolarBay', 'javaw', 'Cyberpunk2077', 'b1-Win64-Shipping'
function Stop-Workloads {
    schtasks /End /TN $SuiteTask 2>$null | Out-Null
    Get-Process -Name $BenchProcs -ErrorAction SilentlyContinue | Stop-Process -Force
}
# The guard is only as good as its sampler: alive, and a line written in the last 30 s.
function Guard-Alive {
    if ($sampler.HasExited) { return $false }
    $f = Get-Item -LiteralPath $tempCsv -ErrorAction SilentlyContinue
    return ($null -ne $f -and ((Get-Date) - $f.LastWriteTime).TotalSeconds -le 30)
}

# Temperature and power every 5 s, in its own process so a stuck benchmark does not stop it. It also
# enforces the 87 C kill: the flag file tells the loop why the processes disappeared.
$hot = Join-Path $dir 'STOPPED-HOT'; $noTemp = Join-Path $dir 'STOPPED-NOTEMP'
$procList = ($BenchProcs -join ',')
$sampler = Start-Process powershell -WindowStyle Hidden -PassThru -ArgumentList @('-NoProfile', '-Command', @"
Set-Content -LiteralPath '$tempCsv' -Value 'time,temp_c,power_w'
`$lastGood = Get-Date
while (`$true) {
  `$v = & nvidia-smi --query-gpu=temperature.gpu,power.draw --format=csv,noheader,nounits 2>`$null | Select-Object -First 1
  `$t = 0.0; `$ok = `$false
  if (`$v) { `$p = `$v -split ','; `$ok = [double]::TryParse(`$p[0].Trim(), [Globalization.NumberStyles]::Float, [Globalization.CultureInfo]::InvariantCulture, [ref]`$t) }
  if (`$ok) {
    `$lastGood = Get-Date
    Add-Content -LiteralPath '$tempCsv' -Value ('{0:s},{1},{2}' -f (Get-Date), `$t, `$p[1].Trim())
    if (`$t -ge 87) {
      Set-Content -LiteralPath '$hot' -Value ('{0:s} {1} C' -f (Get-Date), `$t)
      schtasks /End /TN '$SuiteTask' 2>`$null | Out-Null
      Get-Process -Name $procList -ErrorAction SilentlyContinue | Stop-Process -Force
    }
  } elseif (((Get-Date) - `$lastGood).TotalSeconds -ge 30) {
    Set-Content -LiteralPath '$noTemp' -Value ('{0:s} no temperature reading for 30 s' -f (Get-Date))
    schtasks /End /TN '$SuiteTask' 2>`$null | Out-Null
    Get-Process -Name $procList -ErrorAction SilentlyContinue | Stop-Process -Force
  }
  Start-Sleep -Seconds 5
}
"@)
function Guard-Stop { if (Test-Path -LiteralPath $hot) { 'STOPPED-HOT' } elseif (Test-Path -LiteralPath $noTemp) { 'STOPPED-NOTEMP' } elseif (-not (Guard-Alive)) { 'STOPPED-NOTEMP: temperature sampler is not running or not writing' } else { '' } }
Start-Sleep -Seconds 12                              # the sampler must prove itself before anything is launched
if (-not (Guard-Alive)) { Stop-Process -Id $sampler.Id -Force -ErrorAction SilentlyContinue; Set-Content -LiteralPath (Join-Path $dir 'SOAK-DONE') -Value 'STOPPED-NOTEMP: no temperature reading at start'; throw 'No temperature reading; the soak was not started.' }
$evStart = Get-Date
@{ name = $Name; hours = $Hours; workloads = @($Workloads); started = $evStart.ToString('s') } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $dir 'soak_meta.json')
$deadline = $evStart.AddHours($Hours)
$n = 0; $stop = ''
try {
    while ((Get-Date) -lt $deadline -and -not $stop) {
        $n++
        $stop = Guard-Stop; if ($stop) { break }
        $t = Temp
        if ($null -eq $t) { $stop = 'STOPPED-NOTEMP: temperature unreadable before iteration ' + $n; break }
        if ($t -ge 83) {                              # wait until below 75 C, for a bounded time
            $coolEnd = (Get-Date).AddMinutes($CoolMinutes)
            while ($true) {
                Log "waiting to cool: $t C"; Start-Sleep -Seconds 20
                $stop = Guard-Stop; if ($stop) { break }
                $t = Temp
                if ($null -eq $t) { $stop = 'STOPPED-NOTEMP: temperature unreadable while cooling'; break }
                if ($t -lt 75) { break }
                if ((Get-Date) -ge $coolEnd) { $stop = "STOPPED-HOT: still $t C after $CoolMinutes minutes of cooling"; break }
                if ((Get-Date) -ge $deadline) { break }
            }
            if ($stop -or (Get-Date) -ge $deadline) { break }
        }
        $label = '{0}-{1:D3}' -f $Name, $n
        $cfg = @{ label = $label; workloads = @($Workloads); reps = 1; warmup = $false } | ConvertTo-Json -Compress
        Set-Content -LiteralPath (Join-Path $Root 'next.json') -Value $cfg
        $start = Get-Date
        schtasks /Run /TN $SuiteTask | Out-Null
        $done = Join-Path (Join-Path $Root $label) 'DONE'
        $guard = ''
        while (-not (Test-Path -LiteralPath $done) -and ((Get-Date) - $start).TotalMinutes -lt $IterationTimeoutMinutes) {
            Start-Sleep -Seconds 10
            $guard = Guard-Stop; if ($guard) { break }
        }
        $res = if ($guard) { $guard } elseif (Test-Path -LiteralPath $done) { (Get-Content -LiteralPath $done -TotalCount 1).Trim() } else { 'TIMEOUT' }
        if ($res -ne 'OK') { Stop-Workloads }         # a timeout, a guard stop or a failure: nothing keeps running
        Add-Content -LiteralPath $runs -Value ('{0},{1},{2:s},{3:s},{4}' -f $n, $label, $start, (Get-Date), ($res -replace ',', ';'))
        Log "iteration $n $label $res"
        if ($res -ne 'OK') { $stop = $(if ($guard) { $guard } else { "STOPPED: iteration $n $res" }); break }
        Start-Sleep -Seconds $IdleSeconds          # the idle point the memory and handle rules are judged at
        $procs = @(Get-Process)
        $pool = (Get-Counter '\Memory\Pool Nonpaged Bytes', '\Memory\Pool Paged Bytes' -ErrorAction SilentlyContinue).CounterSamples
        Add-Content -LiteralPath $idle -Value ('{0:s},{1},{2},{3:F0},{4:F0},{5},{6},{7},{8}' -f (Get-Date), $n, (Smi 'memory.used'),
            ($pool | Where-Object Path -like '*nonpaged*').CookedValue, ($pool | Where-Object Path -like '*pool paged*').CookedValue,
            ($procs | Measure-Object Handles -Sum).Sum, (($procs | Where-Object Name -eq 'dwm' | Measure-Object Handles -Sum).Sum), $procs.Count, (Temp))
        # (an unreadable figure leaves its field empty; the judge refuses to pass a run with such a point)
    }
} finally {
    Stop-Workloads                                    # whatever the reason for leaving: before the guard goes away
    Stop-Process -Id $sampler.Id -Force -ErrorAction SilentlyContinue
    # Every driver, display or application error during the soak; the judge fails on any of them, and on
    # a log that could not be read. "No events" is a successful query; anything else thrown is recorded.
    $queryErrors = @()
    function Read-Log([hashtable]$filter) {
        try { @(Get-WinEvent -FilterHashtable $filter -ErrorAction Stop) }
        catch {
            if ($_.FullyQualifiedErrorId -like 'NoMatchingEventsFound*') { @() }
            else { $script:queryErrors += "$($filter.LogName): $($_.Exception.Message)"; @() }
        }
    }
    $sys = Read-Log @{ LogName = 'System'; StartTime = $evStart } |
        Where-Object { $_.Id -in 4101, 4116, 4117, 41, 6008 -or ($_.Id -eq 1001 -and $_.ProviderName -match 'BugCheck|WER-SystemErrorReporting') -or ($_.ProviderName -match 'nvlddmkm|nvdriver|Display' -and $_.Level -le 2) }
    $app = Read-Log @{ LogName = 'Application'; ProviderName = 'Application Error', 'Application Hang'; StartTime = $evStart }
    @{ system = @($sys | ForEach-Object { '{0:o} {1} {2}' -f $_.TimeCreated, $_.Id, $_.ProviderName })
       application = @($app | ForEach-Object { '{0:o} {1} {2}' -f $_.TimeCreated, $_.Id, (($_.Properties | Select-Object -First 1).Value) })
       query_errors = @($queryErrors) } |
        ConvertTo-Json | Set-Content -LiteralPath (Join-Path $dir 'soak_events.json')
    if (-not $stop) { $stop = $(if ((Get-Date) -ge $deadline) { 'COMPLETE' } else { 'STOPPED: interrupted' }) }
    Set-Content -LiteralPath (Join-Path $dir 'SOAK-DONE') -Value $stop
    Log "soak ended: $stop after $n iterations"
}
