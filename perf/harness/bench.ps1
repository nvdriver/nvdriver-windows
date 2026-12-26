param(
    [string]$Label = "run",
    [int]$Repeats = 3,
    [int]$WindowSec = 12,
    [string]$Cases = "goose,heaven"
)
$ErrorActionPreference = 'Continue'
$logon = Get-Process LogonUI -EA SilentlyContinue
if ($logon) {
    Write-Host "ERROR: LogonUI is running (screen locked) — refusing to measure occluded frames!"
    exit 2
}
$pm = "C:\Users\Eric\nvdriver-windows\target\tools\PresentMon-2.6.1-x64.exe"
$outDir = "C:\Temp\perf_results\$Label"
New-Item -ItemType Directory -Path $outDir -Force | Out-Null

$drvVer = (Get-WmiObject Win32_VideoController | Where-Object { $_.Name -match '5090' } | Select-Object -First 1).DriverVersion
Write-Host "=== BENCH Label=$Label Driver=$drvVer Repeats=$Repeats Window=${WindowSec}s ==="

$caseDefs = @{
    goose = @{
        Exe = "C:\Program Files (x86)\Steam\steamapps\common\Untitled Goose Game\Untitled.exe"
        Args = ""
        Wd = "C:\Program Files (x86)\Steam\steamapps\common\Untitled Goose Game"
        Proc = "Untitled.exe"
        KillName = "Untitled"
        Warmup = 20
    }
    togges = @{
        Exe = "C:\Program Files (x86)\Steam\steamapps\common\Togges\Togges\Binaries\Win64\Togges-Win64-Shipping.exe"
        Args = ""
        Wd = "C:\Program Files (x86)\Steam\steamapps\common\Togges\Togges\Binaries\Win64"
        Proc = "Togges-Win64-Shipping.exe"
        KillName = "Togges-Win64-Shipping"
        Warmup = 24
    }
    heaven = @{
        Exe = "cmd.exe"
        Args = "/c C:\Temp\run_heaven.cmd"
        Wd = "C:\Temp\Heaven"
        Proc = "Heaven.exe"
        KillName = "Heaven"
        Warmup = 26
    }
}

$caseList = $Cases -split "," | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne "" }
$summary = @{}
foreach ($c in $caseList) {
    $def = $caseDefs[$c]
    Get-Process $def.KillName -EA SilentlyContinue | Stop-Process -Force
    Start-Sleep -Seconds 2

    if ($def.Args) {
        $act = New-ScheduledTaskAction -Execute $def.Exe -Argument $def.Args -WorkingDirectory $def.Wd
    } else {
        $act = New-ScheduledTaskAction -Execute $def.Exe -WorkingDirectory $def.Wd
    }
    $pr = New-ScheduledTaskPrincipal -UserId "nvrdptest" -LogonType Interactive -RunLevel Highest
    Register-ScheduledTask -TaskName "NvBenchTask" -Action $act -Principal $pr -Force | Out-Null
    Start-ScheduledTask -TaskName "NvBenchTask"
    Start-Sleep -Seconds $def.Warmup

    $avgs = @()
    $p1s  = @()
    $cnts = @()
    for ($r = 1; $r -le $Repeats; $r++) {
        $csv = Join-Path $outDir "${c}_r${r}.csv"
        Remove-Item $csv -EA SilentlyContinue
        & $pm --process_name $def.Proc --output_file $csv --timed $WindowSec --terminate_after_timed --no_track_gpu --no_track_display --no_console_stats 2>$null
        if (Test-Path $csv) {
            $rows = Import-Csv $csv
            $ms = @()
            foreach ($row in $rows) {
                $v = [double]$row.MsBetweenPresents
                if ($v -gt 0.0) { $ms += $v }
            }
            if ($ms.Count -gt 5) {
                $ms = $ms | Sort-Object
                $sum = ($ms | Measure-Object -Sum).Sum
                $avgFps = 1000.0 / ($sum / $ms.Count)
                $p99Idx = [math]::Min($ms.Count - 1, [int][math]::Floor($ms.Count * 0.99))
                $p1Fps = 1000.0 / $ms[$p99Idx]
                $avgs += $avgFps
                $p1s  += $p1Fps
                $cnts += $ms.Count
                Write-Host ("  {0} r{1}: avg={2:F2} FPS  1%low={3:F2} FPS  frames={4}" -f $c, $r, $avgFps, $p1Fps, $ms.Count)
            } else {
                Write-Host ("  {0} r{1}: NO FRAMES (count={2})" -f $c, $r, $ms.Count)
            }
        }
    }

    Get-Process $def.KillName -EA SilentlyContinue | Stop-Process -Force
    Start-Sleep -Seconds 3

    if ($avgs.Count -gt 0) {
        $sa = $avgs | Sort-Object
        $sp = $p1s | Sort-Object
        $medAvg = $sa[[int]($sa.Count / 2)]
        $medP1  = $sp[[int]($sp.Count / 2)]
        $minAvg = $sa[0]
        $maxAvg = $sa[$sa.Count - 1]
        $spread = if ($medAvg -gt 0) { (($maxAvg - $minAvg) / $medAvg) * 100.0 } else { 0.0 }
        Write-Host ("==> {0} MEDIAN: avg={1:F2} FPS (min={2:F2}, max={3:F2}, spread={4:F1}%)  1%low={5:F2} FPS" -f $c, $medAvg, $minAvg, $maxAvg, $spread, $medP1)
        $summary[$c] = @{
            median_avg_fps = [math]::Round($medAvg, 2)
            min_avg_fps    = [math]::Round($minAvg, 2)
            max_avg_fps    = [math]::Round($maxAvg, 2)
            spread_pct     = [math]::Round($spread, 1)
            median_p1_fps  = [math]::Round($medP1, 2)
            runs           = $avgs.Count
        }
    }
}

$out = @{
    label   = $Label
    driver  = $drvVer
    repeats = $Repeats
    window  = $WindowSec
    cases   = $summary
}
$out | ConvertTo-Json -Depth 5 | Out-File (Join-Path $outDir "summary.json") -Encoding utf8
Write-Host "=== DONE $Label ==="
