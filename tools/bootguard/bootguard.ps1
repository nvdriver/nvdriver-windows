<#
.SYNOPSIS
    Boot guard for nvdriver_wddm.sys: an unconfirmed driver is rolled back on its second boot.

.DESCRIPTION
    Runs as SYSTEM at every startup (scheduled task "NvdriverBootGuard", created by -Register).

    Arm it before installing a driver you are not yet sure of. The first boot with that driver is
    the trial. If you confirm (-Confirm), the guard stands down. If the machine is restarted
    without a confirmation, for whatever reason (black screen and a press on the reset button, a
    bugcheck, a hang), the guard removes every nvdriver package on the next boot, installs the
    fallback named when it was armed, and restarts once more:

        -Fallback Stock      remove nvdriver; Windows binds the stock NVIDIA package that is still
                             in the driver store (or the basic display driver if there is none)
        -Fallback <dir>      remove nvdriver, then install the nvdriver package in <dir>

    Limits. The guard needs Windows to reach the point where startup tasks run. A driver that
    bugchecks earlier on every boot is not caught: after two failed starts Windows offers its
    recovery menu; choose Safe Mode (no display miniport is loaded there) and run
    "install_driver.ps1 -Uninstall". docs/BARE_METAL_CHECKLIST.md walks through it.

    State lives in %ProgramData%\nvdriver\bootguard (marker.txt, fallback.txt, bootguard.log).

.EXAMPLE
    .\bootguard.ps1 -Register                      # once per machine
    .\bootguard.ps1 -Arm -Fallback Stock           # before installing a trial driver
    .\bootguard.ps1 -Confirm                       # the trial driver works; keep it
    .\bootguard.ps1 -Status
#>
[CmdletBinding(DefaultParameterSetName = 'Boot')]
param(
    [Parameter(ParameterSetName = 'Register')][switch]$Register,
    [Parameter(ParameterSetName = 'Unregister')][switch]$Unregister,
    [Parameter(ParameterSetName = 'Arm')][switch]$Arm,
    [Parameter(ParameterSetName = 'Arm')][string]$Fallback = 'Stock',
    [Parameter(ParameterSetName = 'Confirm')][switch]$Confirm,
    [Parameter(ParameterSetName = 'Status')][switch]$Status,
    # Boot: log what a rollback would do and change nothing but the marker.
    [Parameter(ParameterSetName = 'Boot')][switch]$DryRun
)
$ErrorActionPreference = 'Continue'
$TaskName = 'NvdriverBootGuard'
$Dir = Join-Path $env:ProgramData 'nvdriver\bootguard'
$Marker = Join-Path $Dir 'marker.txt'
$FallbackFile = Join-Path $Dir 'fallback.txt'
$LogFile = Join-Path $Dir 'bootguard.log'
$Self = Join-Path $Dir 'bootguard.ps1'
$Installer = Join-Path $Dir 'install_driver.ps1'

function Log([string]$m) {
    New-Item -ItemType Directory -Force -Path $Dir | Out-Null
    Add-Content -LiteralPath $LogFile -Value ('{0:yyyy-MM-dd HH:mm:ss.fff} {1}' -f (Get-Date), $m)
}
function Flush { try { Write-VolumeCache -DriveLetter $env:SystemDrive[0] -ErrorAction SilentlyContinue } catch {} }
function Assert-Admin {
    $p = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $p.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Run this from an elevated PowerShell.' }
}
function Get-NvdriverPackages {
    $enum = pnputil /enum-drivers 2>&1 | Out-String
    foreach ($blk in ($enum -split "(?m)^\s*\r?\n")) {
        if ($blk -match 'Original Name\s*:\s*nvdriver_wddm\.inf' -and $blk -match 'Published Name\s*:\s*(oem\d+\.inf)') {
            $oem = $Matches[1]   # taken before the next -match replaces $Matches
            $v = ''; if ($blk -match 'Driver Version\s*:\s*(.+)') { $v = $Matches[1].Trim() }
            [pscustomobject]@{ Oem = $oem; Version = $v }
        }
    }
}
function Read-First([string]$path) { try { (Get-Content -LiteralPath $path -TotalCount 1 -ErrorAction Stop).Trim() } catch { '' } }

switch ($PSCmdlet.ParameterSetName) {
    'Register' {
        Assert-Admin
        New-Item -ItemType Directory -Force -Path $Dir | Out-Null
        # The guard must not depend on a checkout that a rollback or a user may move: keep private copies.
        Copy-Item -LiteralPath $PSCommandPath -Destination $Self -Force
        Copy-Item -LiteralPath (Join-Path (Split-Path $PSScriptRoot -Parent) 'install_driver.ps1') -Destination $Installer -Force
        $umd = Join-Path (Split-Path $PSScriptRoot -Parent) 'umd_registry.ps1'
        if (Test-Path -LiteralPath $umd) { Copy-Item -LiteralPath $umd -Destination (Join-Path $Dir 'umd_registry.ps1') -Force }
        schtasks /Create /TN $TaskName /SC ONSTART /RU SYSTEM /RL HIGHEST /F /TR "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$Self`"" | Out-Null
        $t = Get-ScheduledTask -TaskName $TaskName
        $t.Settings.DisallowStartIfOnBatteries = $false; $t.Settings.StopIfGoingOnBatteries = $false
        $t.Settings.ExecutionTimeLimit = 'PT30M'
        Set-ScheduledTask -InputObject $t | Out-Null
        Log 'registered'
        "Registered task $TaskName. State directory: $Dir"
    }
    'Unregister' {
        Assert-Admin
        schtasks /Delete /TN $TaskName /F | Out-Null
        Remove-Item -LiteralPath $Marker -Force -ErrorAction SilentlyContinue
        Log 'unregistered'; "Removed task $TaskName (log kept in $Dir)."
    }
    'Arm' {
        Assert-Admin
        if (-not (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue)) { throw "Task $TaskName is not registered. Run -Register first." }
        if ($Fallback -ne 'Stock') {
            $Fallback = (Resolve-Path -LiteralPath $Fallback -ErrorAction Stop).Path
            if (-not (Test-Path -LiteralPath (Join-Path $Fallback 'nvdriver_wddm.inf'))) { throw "No nvdriver_wddm.inf in $Fallback" }
        }
        [IO.File]::WriteAllText($FallbackFile, "$Fallback`r`n")
        [IO.File]::WriteAllText($Marker, "0`r`n")
        Flush; Log "armed, fallback '$Fallback'"
        "Armed. Fallback: $Fallback. Install the trial driver and restart; then run -Confirm when it works."
    }
    'Confirm' {
        Assert-Admin
        if (Test-Path -LiteralPath $Marker) { Remove-Item -LiteralPath $Marker -Force; Flush; Log 'confirmed by user, marker removed'; 'Confirmed. The guard is disarmed.' }
        else { 'Nothing to confirm: the guard is not armed.' }
    }
    'Status' {
        $task = [bool](Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue)
        "task registered : $task"
        "armed           : $(Test-Path -LiteralPath $Marker)  (boot counter '$(Read-First $Marker)')"
        "fallback        : $(Read-First $FallbackFile)"
        "nvdriver in store: $((Get-NvdriverPackages | ForEach-Object { $_.Oem + ' ' + $_.Version }) -join '; ')"
        if (Test-Path -LiteralPath $LogFile) { 'last log lines:'; Get-Content -LiteralPath $LogFile -Tail 6 }
    }
    'Boot' {
        $up = [int]((Get-Date) - (Get-CimInstance Win32_OperatingSystem).LastBootUpTime).TotalSeconds
        if (-not (Test-Path -LiteralPath $Marker)) { Log "boot+${up}s not armed"; exit 0 }
        $n = 0; try { $n = [int](Read-First $Marker) } catch { $n = 0 }
        if ($n -lt 1) {
            [IO.File]::WriteAllText($Marker, "$($n + 1)`r`n"); Flush
            Log "boot+${up}s trial boot, counter $n -> $($n + 1)"
            exit 0
        }
        $fb = Read-First $FallbackFile
        Log "boot+${up}s armed and not confirmed (counter $n): ROLLBACK, fallback '$fb' (dry run: $($DryRun.IsPresent))"
        if ($fb -and $fb -ne 'Stock' -and -not (Test-Path -LiteralPath (Join-Path $fb 'nvdriver_wddm.inf'))) {
            Log 'fallback package is missing; falling back to Stock'; $fb = 'Stock'
        }
        $pkgs = @(Get-NvdriverPackages)
        foreach ($p in $pkgs) { Log "found $($p.Oem) ($($p.Version))" }
        if ($DryRun) {
            foreach ($p in $pkgs) { Log "DRY: pnputil /delete-driver $($p.Oem) /uninstall /force" }
            if ($fb -and $fb -ne 'Stock') { Log "DRY: install_driver.ps1 -PackageDir $fb -SkipTestSigningCheck" } else { Log 'DRY: pnputil /scan-devices (stock or basic display binds)' }
            Log 'DRY: restart'; Remove-Item -LiteralPath $Marker -Force -ErrorAction SilentlyContinue; Log 'DRY: done, marker removed'
            exit 0
        }
        foreach ($p in $pkgs) {
            $r = pnputil /delete-driver $p.Oem /uninstall /force 2>&1 | Out-String
            Log "delete $($p.Oem) exit $LASTEXITCODE : $(($r -replace '\s+', ' ').Trim())"
        }
        $ok = $true
        if ($fb -and $fb -ne 'Stock') {
            $out = & powershell -NoProfile -ExecutionPolicy Bypass -File $Installer -PackageDir $fb -SkipTestSigningCheck 2>&1 | Out-String
            $code = $LASTEXITCODE
            Log "install_driver exit $code : $(($out -replace '\s+', ' ').Trim())"
            if ($code -ne 0) {
                $r = pnputil /add-driver (Join-Path $fb 'nvdriver_wddm.inf') /install 2>&1 | Out-String
                Log "fallback add-driver exit $LASTEXITCODE : $(($r -replace '\s+', ' ').Trim())"
                $ok = ($LASTEXITCODE -eq 0 -or $LASTEXITCODE -eq 3010)
            }
        } else {
            $r = pnputil /scan-devices 2>&1 | Out-String
            Log "scan-devices exit $LASTEXITCODE : $(($r -replace '\s+', ' ').Trim())"
        }
        # The trial package is gone either way; keeping the marker would only loop.
        Remove-Item -LiteralPath $Marker -Force -ErrorAction SilentlyContinue
        Log ("marker removed; fallback " + $(if ($ok) { 'installed' } else { 'FAILED, device is on whatever driver Windows binds' }))
        Flush; Log 'restarting'
        shutdown /r /t 0 /f
    }
}
