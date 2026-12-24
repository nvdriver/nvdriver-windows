<#
.SYNOPSIS
    Boot guard for nvdriver_wddm.sys: an unconfirmed driver is rolled back on its second boot.

.DESCRIPTION
    Runs as SYSTEM at every startup (scheduled task "NvdriverBootGuard", created by -Register).

    Arm it before installing a driver you are not yet sure of. The first boot with that driver is
    the trial. If you confirm (-Confirm), the guard stands down. If the machine is restarted
    without a confirmation, for whatever reason (black screen and a press on the reset button, a
    bugcheck, a hang), the guard removes every nvdriver package on the next boot, installs the
    fallback named when it was armed, and restarts once more (if the trial package cannot be removed it
    tries again on the next two boots, then stops restarting and records the failure):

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
    # Language-independent: pnputil's labels are translated on a non-English Windows.
    try {
        Get-WindowsDriver -Online -ErrorAction Stop | Where-Object { (Split-Path $_.OriginalFileName -Leaf) -ieq 'nvdriver_wddm.inf' } |
            ForEach-Object { [pscustomobject]@{ Oem = $_.Driver; Version = $_.Version } }
    } catch {
        Log "Get-WindowsDriver failed ($($_.Exception.Message)); reading the INF files directly"
        Get-ChildItem "$env:SystemRoot\INF\oem*.inf" -ErrorAction SilentlyContinue |
            Where-Object { Select-String -LiteralPath $_.FullName -Pattern 'nvdriver_wddm' -Quiet } |
            ForEach-Object { [pscustomobject]@{ Oem = $_.Name; Version = '' } }
    }
}
function Remove-NvdriverPackages {
    # True only when no nvdriver package is left in the store afterwards.
    foreach ($p in @(Get-NvdriverPackages)) {
        $r = pnputil /delete-driver $p.Oem /uninstall /force 2>&1 | Out-String
        Log "delete $($p.Oem) ($($p.Version)) exit $LASTEXITCODE : $(($r -replace '\s+', ' ').Trim())"
    }
    $left = @(Get-NvdriverPackages)
    foreach ($p in $left) { Log "STILL PRESENT after delete: $($p.Oem) ($($p.Version))" }
    return ($left.Count -eq 0)
}
function Protect-StateDir {
    # The startup task runs the copy in this directory as SYSTEM, so nobody but SYSTEM and Administrators may
    # write to it or to its parent, and a directory somebody else prepared is not trusted.
    $parent = Split-Path $Dir -Parent
    foreach ($d in $parent, $Dir) {
        if (Test-Path -LiteralPath $d) {
            $owner = (Get-Acl -LiteralPath $d).GetOwner([Security.Principal.SecurityIdentifier]).Value
            if ($owner -notin 'S-1-5-18', 'S-1-5-32-544', 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464') {
                throw "$d exists and is owned by $owner, not by SYSTEM or Administrators. Remove it (after checking what is in it) and run -Register again."
            }
        } else { New-Item -ItemType Directory -Path $d | Out-Null }
        # Replace the whole access list (owner Administrators; SYSTEM and Administrators full; Users read and
        # execute; protected from inheritance). Granting on top of what is there would keep any explicit write
        # entry somebody added earlier.
        $sd = New-Object Security.AccessControl.DirectorySecurity
        $sd.SetSecurityDescriptorSddlForm('O:BAG:SYD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)')
        [IO.Directory]::SetAccessControl($d, $sd)
        $after = (Get-Acl -LiteralPath $d).Access | Where-Object {
            $_.AccessControlType -eq 'Allow' -and
            $_.IdentityReference.Translate([Security.Principal.SecurityIdentifier]).Value -notin 'S-1-5-18', 'S-1-5-32-544' -and
            ($_.FileSystemRights -band [Security.AccessControl.FileSystemRights]'Write, Delete, DeleteSubdirectoriesAndFiles, ChangePermissions, TakeOwnership') }
        if ($after) { throw "$d is still writable by $(($after | ForEach-Object IdentityReference) -join ', ') after its permissions were replaced." }
    }
    # Everything already inside takes the directory's permissions and ownership; nothing keeps its own.
    icacls (Join-Path $Dir '*') /setowner '*S-1-5-32-544' /T /C /Q | Out-Null
    icacls (Join-Path $Dir '*') /reset /T /C /Q | Out-Null
    # Files left from before are replaced, not reused: they could carry their own permissions.
    Get-ChildItem -LiteralPath $Dir -Filter '*.ps1' -ErrorAction SilentlyContinue | Remove-Item -Force
}
function Read-First([string]$path) { try { (Get-Content -LiteralPath $path -TotalCount 1 -ErrorAction Stop).Trim() } catch { '' } }

switch ($PSCmdlet.ParameterSetName) {
    'Register' {
        Assert-Admin
        Protect-StateDir
        # The guard must not depend on a checkout that a rollback or a user may move: keep private copies.
        Copy-Item -LiteralPath $PSCommandPath -Destination $Self -Force
        Copy-Item -LiteralPath (Join-Path (Split-Path $PSScriptRoot -Parent) 'install_driver.ps1') -Destination $Installer -Force
        $umd = Join-Path (Split-Path $PSScriptRoot -Parent) 'umd_registry.ps1'
        if (Test-Path -LiteralPath $umd) { Copy-Item -LiteralPath $umd -Destination (Join-Path $Dir 'umd_registry.ps1') -Force }
        icacls (Join-Path $Dir '*') /reset | Out-Null   # the copies inherit the directory's permissions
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
        Remove-Item -LiteralPath $Marker, (Join-Path $Dir 'marker.failed') -Force -ErrorAction SilentlyContinue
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
        Remove-Item -LiteralPath (Join-Path $Dir 'marker.failed') -Force -ErrorAction SilentlyContinue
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
        if (Test-Path -LiteralPath (Join-Path $Dir 'marker.failed')) { 'A ROLLBACK FAILED three times; see the log below.' }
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
        # Bounded: at most three rollback attempts (counter 1, 2, 3), then stop restarting and leave a record.
        $removed = Remove-NvdriverPackages
        $ok = $removed
        if ($removed -and $fb -and $fb -ne 'Stock') {
            & powershell -NoProfile -ExecutionPolicy Bypass -File $Installer -PackageDir $fb -SkipTestSigningCheck 2>&1 | Out-String | ForEach-Object { Log "install_driver: $(($_ -replace '\s+', ' ').Trim())" }
            Log "install_driver exit $LASTEXITCODE"
            # Judge by the outcome, not by an exit code: is an nvdriver package in the store again?
            if (-not @(Get-NvdriverPackages).Count) {
                $r = pnputil /add-driver (Join-Path $fb 'nvdriver_wddm.inf') /install 2>&1 | Out-String
                Log "fallback add-driver exit $LASTEXITCODE : $(($r -replace '\s+', ' ').Trim())"
            }
            if (-not @(Get-NvdriverPackages).Count) { Log 'fallback package did not install; the device is on whatever driver Windows binds (stock if present)' }
        } elseif ($removed) {
            $r = pnputil /scan-devices 2>&1 | Out-String
            Log "scan-devices exit $LASTEXITCODE : $(($r -replace '\s+', ' ').Trim())"
        }
        if ($ok) {
            Remove-Item -LiteralPath $Marker -Force -ErrorAction SilentlyContinue
            Log 'trial driver removed; marker removed'; Flush; Log 'restarting'
            shutdown /r /t 0 /f
        } elseif ($n -lt 3) {
            [IO.File]::WriteAllText($Marker, "$($n + 1)`r`n"); Flush
            Log "trial driver could NOT be removed (attempt $n of 3); marker kept, restarting to try again"
            shutdown /r /t 0 /f
        } else {
            Move-Item -LiteralPath $Marker -Destination (Join-Path $Dir 'marker.failed') -Force -ErrorAction SilentlyContinue
            Log 'trial driver could NOT be removed in three attempts; giving up without a restart. Remove it by hand: Safe Mode, then install_driver.ps1 -Uninstall'
            Flush
        }
    }
}
