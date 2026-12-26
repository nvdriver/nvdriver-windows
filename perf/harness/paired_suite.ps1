<#
.SYNOPSIS
    Paired benchmark suite: runs the same built-in benchmarks unattended on whichever GPU kernel
    driver is installed, so stock NVIDIA and nvdriver_wddm.sys can be compared like for like.

.DESCRIPTION
    Run it in the interactive desktop session (it clicks through the Wukong and 3DMark UIs at
    1920x1080 and takes screenshots), for example from a scheduled task with /IT, after a cold
    boot. It reads the -Config file (default C:\Temp\bench\next.json):

        {"label": "stock-B", "workloads": ["cp", "wk", "sn", "sbedx"], "reps": 3}

    A quick single-workload check is the same file with one workload, one rep and no warm-up:

        {"label": "quick-sn", "workloads": ["sn"], "reps": 1, "warmup": false}

    and writes <OutRoot>\<label>\ (default C:\Temp\bench): log.txt, meta.json (driver, hashes, display), the game
    reports, .3dmark-result files, events.json (display/driver/application errors during the
    suite) and DONE. log.txt has the channel slot count before each run; a failed game also leaves
    <workload>_<tag>-fail-{klog,slots,processes,3dmark-log}.txt. Per workload: one warm-up run (discarded; the only run with screenshots),
    then <reps> scored runs, 20 s apart. CUDA runs write JSON and a separate .err file.

    Workloads: cp   Cyberpunk 2077 built-in benchmark (report JSON + frames.csv)
               wk   Black Myth: Wukong Benchmark Tool (result screen captured as PNG)
               sn   3DMark Steel Nomad, DX12
               sbe  3DMark Solar Bay Extreme, Vulkan     sbedx  same test, DX12
               fill CUDA integer fill (Gelem/s)         dtoh  CUDA pageable readback (GB/s)

    Preconditions it enforces: unlocked session, exactly one active display (the 1920x1080@60 MTT
    virtual display), no leftover benchmark processes. Steam must be running and the games set to
    launch without a launch-option prompt. UI coordinates assume 1920x1080 and 3DMark 2.32.
    Summarize a pulled result directory with summarize_suite.py.
#>
param(
    # JSON with label, workloads and reps (see .DESCRIPTION).
    [string]$Config = 'C:\Temp\bench\next.json',
    # Result directories are created under this root, one per label.
    [string]$OutRoot = 'C:\Temp\bench',
    # Steam library "common" directory that holds the games.
    [string]$SteamLibrary = 'C:\Program Files (x86)\Steam\steamapps\common'
)
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
public class W {
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int n);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint f, UIntPtr e);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public struct RECT { public int L, T, R, B; }
}
"@
[void][W]::SetProcessDPIAware()
function Snap($path) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap($b.Width, $b.Height)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png); $g.Dispose(); $bmp.Dispose()
}
function Click($x,$y) { [void][W]::SetCursorPos($x,$y); Start-Sleep -m 250; [W]::mouse_event(2,0,0,0,[UIntPtr]::Zero); Start-Sleep -m 80; [W]::mouse_event(4,0,0,0,[UIntPtr]::Zero); Start-Sleep -m 250 }
function MoveTo($x,$y) { [void][W]::SetCursorPos($x,$y) }
function Key([byte]$vk) { [W]::keybd_event($vk,0,0,[UIntPtr]::Zero); Start-Sleep -m 60; [W]::keybd_event($vk,0,2,[UIntPtr]::Zero); Start-Sleep -m 150 }
function Focus($name) { $p = Get-Process -Name $name -ea 0 | ? { $_.MainWindowHandle -ne [IntPtr]::Zero } | select -First 1; if ($p) { [W]::keybd_event(0x12,0,0,[UIntPtr]::Zero); [W]::keybd_event(0x12,0,2,[UIntPtr]::Zero); [void][W]::ShowWindow($p.MainWindowHandle, 5); [void][W]::SetForegroundWindow($p.MainWindowHandle); Start-Sleep -m 400; return $true }; return $false }
function Wins { Get-Process | ? { $_.MainWindowHandle -ne [IntPtr]::Zero } | % { $r = New-Object W+RECT; [void][W]::GetWindowRect($_.MainWindowHandle, [ref]$r); "WIN $($_.Name) pid=$($_.Id) rect=$($r.L),$($r.T),$($r.R),$($r.B) title='$($_.MainWindowTitle)'" } }
function Fg { $h=[W]::GetForegroundWindow(); $sb = New-Object System.Text.StringBuilder 256; [void][W]::GetWindowText($h,$sb,256); "FG='$($sb.ToString())'" }
function Max3D { $p = Get-Process 3DMark -ea 0 | ? { $_.MainWindowHandle -ne [IntPtr]::Zero } | select -First 1; [void][W]::ShowWindow($p.MainWindowHandle, 3); [void][W]::SetForegroundWindow($p.MainWindowHandle); Start-Sleep -m 1500 }
Add-Type @"
using System; using System.Text; using System.Runtime.InteropServices;
public class DD {
  [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] public struct DISPLAY_DEVICE { public int cb; [MarshalAs(UnmanagedType.ByValTStr, SizeConst=32)] public string DeviceName; [MarshalAs(UnmanagedType.ByValTStr, SizeConst=128)] public string DeviceString; public int StateFlags; [MarshalAs(UnmanagedType.ByValTStr, SizeConst=128)] public string DeviceID; [MarshalAs(UnmanagedType.ByValTStr, SizeConst=128)] public string DeviceKey; }
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern bool EnumDisplayDevicesW(string lpDevice, uint iDevNum, ref DISPLAY_DEVICE dd, uint dwFlags);
  [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] public struct DEVMODE { [MarshalAs(UnmanagedType.ByValTStr, SizeConst=32)] public string dmDeviceName; public short dmSpecVersion, dmDriverVersion, dmSize, dmDriverExtra; public int dmFields; public int dmPositionX, dmPositionY, dmDisplayOrientation, dmDisplayFixedOutput; public short dmColor, dmDuplex, dmYResolution, dmTTOption, dmCollate; [MarshalAs(UnmanagedType.ByValTStr, SizeConst=32)] public string dmFormName; public short dmLogPixels; public int dmBitsPerPel, dmPelsWidth, dmPelsHeight, dmDisplayFlags, dmDisplayFrequency, dmICMMethod, dmICMIntent, dmMediaType, dmDitherType, dmReserved1, dmReserved2, dmPanningWidth, dmPanningHeight; }
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int ChangeDisplaySettingsExW(string dev, ref DEVMODE dm, IntPtr hwnd, uint flags, IntPtr lp);
  [DllImport("user32.dll", CharSet=CharSet.Unicode, EntryPoint="ChangeDisplaySettingsExW")] static extern int ChangeDisplaySettingsExNull(string dev, IntPtr dm, IntPtr hwnd, uint flags, IntPtr lp);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern bool EnumDisplaySettingsW(string dev, int mode, ref DEVMODE dm);
  public static string List() { var sb=new StringBuilder(); for(uint i=0;i<16;i++){ var d=new DISPLAY_DEVICE(); d.cb=Marshal.SizeOf(d); if(!EnumDisplayDevicesW(null,i,ref d,0)) break; var m=new DISPLAY_DEVICE(); m.cb=Marshal.SizeOf(m); EnumDisplayDevicesW(d.DeviceName,0,ref m,0); var dm=new DEVMODE(); dm.dmSize=(short)Marshal.SizeOf(dm); string mode=""; if((d.StateFlags&1)!=0 && EnumDisplaySettingsW(d.DeviceName,-1,ref dm)) mode=dm.dmPelsWidth+"x"+dm.dmPelsHeight+"@"+dm.dmDisplayFrequency+" pos="+dm.dmPositionX+","+dm.dmPositionY; sb.AppendLine("DISP "+d.DeviceName+" adapter='"+d.DeviceString+"' flags=0x"+d.StateFlags.ToString("x")+" attached="+((d.StateFlags&1)!=0)+" primary="+((d.StateFlags&4)!=0)+" monitor='"+m.DeviceString+"' "+m.DeviceID+" "+mode);} return sb.ToString(); }
  public static int Detach(string dev) { var dm=new DEVMODE(); dm.dmSize=(short)Marshal.SizeOf(dm); dm.dmFields=0x20|0x80000|0x100000; int r=ChangeDisplaySettingsExW(dev, ref dm, IntPtr.Zero, 0x1|0x10000000, IntPtr.Zero); int r2=ChangeDisplaySettingsExNull(null, IntPtr.Zero, IntPtr.Zero, 0, IntPtr.Zero); return r*100+r2; }
}
"@
function Displays { [DD]::List() }
# nvdriver_wddm.sys admin device (absent under stock): kernel log and channel slot report.
Add-Type @"
using System; using System.Runtime.InteropServices; using Microsoft.Win32.SafeHandles;
public static class NvAdm {
  [DllImport("kernel32.dll", SetLastError=true, CharSet=CharSet.Unicode)] static extern SafeFileHandle CreateFileW(string n, uint a, uint s, IntPtr sa, uint c, uint f, IntPtr t);
  [DllImport("kernel32.dll", SetLastError=true)] static extern bool DeviceIoControl(SafeFileHandle h, uint code, byte[] i, uint il, byte[] o, uint ol, out uint ret, IntPtr ov);
  public static byte[] Run(uint code) { using (var h = CreateFileW(@"\\.\NvAdminDevice", 0xC0000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero)) { if (h.IsInvalid) return null; var o = new byte[32768]; uint r; if (!DeviceIoControl(h, code, o, (uint)o.Length, o, (uint)o.Length, out r, IntPtr.Zero)) return null; Array.Resize(ref o, (int)r); return o; } }
}
"@
# Channel slots in use, as "used/size pid:count ..." (IOCTL_NV_ADMIN_CHANNELS); 'n/a' without the admin device.
function Slots {
  $b = [NvAdm]::Run(0x08DE00E8); if (-not $b -or $b.Length -lt 16) { return 'n/a' }
  $n = [BitConverter]::ToUInt32($b, 8); $per = @{}
  for ($i = 0; $i -lt $n -and 40 + 24 * $i -le $b.Length; $i++) { $per[[BitConverter]::ToUInt32($b, 24 + 24 * $i)]++ }
  "$n/$([BitConverter]::ToUInt32($b, 4)) " + (($per.GetEnumerator() | sort Value -Descending | % { "$($_.Key):$($_.Value)" }) -join ' ')
}
# ---- paired benchmark suite (runs in the interactive session; lib.ps1 is prepended) ----
$cfg = Get-Content -LiteralPath $Config -Raw -ErrorAction Stop | ConvertFrom-Json -ErrorAction Stop
$label = $cfg.label; $workloads = @($cfg.workloads); $reps = $cfg.reps
if ($label -isnot [string] -or $label -notmatch '^[A-Za-z0-9_-][A-Za-z0-9_.-]*\z' -or
    $label.EndsWith('.') -or $label -match '^(CON|PRN|AUX|NUL|COM\d|LPT\d)(\.|\z)') { throw 'Invalid suite label' }
if (($reps -isnot [int] -and $reps -isnot [long]) -or $reps -lt 1 -or $reps -gt [int]::MaxValue) { throw 'Invalid reps' }
if (-not $workloads.Count -or @($workloads | Sort-Object -Unique).Count -ne $workloads.Count) { throw 'Missing or duplicate workload' }
foreach ($w in $workloads) {
  if ($w -isnot [string] -or $w -cnotmatch '^(cp|wk|sn|sbe|sbedx|fill|dtoh)\z') { throw 'Unknown workload' }
}
# "warmup": false skips the discarded warm-up run (quick checks only; published runs keep it).
$warmup = $true
if ($cfg.PSObject.Properties.Name -contains 'warmup') {
  if ($cfg.warmup -isnot [bool]) { throw 'warmup must be a boolean' }
  $warmup = $cfg.warmup
}
$out = Join-Path $OutRoot $label
$out = (New-Item -ItemType Directory -Path $out -ErrorAction Stop).FullName
function Log($m){ Add-Content -LiteralPath "$out\log.txt" ("{0} {1}" -f (Get-Date -Format 'HH:mm:ss'), $m) -ErrorAction Stop }
function Fail($m){ Log "FAIL $m"; Set-Content "$out\DONE" "FAIL $m"; exit 1 }
# What a failed workload leaves behind, saved before anything is cleaned up: kernel log, channel
# slots, processes with their CPU times, the end of 3DMark's own log.
function Diag($name) {
  $k = [NvAdm]::Run(0x08DE00F0); if ($k) { [IO.File]::WriteAllBytes("$out\$name-klog.txt", $k) }
  Set-Content "$out\$name-slots.txt" (Slots)
  Get-Process | sort CPU -Descending | % { "{0,6} {1,-32} cpu={2,9:F2}s threads={3,3} start={4:HH:mm:ss}" -f $_.Id, $_.Name, $_.CPU, $_.Threads.Count, $_.StartTime } | Set-Content "$out\$name-processes.txt"
  gc "$env:USERPROFILE\Documents\3DMark\3DMark.log" -Tail 40 -ea 0 | % { $_ -replace '(authentication ticket )\S+', '$1<redacted>' } | Set-Content "$out\$name-3dmark-log.txt"
}
$steam = $SteamLibrary
$cpSettings = "$env:LOCALAPPDATA\CD Projekt Red\Cyberpunk 2077\UserSettings.json"
$wkSettings = "$steam\Black Myth Wukong Benchmark Tool\b1\Saved\Config\Windows\GameUserSettings.ini"

function Preflight {
  if (Get-Process CrashReporter,Cyberpunk2077,b1-Win64-Shipping,3DMark -ea 0) { Fail 'Close existing benchmark processes first' }
  if (Get-Process LogonUI -ea 0) { Fail 'LogonUI running (locked)' }
  $scr = [System.Windows.Forms.Screen]::AllScreens
  if ($scr.Count -ne 1 -or $scr[0].Bounds.Width -ne 1920 -or $scr[0].Bounds.Height -ne 1080) { Fail "screens: $($scr | % { $_.DeviceName + $_.Bounds })" }
  $att = ([DD]::List() -split "`n") | ? { $_ -match 'attached=True' }
  if (@($att).Count -ne 1 -or $att -notmatch 'MTT1337' -or $att -notmatch '1920x1080@60') { Fail "display: $att" }
  $gpu = @(Get-CimInstance Win32_VideoController | ? Name -match '^NVIDIA GeForce RTX (5090|5070 Ti)( \(nvdriver-windows\))?$')
  if ($gpu.Count -ne 1) { Fail 'expected one supported NVIDIA adapter' }
  $gpu = $gpu[0]
  $key = (Get-PnpDeviceProperty -InstanceId $gpu.PNPDeviceID -KeyName DEVPKEY_Device_Driver -ErrorAction Stop).Data
  $umd = @((Get-ItemProperty -LiteralPath ("HKLM:\SYSTEM\CurrentControlSet\Control\Class\" + $key) -ErrorAction Stop).UserModeDriverName)
  if (-not (Valid-Umd $umd)) { Fail 'Unexpected D3D user-mode drivers' }
  $meta = [ordered]@{
    label = $label; reps = $reps; workloads = $workloads; warmup = $warmup; started = (Get-Date -Format o); gpu = $gpu.Name; driver_version = $gpu.DriverVersion
    boot = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToString('o'); os = (Get-CimInstance Win32_OperatingSystem).Version
    display = "$att".Trim()
    kmd = (Get-CimInstance Win32_SystemDriver | ? { $_.Name -match '^(nvlddmkm|nvdriver_wddm)$' -and $_.State -eq 'Running' } | % { $p = $_.PathName -replace '^\\\?\?\\',''; "$($_.Name) $p sha256=$((Get-FileHash $p).Hash)" })
    umd = $umd[0]; umd_sha256 = (Get-FileHash -LiteralPath $umd[0] -ErrorAction Stop).Hash
    cuda_sha256 = if ($workloads -contains 'fill' -or $workloads -contains 'dtoh') {
      (Get-FileHash -LiteralPath "$env:SystemRoot\System32\nvcuda.dll" -ErrorAction Stop).Hash
    }
    cp_settings_sha256 = (Get-FileHash $cpSettings).Hash; wk_settings_sha256 = (Get-FileHash $wkSettings).Hash
    hags = (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\GraphicsDrivers' -ea 0).HwSchMode
    power_plan = (powercfg /getactivescheme)
    channel_slots = (Slots)
    nvidia_smi = if (Test-Path -LiteralPath "$env:SystemRoot\System32\nvidia-smi.exe") {
      $smi = Run-Bounded "$env:SystemRoot\System32\nvidia-smi.exe" '--query-gpu=driver_version,memory.total,temperature.gpu,power.draw,clocks.gr,pstate --format=csv,noheader' 10000
      if ($smi.code -eq 0) { $smi.stdout.Trim() }
    }
  }
  $meta | ConvertTo-Json | Set-Content "$out\meta.json" -Encoding UTF8 -ErrorAction Stop
  Log "PREFLIGHT ok driver=$($gpu.DriverVersion) $($gpu.Name)"
}

function Run-CP($tag) {
  if (Get-Process CrashReporter,Cyberpunk2077,REDEngineErrorReporter -ea 0) { return $false }
  $wd = "$steam\Cyberpunk 2077\bin\x64"; $r = "$env:USERPROFILE\Documents\CD Projekt Red\Cyberpunk 2077\benchmarkResults"
  $before = @(ls $r -Directory -ea 0 | % Name); $t0 = Get-Date
  Start-Process "$wd\Cyberpunk2077.exe" -ArgumentList '-benchmark','--launcher-skip','-skipStartScreen' -WorkingDirectory $wd
  $found = $null; $shots = @(45,57,69,81); $focused = $false
  while (((Get-Date)-$t0).TotalSeconds -lt 240 -and -not $found) {
    Start-Sleep 3; $el = ((Get-Date)-$t0).TotalSeconds
    # The game must own the foreground (no taskbar over the borderless window) before the timed scene starts.
    if (-not $focused -and $el -ge 15) { $focused = Focus 'Cyberpunk2077'; if ($focused) { MoveTo 1919 1079; Start-Sleep 1; Log "cp $tag focused" } }
    if ($tag -eq 'warm' -and $shots.Count -and $el -ge $shots[0]) { MoveTo 1919 1079; Snap "$out\cp_shot_$($shots[0]).png"; $shots = @($shots | select -Skip 1) }
    if (Get-Process CrashReporter -ea 0) { Log "cp $tag CRASH at $([int]$el)s"; return $false }
    # The game exits right after writing its report, so "process gone" is only a failure if
    # the report is still missing when looked for after the exit was seen.
    $gone = -not (Get-Process Cyberpunk2077 -ea 0)
    $found = ls $r -Directory -ea 0 | ? { $before -notcontains $_.Name -and (Test-Path "$($_.FullName)\summary.json") } | select -First 1
    if (-not $found -and $gone) { Log "cp $tag EXITED at $([int]$el)s"; return $false }
  }
  if (-not $found) { Log "cp $tag TIMEOUT"; Get-Process Cyberpunk2077 -ea 0 | Stop-Process -Force; return $false }
  Start-Sleep 3
  Copy-Item "$($found.FullName)\summary.json" "$out\cp_$tag.json" -ErrorAction Stop
  Copy-Item "$($found.FullName)\frames.csv" "$out\cp_$tag-frames.csv" -ErrorAction Stop
  $j = (gc "$out\cp_$tag.json" -raw | ConvertFrom-Json).Data
  Log ("cp $tag avg={0:F3} min={1:F3} max={2:F3} frames={3}" -f $j.averageFps,$j.minFps,$j.maxFps,$j.frameNumber)
  Get-Process Cyberpunk2077 -ea 0 | Stop-Process -Force; return $true
}

function Run-WK($tag) {
  if (Get-Process b1-Win64-Shipping -ea 0) { return $false }
  Start-Sleep 2
  Start-Process 'steam://rungameid/3132990'
  $n = 0; while ($n -lt 90 -and -not (Get-Process b1-Win64-Shipping -ea 0 | ? { $_.MainWindowHandle -ne 0 })) { Start-Sleep 2; $n++ }
  if ($n -ge 90) { Log "wk $tag no window"; return $false }
  Start-Sleep 45
  if (-not (Focus 'b1-Win64-Shipping')) { Log "wk $tag died before menu"; return $false }
  Key 0x0D; Start-Sleep 8; Click 145 480; Start-Sleep 3; Click 750 635; MoveTo 1919 1079
  $t0 = Get-Date; $shots = @(40,65,90,115,140)
  while (((Get-Date)-$t0).TotalSeconds -lt 190) {
    Start-Sleep 3; $el = ((Get-Date)-$t0).TotalSeconds
    if ($tag -eq 'warm' -and $shots.Count -and $el -ge $shots[0]) { Snap "$out\wk_shot_$($shots[0]).png"; $shots = @($shots | select -Skip 1) }
    if (-not (Get-Process b1-Win64-Shipping -ea 0)) { Log "wk $tag EXITED at $([int]$el)s"; return $false }
  }
  Snap "$out\wk_$tag-result.png"; Log "wk $tag result captured"
  Get-Process b1-Win64-Shipping -ea 0 | Stop-Process -Force; return $true
}

function Start-3DMark {
  if (Get-Process 3DMark -ea 0 | ? { $_.MainWindowHandle -ne 0 }) { return $true }
  Start-Process 'steam://rungameid/223850'
  $n = 0; while ($n -lt 90 -and -not (Get-Process 3DMark -ea 0 | ? { $_.MainWindowHandle -ne 0 -and $_.MainWindowTitle -eq '3DMark' })) { Start-Sleep 2; $n++ }
  if ($n -ge 90) { return $false }
  Start-Sleep 25; return $true
}
function Run-3DM($test, $tag) {
  # $test: sn (Steel Nomad, DX12) | sbe (Solar Bay Extreme, Vulkan)
  if (-not (Start-3DMark)) { Log "$test $tag 3DMark did not start"; return $false }
  $docs = "$env:USERPROFILE\Documents\3DMark"; $before = @(ls $docs -Filter *.3dmark-result -ea 0 | % Name)
  Max3D; Click 1533 62; Start-Sleep 4
  if ($test -eq 'sn') { Click 950 640 } else { Click 1463 900 }
  Start-Sleep 5
  if ($test -eq 'sbe') { Click 1532 760; Start-Sleep 2; Click 1400 820; Start-Sleep 2 }   # Rendering API -> Vulkan
  if ($test -eq 'sbedx') { Click 1532 760; Start-Sleep 2; Click 1400 790; Start-Sleep 2 }   # Rendering API -> DX12
  if ($tag -eq 'warm') { Snap "$out\${test}_page.png" }
  Click 1563 334; MoveTo 1919 1079
  $t0 = Get-Date; $new = $null; $shots = @(30,40,50,60,70)
  $pn = if ($test -eq 'sn') { '3DMarkSteelNomad' } else { '3DMarkSolarBay*' }
  while (((Get-Date)-$t0).TotalSeconds -lt 420 -and -not $new) {
    Start-Sleep 2; $el = ((Get-Date)-$t0).TotalSeconds
    if ($tag -eq 'warm' -and $shots.Count -and $el -ge $shots[0]) { if (Get-Process $pn -ea 0) { Snap "$out\${test}_shot_$($shots[0]).png" }; $shots = @($shots | select -Skip 1) }
    $new = ls $docs -Filter *.3dmark-result -ea 0 | ? { $before -notcontains $_.Name } | select -First 1
    if ($el -gt 45 -and -not $new -and -not (Get-Process $pn -ea 0) -and $el -gt 200) { break }
  }
  if (-not $new) { Snap "$out\${test}_$tag-fail.png"; Log "$test $tag NO RESULT"; return $false }
  Start-Sleep 4; Copy-Item $new.FullName "$out\${test}_$tag.3dmark-result" -ErrorAction Stop; Log "$test $tag $($new.Name)"
  if ($tag -eq 'warm') { Start-Sleep 6; Snap "$out\${test}_resultpage.png" }
  return $true
}

function Valid-Umd($paths) {
  return ($paths.Count -eq 4 -and $paths[0] -match '^[A-Z]:\\.+\\nvldumdx\.dll\z' -and
          @($paths | Where-Object { $_ -ne $paths[0] }).Count -eq 0)
}

function Run-Bounded($exe, $arguments, $timeoutMs) {
  $p = $null
  try {
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = $exe
    $info.Arguments = $arguments
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $p = [Diagnostics.Process]::Start($info)
    $stdout = $p.StandardOutput.ReadToEndAsync()
    $stderr = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit($timeoutMs)) { Log 'Process timeout'; $p.Kill(); throw 'Process timeout' }
    if (-not $stdout.Wait(2000) -or -not $stderr.Wait(2000)) { throw 'Output timeout' }
    return @{code=$p.ExitCode; stdout=$stdout.Result; stderr=$stderr.Result}
  } finally { if ($p) { $p.Dispose() } }
}

function Run-Cuda($test, $tag) {
  $base = Join-Path $out "${test}_$tag"
  $helper = Join-Path $PSScriptRoot 'cuda_suite.py'
  try {
    $python = (Get-Command python.exe -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
    $result = Run-Bounded $python "-I `"$helper`" $test $tag" 120000
    [IO.File]::WriteAllText("$base.err", $result.stderr)
    if ($result.code -ne 0 -or $result.stderr -or -not $result.stdout) { return $false }
    $row = $result.stdout | ConvertFrom-Json -ErrorAction Stop
    if ($row.test -cne $test -or $row.tag -cne $tag -or $row.ns.Count -ne 9) { return $false }
    [IO.File]::WriteAllText("$base.json", $result.stdout)
    return $true
  } catch { Log "$test $tag runner error"; return $false }
}

$evStart = Get-Date
Preflight
# A timeout, crash or missing result is a stop signal: nothing is retried, the remaining
# workloads are not started, and the suite reports FAIL so the cause is inspected first.
$failed = $null
foreach ($w in $workloads) {
  for ($i = [int](-not $warmup); $i -le $reps; $i++) {
    $tag = if ($i) { "r$i" } else { 'warm' }
    Log "$w $tag slots $(Slots)"
    $ok = switch ($w) {
      'cp' { Run-CP $tag }
      'wk' { Run-WK $tag }
      'sn' { Run-3DM 'sn' $tag }
      'sbe' { Run-3DM 'sbe' $tag }
      'sbedx' { Run-3DM 'sbedx' $tag }
      'fill' { Run-Cuda 'fill' $tag }
      'dtoh' { Run-Cuda 'dtoh' $tag }
      default { Log "unknown workload $w"; $false }
    }
    if ($ok -isnot [bool] -or -not $ok) {
      if ($w -notin 'fill','dtoh') { Diag "${w}_$tag-fail" }
      $failed = "$w $tag"; break
    }
    Start-Sleep 20
  }
  if ($failed) { break }
}
if ($workloads -match '^s') { Get-Process 3DMark -ea 0 | Stop-Process -Force }
function SuiteEvents($filter) {
  try { Get-WinEvent -FilterHashtable $filter -ErrorAction Stop }
  catch { if ($_.FullyQualifiedErrorId -notlike 'NoMatchingEventsFound*') { Fail 'Event log query failed' } }
}
$ev = @(SuiteEvents @{LogName='System'; StartTime=$evStart} | ? { $_.Id -in 4101,4116,4117 -or ($_.ProviderName -match 'nvlddmkm|nvdriver|Display' -and $_.Level -le 3) })
$app = @(SuiteEvents @{LogName='Application'; StartTime=$evStart; Level=1,2} | ? { $_.Message -match 'dwm\.exe|Cyberpunk|b1-Win64|3DMark|python\.exe' })
$locked = @(Get-Process LogonUI -ea 0).Count
@{ system_display_events = @($ev | % { "$($_.TimeCreated.ToString('o')) $($_.Id) $($_.ProviderName)" }); app_errors = @($app | % { "$($_.TimeCreated.ToString('o')) $($_.Id) $($_.ProviderName)" }); logonui = $locked; finished = (Get-Date -Format o) } | ConvertTo-Json | Set-Content -LiteralPath "$out\events.json" -Encoding UTF8 -ErrorAction Stop
if ($ev.Count -or $app.Count -or $locked) { Fail 'Unclean events or locked session' }
if ($failed) { Log "SUITE FAILED at $failed"; Set-Content "$out\DONE" "FAIL $failed"; exit 1 }
Log "SUITE DONE"; Set-Content "$out\DONE" 'OK'
