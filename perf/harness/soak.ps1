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

    Thermal guard: at 83 C or more the next iteration waits until the GPU is below 75 C; at 87 C the
    benchmark processes are killed and the soak stops with STOPPED-HOT.
    A failed iteration stops the soak (nothing is retried): the cause is to be looked at first.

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
    [int]$IterationTimeoutMinutes = 45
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
function Temp { $t = 0.0; if ([double]::TryParse((Smi 'temperature.gpu'), [Globalization.NumberStyles]::Float, [Globalization.CultureInfo]::InvariantCulture, [ref]$t)) { $t } else { -1 } }

# Temperature and power every 5 s, in its own process so a stuck benchmark does not stop it. It also
# enforces the 87 C kill: the flag file tells the loop why the processes disappeared.
$hot = Join-Path $dir 'STOPPED-HOT'
$sampler = Start-Process powershell -WindowStyle Hidden -PassThru -ArgumentList @('-NoProfile', '-Command', @"
Set-Content -LiteralPath '$tempCsv' -Value 'time,temp_c,power_w'
while (`$true) {
  `$v = & nvidia-smi --query-gpu=temperature.gpu,power.draw --format=csv,noheader,nounits 2>`$null | Select-Object -First 1
  if (`$v) {
    `$p = `$v -split ','; Add-Content -LiteralPath '$tempCsv' -Value ('{0:s},{1},{2}' -f (Get-Date), `$p[0].Trim(), `$p[1].Trim())
    `$t = 0.0
    if ([double]::TryParse(`$p[0].Trim(), [Globalization.NumberStyles]::Float, [Globalization.CultureInfo]::InvariantCulture, [ref]`$t) -and `$t -ge 87) {
      Set-Content -LiteralPath '$hot' -Value ('{0:s} {1} C' -f (Get-Date), `$t)
      Get-Process 3DMark,3DMarkSteelNomad,3DMarkSolarBay,Cyberpunk2077,b1-Win64-Shipping -ErrorAction SilentlyContinue | Stop-Process -Force
    }
  }
  Start-Sleep -Seconds 5
}
"@)
$evStart = Get-Date
$deadline = $evStart.AddHours($Hours)
$n = 0; $stop = ''
try {
    while ((Get-Date) -lt $deadline -and -not $stop) {
        $n++
        while (($t = Temp) -ge 83) { Log "waiting to cool: $t C"; Start-Sleep -Seconds 20; if (Test-Path -LiteralPath $hot) { break } }
        if (Test-Path -LiteralPath $hot) { $stop = 'STOPPED-HOT'; break }
        $label = '{0}-{1:D3}' -f $Name, $n
        $cfg = @{ label = $label; workloads = @($Workloads); reps = 1; warmup = $false } | ConvertTo-Json -Compress
        Set-Content -LiteralPath (Join-Path $Root 'next.json') -Value $cfg
        $start = Get-Date
        schtasks /Run /TN $SuiteTask | Out-Null
        $done = Join-Path (Join-Path $Root $label) 'DONE'
        while (-not (Test-Path -LiteralPath $done) -and ((Get-Date) - $start).TotalMinutes -lt $IterationTimeoutMinutes -and -not (Test-Path -LiteralPath $hot)) { Start-Sleep -Seconds 10 }
        $res = if (Test-Path -LiteralPath $hot) { 'HOT' } elseif (Test-Path -LiteralPath $done) { (Get-Content -LiteralPath $done -TotalCount 1).Trim() } else { 'TIMEOUT' }
        Add-Content -LiteralPath $runs -Value ('{0},{1},{2:s},{3:s},{4}' -f $n, $label, $start, (Get-Date), ($res -replace ',', ';'))
        Log "iteration $n $label $res"
        if ($res -ne 'OK') { $stop = "STOPPED: iteration $n $res"; break }
        Start-Sleep -Seconds $IdleSeconds          # the idle point the memory and handle rules are judged at
        $procs = @(Get-Process)
        $pool = (Get-Counter '\Memory\Pool Nonpaged Bytes', '\Memory\Pool Paged Bytes' -ErrorAction SilentlyContinue).CounterSamples
        Add-Content -LiteralPath $idle -Value ('{0:s},{1},{2},{3:F0},{4:F0},{5},{6},{7},{8}' -f (Get-Date), $n, (Smi 'memory.used'),
            ($pool | Where-Object Path -like '*nonpaged*').CookedValue, ($pool | Where-Object Path -like '*pool paged*').CookedValue,
            ($procs | Measure-Object Handles -Sum).Sum, (($procs | Where-Object Name -eq 'dwm' | Measure-Object Handles -Sum).Sum), $procs.Count, (Temp))
    }
} finally {
    Stop-Process -Id $sampler.Id -Force -ErrorAction SilentlyContinue
    # Every driver, display or application error during the soak; the judge fails on any of them.
    $sys = Get-WinEvent -FilterHashtable @{ LogName = 'System'; StartTime = $evStart } -ErrorAction SilentlyContinue |
        Where-Object { $_.Id -in 4101, 4116, 4117, 41, 6008 -or ($_.Id -eq 1001 -and $_.ProviderName -match 'BugCheck|WER-SystemErrorReporting') -or ($_.ProviderName -match 'nvlddmkm|nvdriver|Display' -and $_.Level -le 2) }
    $app = Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'Application Error', 'Application Hang'; StartTime = $evStart } -ErrorAction SilentlyContinue
    @{ system = @($sys | ForEach-Object { '{0:o} {1} {2}' -f $_.TimeCreated, $_.Id, $_.ProviderName })
       application = @($app | ForEach-Object { '{0:o} {1} {2}' -f $_.TimeCreated, $_.Id, (($_.Properties | Select-Object -First 1).Value) }) } |
        ConvertTo-Json | Set-Content -LiteralPath (Join-Path $dir 'soak_events.json')
    if (-not $stop) { $stop = 'COMPLETE' }
    Set-Content -LiteralPath (Join-Path $dir 'SOAK-DONE') -Value $stop
    Log "soak ended: $stop after $n iterations"
}
