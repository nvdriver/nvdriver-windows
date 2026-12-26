<#
.SYNOPSIS
    Background logger for trial weeks on nvdriver_wddm.sys (hardening plan, stage 5).

.DESCRIPTION
    -Register installs a task that starts the logger at logon (hidden, normal priority).
    Every -IntervalSeconds it appends one line to %ProgramData%\nvdriver\trial\telemetry-YYYY-MM-DD.csv:
    time, GPU temperature, power, utilisation, memory used, core clock, fan, the foreground process.
    It also watches for and appends to events.log:
      - a new bugcheck minidump or kernel live dump (a driver reset leaves a WATCHDOG live dump),
      - System log display events 4101 (driver stopped responding and recovered), 4116, 4117,
      - application crashes and hangs (Application log 1000 / 1002),
      - a change of the GPU's driver version (so a boot-guard rollback is visible in the record),
      - GPU temperature at or above -WarnCelsius.
    Events that happened while the logger was not running (a bugcheck, a power loss, the restart after
    them) are recorded at its next start: it keeps the time of its last check and the dumps it has seen.
    Hitches need frame times. If -PresentMon names a PresentMon executable, the logger runs it for the
    foreground program whenever the GPU is busy and writes frames-*.csv next to the telemetry.
    -Summary prints the counts per day and, per frames file, average FPS, 1% low and the number of
    hitches (a frame longer than 50 ms). Nothing is sent anywhere.

.EXAMPLE
    .\trial_logger.ps1 -Register
    .\trial_logger.ps1 -Summary
#>
[CmdletBinding(DefaultParameterSetName = 'Run')]
param(
    [Parameter(ParameterSetName = 'Register')][switch]$Register,
    [Parameter(ParameterSetName = 'Unregister')][switch]$Unregister,
    [Parameter(ParameterSetName = 'Summary')][switch]$Summary,
    [int]$IntervalSeconds = 5,
    [int]$WarnCelsius = 83,
    [string]$PresentMon = ''
)
$ErrorActionPreference = 'Continue'
$TaskName = 'NvdriverTrialLogger'
$Dir = Join-Path $env:ProgramData 'nvdriver\trial'
$Events = Join-Path $Dir 'events.log'
New-Item -ItemType Directory -Force -Path $Dir | Out-Null
$Tab = [char]9
# $when is the time the event happened, which for events found after a restart is not now.
function Ev([string]$kind, [string]$text, [datetime]$when = (Get-Date)) { Add-Content -LiteralPath $Events -Value (('{0:yyyy-MM-ddTHH:mm:ss}' -f $when), $kind, ($text -replace '\s+', ' ') -join $Tab) }

if ($PSCmdlet.ParameterSetName -eq 'Register') {
    $arg = "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$PSCommandPath`" -IntervalSeconds $IntervalSeconds -WarnCelsius $WarnCelsius"
    if ($PresentMon) { $arg += " -PresentMon `"$PresentMon`"" }
    $action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument $arg
    $trigger = New-ScheduledTaskTrigger -AtLogOn
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
    Register-ScheduledTask -TaskName $TaskName -Action $action -Trigger $trigger -Settings $settings -RunLevel Highest -Force | Out-Null
    Start-ScheduledTask -TaskName $TaskName
    "Registered and started $TaskName. Records: $Dir"; return
}
if ($PSCmdlet.ParameterSetName -eq 'Unregister') { Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false; "Removed $TaskName (records kept in $Dir)."; return }
if ($PSCmdlet.ParameterSetName -eq 'Summary') {
    if (-not (Test-Path -LiteralPath $Events)) { 'No events recorded.' }
    else {
        Get-Content -LiteralPath $Events | ForEach-Object { $f = $_ -split $Tab; [pscustomobject]@{ Day = $f[0].Substring(0, 10); Kind = $f[1] } } |
            Group-Object Day, Kind | Sort-Object Name | ForEach-Object { '{0,-28} {1}' -f $_.Name, $_.Count }
    }
    Get-ChildItem -LiteralPath $Dir -Filter 'frames-*.csv' | ForEach-Object {
        # One stream of frames per (process id, swap chain); a game can have several. The stream with the most
        # frames is summarised and the others are counted. PresentMon 1.x names the interval MsBetweenPresents,
        # 2.x FrameTime. Read as a stream: the files can be large.
        $rd = [IO.File]::OpenText($_.FullName); $streams = @{}
        try {
            $hdr = $rd.ReadLine(); if ($null -eq $hdr) { return }
            $cols = $hdr -split ','; $ix = [Array]::IndexOf($cols, 'MsBetweenPresents'); if ($ix -lt 0) { $ix = [Array]::IndexOf($cols, 'FrameTime') }
            $ip = [Array]::IndexOf($cols, 'ProcessID'); $isw = [Array]::IndexOf($cols, 'SwapChainAddress')
            if ($ix -ge 0) {
                while ($null -ne ($line = $rd.ReadLine())) {
                    $c = $line -split ','; if ($c.Length -le $ix) { continue }
                    $v = 0.0
                    if (-not [double]::TryParse($c[$ix], [Globalization.NumberStyles]::Float, [Globalization.CultureInfo]::InvariantCulture, [ref]$v) -or $v -le 0) { continue }
                    $key = $(if ($ip -ge 0) { $c[$ip] } else { '' }) + '/' + $(if ($isw -ge 0) { $c[$isw] } else { '' })
                    if (-not $streams.ContainsKey($key)) { $streams[$key] = New-Object 'System.Collections.Generic.List[double]' }
                    $streams[$key].Add($v)
                }
            }
        } finally { $rd.Close() }
        $ms = $streams.Values | Sort-Object Count -Descending | Select-Object -First 1
        if (-not $ms -or $ms.Count -lt 100) { '{0}: too few frames to summarise' -f $_.BaseName; return }
        $sum = 0.0; $hitch = 0; foreach ($v in $ms) { $sum += $v; if ($v -gt 50) { $hitch++ } }
        $sorted = $ms.ToArray(); [Array]::Sort($sorted); $p99 = $sorted[[Math]::Min($sorted.Length - 1, [Math]::Floor(0.99 * $sorted.Length))]
        '{0}: {1:N1} min, avg {2:N1} FPS, 1% low {3:N1} FPS, {4} hitches over 50 ms{5}' -f $_.BaseName, ($sum / 60000), (1000 * $ms.Count / $sum), (1000 / $p99), $hitch,
            $(if ($streams.Count -gt 1) { " (largest of $($streams.Count) streams)" } else { '' })
    }
    Get-ChildItem -LiteralPath $Dir -Filter 'telemetry-*.csv' | ForEach-Object {
        $rows = Import-Csv -LiteralPath $_.FullName
        $t = $rows | ForEach-Object { [double]$_.temp_c } | Measure-Object -Maximum -Average
        '{0}: {1} samples ({2:N1} h), temperature avg {3:N1} C, max {4:N0} C' -f $_.BaseName, $rows.Count, ($rows.Count * $IntervalSeconds / 3600), $t.Average, $t.Maximum
    }
    return
}

# ---- Run ----
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class NvdFg { [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid); }
'@
function Foreground { $procId = 0; [void][NvdFg]::GetWindowThreadProcessId([NvdFg]::GetForegroundWindow(), [ref]$procId); try { (Get-Process -Id $procId -ErrorAction Stop).ProcessName } catch { '' } }
function DriverVersion { (Get-CimInstance Win32_PnPSignedDriver | Where-Object { $_.DeviceID -like 'PCI\VEN_10DE*' -and $_.DeviceClass -eq 'DISPLAY' } | Select-Object -First 1 | ForEach-Object { "$($_.DriverVersion) $($_.InfName)" }) }
function Dumps { @(Get-ChildItem "$env:SystemRoot\Minidump\*.dmp", "$env:SystemRoot\LiveKernelReports\*\*.dmp", "$env:SystemRoot\MEMORY.DMP" -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName + '|' + $_.LastWriteTimeUtc.Ticks }) }

# State survives a restart, so a bugcheck that killed the logger is recorded when it next starts.
$StateFile = Join-Path $Dir 'state.json'
$seenDumps = New-Object 'System.Collections.Generic.HashSet[string]'
# Read the saved state, or the copy before it if a reset cut the last save short.
$state = $null
foreach ($cand in $StateFile, "$StateFile.bak") {
    try { $s0 = Get-Content -LiteralPath $cand -Raw -ErrorAction Stop | ConvertFrom-Json; if ($s0.lastCheck) { $state = $s0; break } } catch {}
}
$hadState = (Test-Path -LiteralPath $StateFile) -or (Test-Path -LiteralPath "$StateFile.bak")
if ($state) {
    foreach ($d in @($state.dumps)) { [void]$seenDumps.Add([string]$d) }
    $lastEventCheck = [datetime]::Parse($state.lastCheck, [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::RoundtripKind)
    $driver = [string]$state.driver
} elseif ($hadState) {
    # Both copies are unreadable. Do not pretend this is a first run: look back to the first telemetry file.
    $first = Get-ChildItem -LiteralPath $Dir -Filter 'telemetry-*.csv' | Sort-Object Name | Select-Object -First 1
    $lastEventCheck = if ($first) { $first.CreationTime } else { (Get-Date).AddDays(-30) }
    $driver = DriverVersion
    Ev 'state-lost' "saved state unreadable; events are re-read from $($lastEventCheck.ToString('s')) and may repeat earlier entries"
} else {
    Dumps | ForEach-Object { [void]$seenDumps.Add($_) }     # first run: what is already there is not news
    $lastEventCheck = Get-Date
    $driver = DriverVersion
}
function Save-State {
    # Write beside the file, flush, then swap; the previous copy is kept as .bak.
    $tmp = "$StateFile.tmp"
    $json = @{ lastCheck = $lastEventCheck.ToString('o'); dumps = @($seenDumps); driver = $driver } | ConvertTo-Json
    $fs = [IO.File]::Open($tmp, 'Create', 'Write', 'None')
    try { $b = [Text.Encoding]::UTF8.GetBytes($json); $fs.Write($b, 0, $b.Length); $fs.Flush($true) } finally { $fs.Close() }
    if (Test-Path -LiteralPath $StateFile) { [IO.File]::Replace($tmp, $StateFile, "$StateFile.bak") } else { [IO.File]::Move($tmp, $StateFile) }
}
function Check-Events([datetime]$since) {
    Get-WinEvent -FilterHashtable @{ LogName = 'System'; Id = 4101, 4116, 4117; StartTime = $since } -ErrorAction SilentlyContinue |
        ForEach-Object { Ev "display-$($_.Id)" $_.Message $_.TimeCreated }
    # 41: restart without a clean shutdown; 1001 (BugCheck): the stop code; 6008: unexpected shutdown.
    Get-WinEvent -FilterHashtable @{ LogName = 'System'; Id = 41, 1001, 6008; StartTime = $since } -ErrorAction SilentlyContinue |
        Where-Object { $_.Id -ne 1001 -or $_.ProviderName -match 'BugCheck|WER-SystemErrorReporting' } |
        ForEach-Object { Ev $(if ($_.Id -eq 1001) { 'bugcheck' } else { 'unclean-shutdown' }) $_.Message $_.TimeCreated }
    # Other providers reuse the numbers 1000 and 1002, so name the two that mean a crash and a hang.
    Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'Application Error', 'Application Hang'; Id = 1000, 1002; StartTime = $since } -ErrorAction SilentlyContinue |
        ForEach-Object { Ev $(if ($_.Id -eq 1000) { 'app-crash' } else { 'app-hang' }) (($_.Properties | Select-Object -First 4 | ForEach-Object { $_.Value }) -join ' ') $_.TimeCreated }
}
Ev 'start' "logger started; driver $(DriverVersion); boot $((Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToString('s')); last check $($lastEventCheck.ToString('s'))"
# Catch up on what happened while the logger was not running.
foreach ($d in Dumps) { if ($seenDumps.Add($d)) { $part = $d -split '\|'; Ev 'dump' $part[0] ([datetime]::new([long]$part[1], 'Utc').ToLocalTime()) } }
$startCheck = Get-Date; Check-Events $lastEventCheck; $lastEventCheck = $startCheck
$dv = DriverVersion; if ($dv -ne $driver) { Ev 'driver-change' "$driver -> $dv"; $driver = $dv }
Save-State
$hot = $false; $pm = $null; $pmFor = ''
while ($true) {
    $now = Get-Date
    $csv = Join-Path $Dir ('telemetry-{0:yyyy-MM-dd}.csv' -f $now)
    if (-not (Test-Path -LiteralPath $csv)) { Set-Content -LiteralPath $csv -Value 'time,temp_c,power_w,util_pct,mem_used_mib,clock_mhz,fan_pct,foreground' }
    $q = & nvidia-smi --query-gpu=temperature.gpu,power.draw,utilization.gpu,memory.used,clocks.gr,fan.speed --format=csv,noheader,nounits 2>$null | Select-Object -First 1
    $fg = Foreground
    if ($q) {
        $v = ($q -split ',') | ForEach-Object { $_.Trim() }
        Add-Content -LiteralPath $csv -Value ('{0:s},{1},{2}' -f $now, ($v -join ','), $fg)
        $temp = 0.0
        if ([double]::TryParse($v[0], [ref]$temp)) {
            if ($temp -ge $WarnCelsius -and -not $hot) { $hot = $true; Ev 'hot' "GPU $temp C (limit $WarnCelsius), foreground $fg" }
            elseif ($temp -lt $WarnCelsius - 3) { $hot = $false }
        }
    } else { Add-Content -LiteralPath $csv -Value ('{0:s},,,,,,,{1}' -f $now, $fg) }

    foreach ($d in Dumps) { if ($seenDumps.Add($d)) { $part = $d -split '\|'; Ev 'dump' $part[0] ([datetime]::new([long]$part[1], 'Utc').ToLocalTime()) } }
    if (($now - $lastEventCheck).TotalSeconds -ge 30) {
        Check-Events $lastEventCheck
        $dv = DriverVersion
        if ($dv -ne $driver) { Ev 'driver-change' "$driver -> $dv"; $driver = $dv }
        $lastEventCheck = $now
        Save-State
    }
    if ($PresentMon -and (Test-Path -LiteralPath $PresentMon)) {
        $busy = $q -and ([int](($q -split ',')[2].Trim()) -ge 50)
        if ($busy -and $fg -and $fg -ne $pmFor -and -not ($pm -and -not $pm.HasExited)) {
            $out = Join-Path $Dir ('frames-{0:yyyyMMdd-HHmmss}-{1}.csv' -f $now, $fg)
            $pm = Start-Process -FilePath $PresentMon -ArgumentList "--process_name `"$fg.exe`" --output_file `"$out`" --terminate_on_proc_exit --stop_existing_session --no_console_stats" -WindowStyle Hidden -PassThru
            $pmFor = $fg
        }
        if ($pm -and $pm.HasExited) { $pm = $null; $pmFor = '' }
    }
    Start-Sleep -Seconds $IntervalSeconds
}
