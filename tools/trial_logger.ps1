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
    Hitches are not measured by this script: they need frame times. If -PresentMon names a PresentMon
    executable, the logger runs it for the foreground game and writes its CSV next to the telemetry;
    perf/harness/presentmon.py summarises those files.
    -Summary prints the counts per day. Nothing is sent anywhere.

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
function Ev([string]$kind, [string]$text) { Add-Content -LiteralPath $Events -Value (('{0:yyyy-MM-ddTHH:mm:ss}' -f (Get-Date)), $kind, ($text -replace '\s+', ' ') -join $Tab) }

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

$seenDumps = New-Object 'System.Collections.Generic.HashSet[string]'; Dumps | ForEach-Object { [void]$seenDumps.Add($_) }
$lastEventCheck = Get-Date
$driver = DriverVersion
Ev 'start' "logger started; driver $driver; boot $((Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToString('s'))"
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

    foreach ($d in Dumps) { if ($seenDumps.Add($d)) { Ev 'dump' ($d -split '\|')[0] } }
    if (($now - $lastEventCheck).TotalSeconds -ge 30) {
        Get-WinEvent -FilterHashtable @{ LogName = 'System'; Id = 4101, 4116, 4117; StartTime = $lastEventCheck } -ErrorAction SilentlyContinue |
            ForEach-Object { Ev "display-$($_.Id)" $_.Message }
        Get-WinEvent -FilterHashtable @{ LogName = 'Application'; Id = 1000, 1002; StartTime = $lastEventCheck } -ErrorAction SilentlyContinue |
            ForEach-Object { Ev $(if ($_.Id -eq 1000) { 'app-crash' } else { 'app-hang' }) (($_.Properties | Select-Object -First 4 | ForEach-Object { $_.Value }) -join ' ') }
        $dv = DriverVersion
        if ($dv -ne $driver) { Ev 'driver-change' "$driver -> $dv"; $driver = $dv }
        $lastEventCheck = $now
    }
    if ($PresentMon -and (Test-Path -LiteralPath $PresentMon)) {
        $busy = $q -and ([int](($q -split ',')[2].Trim()) -ge 50)
        if ($busy -and $fg -and $fg -ne $pmFor -and -not ($pm -and -not $pm.HasExited)) {
            $out = Join-Path $Dir ('frames-{0:yyyyMMdd-HHmmss}-{1}.csv' -f $now, $fg)
            $pm = Start-Process -FilePath $PresentMon -ArgumentList "--process_name $fg.exe --output_file `"$out`" --terminate_on_proc_exit --stop_existing_session --no_console_stats" -WindowStyle Hidden -PassThru
            $pmFor = $fg
        }
        if ($pm -and $pm.HasExited) { $pm = $null; $pmFor = '' }
    }
    Start-Sleep -Seconds $IntervalSeconds
}
